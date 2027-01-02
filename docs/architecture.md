# Crossh Architecture

Crossh follows the same useful split as Zed's `terminal` and
`terminal_view` crates: the workspace application owns GPUI composition, while
data, protocols, and external-system work live in packages that cannot import
the UI.

## Crate Map

Truth lives in `Cargo.toml` `[workspace] members` (`ls crates`) plus `scripts/check-architecture.sh`. Do not duplicate the diagram or ownership list here.

Why the split survives: pure-logic crates (`crossh-core`, `crossh-shortcuts`, `crossh-assets`, `crossh-note`, `crossh-terminal`, `crossh-session`, `crossh-update`) must not import `gpui`. `crossh-session` (`crossh-daemon`) owns PTYs, the replay ring, and the persistent workspace (`daemon/workspace.json`, `expected_revision` CAS); the GUI attaches as a byte-stream client (`TerminalType::Remote`) and consumes snapshots, so closing windows never ends sessions and layout survives daemon restarts.

## Boundary Rules

1. `crossh-core`, `crossh-shortcuts`, `crossh-assets`, `crossh-note`, `crossh-terminal`, `crossh-session`, and `crossh-update` must not import `gpui`, `gpui_platform`, or `crossh-ui`. `crossh-ui-base` must not import `crossh-ui`, `crossh-ui-component`, or any application crate.
2. Feature views consume crate-root APIs, not private implementation modules from `crossh-update`.
3. Feature settings stay next to the feature that owns their behavior; the persistence layer composes snapshots without becoming the settings owner.
4. `main.rs` is assembly only: logging, runtime warm-up, platform setup, Crossh theme installation, key bindings, and window boot.
5. Every binary under `src/bin` is thin assembly over crates. No binary may include application source with `#[path]`.
6. `crossh-git` and `crossh-note` own no feature source: they compose `crossh-git-view` / `crossh-note-view` with `crossh-core` launchers and `crossh-ui` theme installation only. Release packaging places all binaries beside one shared `crossh-assets` directory; non-arm64-macOS packaging is built and verified only by GitHub Actions.
7. Git protocol parsing and repository operations, including branch switching, stash lifecycle, and conflict resolution, belong in `crossh-core`; Git Viewer state transitions belong in the UI-independent session layer; GPUI views must not become the owner of Git semantics.
8. Shared GPUI chrome such as `TabStrip`, `TabItem`, `StatusBar`, `StatusMetric`, and Toast/Toaster visuals belongs in `crossh-ui-component`; the component layer owns layout and visual tokens, while feature views own state, content, and callbacks.
9. Shared behavior and geometry (button activation, popup placement, list selection) belongs in `crossh-ui-base`; visual tokens stay in `crossh-ui-component`.

The crate graph is the enforcement mechanism. A logic change that attempts to
reach into GPUI fails at dependency resolution or compilation instead of
relying only on directory conventions.
Each crate README records its responsibility, boundary, public entry points,
and quick verification command for focused validation.

## Config Root

`crates/crossh-core/src/config/mod.rs` is the sole resolver for Crossh paths:

- `CROSSH_CONFIG_DIR` is used directly as the config root, with no extra `crossh` component.
- Without it, the root is `~/.config/crossh` for release builds and `~/.config/crossh-dev` for debug builds.
- Settings are written to and read from `<root>/settings.toml`, with no fallback to other paths.
- The daemon workspace is `<root>/daemon/workspace.json`; startup failures such as a newer workspace format are recorded in `<root>/daemon/daemon.error`.
- On Unix, config directories are restricted to `0700` and config files to `0600`.
- Rolling back to a 0.44.x build loses `recent_local_dirs` and `pinned_local_tabs`: the old build does not read `workspace.json`, and the new version removes those fields the first time it saves settings.

## Decision Notes

The separate `docs/adr/` directory was removed; architecture is enforced by code (the crate dependency graph plus `scripts/check-architecture.sh`).

Tabs use a recursive `PaneNode` tree: `Leaf(Pane)` or `Split { axis: Row | Column, ratio, first, second }`, with `ratio` clamped to `0.05..=0.95`. Nesting is supported without a fixed 2×2 limit.

## Multi-Daemon Workspaces

The GUI connects to the local daemon and every configured remote daemon at the same
time, treating each daemon as its own workspace (`src/features/workspace/shell/workspaces.rs`).
Switching workspaces swaps the active snapshot and parked terminal-view state without
tearing down other daemons' connections or sessions. Workspace snapshots include the
runtime `attached_clients` count (the number of GUI workspace connections attached to
that daemon), which the workspace switcher and connection indicator display.

## Remote Data Target Identity

Remote targets are identified by `DataTarget`: `Local`, or `Remote { name, fingerprint }`
where `fingerprint` is the daemon TLS certificate fingerprint (`crates/crossh-session/src/data/mod.rs`).
Path strings alone, binding names alone, and stale caches from a rebound name cannot merge
local, two different remotes, or a remote whose fingerprint changed.

- The standalone viewers derive isolated single-instance port files from the target:
  local keeps `git.port` / `note.port`; remote uses hashes of `name:fingerprint`
  (`git-remote-<fnv64>.port` / `note-remote-<fnv64>.port`). Viewer processes receive only
  the binding name (plus the remote path for Git) and read credentials from saved config;
  tokens never enter argv or logs.
- `crossh-session::data::DataClient` owns TLS + token handshake, negotiated capabilities
  (`git-v1`, `note-v1`), request multiplexing by `request_id`, chunk reassembly (64 MiB
  general / 256 MiB note list and search), timeouts (30 s Git reads, 5 min Git writes,
  15 s notes), and lazy reconnect after disconnect/timeout.
- `GitBackend` / `NoteBackend` are the sole data boundary for the GUI. Local variants call
  `crossh-core` / `crossh-note` directly; remote variants call the daemon through
  `DataClient` and never fall back to local repositories or a local note database.
  The daemon (`serve_data`) gates requests on authenticated connections that negotiated
  the matching capability, serializes Git writes and note writes, and keeps note `op_id`
  deduplication only for the daemon process lifetime.
- Workspace slots store their negotiated capabilities and a lazily connected data client;
  Git status caches and viewer/note windows are keyed by target identity, while local
  mode remains independent of remote capability negotiation.

## Remote Scratch Terminal

The scratch terminal reuses the existing terminal session protocol instead of adding a
separate RPC: `CreateRequest` carries a backward-compatible `scratch: bool`, and both sides
declare `remote-scratch-v1` (`crates/crossh-session/src/handshake.rs`). A scratch create is
accepted only on a remote (LAN TLS) connection that negotiated the capability; loopback or
unnegotiated requests receive a fixed `capability_required` error and create no session.
For an accepted remote scratch, the daemon ignores client `cwd`/`env`, rejects a non-empty
`command`, resolves the daemon user's home directory as the initial cwd, and spawns the
interactive shell with the daemon's own environment. The session stays unbound from
workspace ownership and never appears in workspace snapshots or persisted layout.

`TerminalView::from_daemon_create_remote` connects via `LinkTarget::Address` with
`LinkMode::CreateScratch` and never sends client paths or environment
(`crates/crossh-terminal-view`). Local scratch keeps `from_daemon_create` with the local
home and caller environment. The workspace gates the status-bar button and command palette
entry on the active slot's negotiated `remote-scratch-v1` capability (the local slot is
always enabled) and tracks the scratch session's `DataTarget`: switching local/remote
targets, changing a remote binding, or changing a same-name binding's fingerprint closes
the old session and lazily creates a new one for the active target. A dead or closed link
shows the error and is rebuilt on the next open; shutdown keeps the bounded 1.5 s `Close`
grace.

## Remote Port Forwarding

Remote port forwarding maps a loopback TCP port on the remote daemon's device
(`127.0.0.1:<remote_port>`) to a local loopback listener (`127.0.0.1:<local_port>`)
without SSH. Both ends declare `port-forward-v1`; the wire protocol keeps version 3 and
appends `ForwardOpen=30`, `ForwardOpened=31`, `ForwardData=32`, `ForwardClose=33`.
`ForwardOpenRequest` carries only the remote port; the daemon always connects to its own
loopback address, so the feature is not a general host/network proxy.

- `crates/crossh-session/src/serve_forward.rs` accepts `ForwardOpen` only on a remote LAN
  TLS connection that negotiated the capability and has no bound session, workspace
  attachment, or active forward. Port `0`/malformed requests return `bad_request`; an
  unreachable loopback target fails after 5 s with `forward_connect_failed`. Once opened,
  the connection is locked to `ForwardData`/`ForwardClose`; other kinds return
  `bad_request`. `ForwardClose` is a directional TCP half-close, and disconnect aborts the
  target reader and drops the target write half.
- `crossh-session::port_forward` binds only `127.0.0.1`, opens one authenticated TLS
  tunnel per local connection (checking the negotiated capability before sending
  `ForwardOpen`), pumps 16 KiB frames with independent local/remote halves so full duplex
  traffic cannot deadlock, and preserves responses after a local write half-close. Its
  supervisor stops replaced/removed jobs and awaits listener release (abort fallback)
  before binding a new task; finished jobs (such as bind failures) are reaped so the next
  plan can retry. Failures stay per rule; the listener keeps running after remote failures
  so new connections recover when the remote target returns.
- Rules live in `remote.toml` under `RemoteConfig.port_forwards`, keyed by binding name
  and separate from `RemoteBinding`, so editing rules never reconnects workspace slots or
  resets sessions. Loading validates per rule (zero/out-of-range/non-integer/duplicate
  `local_port` are diagnosed in `port_forward_errors` and skipped) without dropping valid
  bindings/rules. Removing a binding removes its rules; re-pairing the same name keeps
  them. Rollback limit: an older GUI rewriting `remote.toml` drops `port_forwards`.
- `AppShell` reconciles desired jobs from configured bindings and each slot's negotiated
  capabilities independently of the active workspace. Job ids change whenever any field
  of the full `RemoteBinding` (host/port/token/fingerprint) or rule changes, so old-target
  events are ignored. Status (`WaitingForCapability`, `Unsupported`, `Starting`,
  `Running { local_addr, last_error }`, `Error`) is visible in Settings → Remote, which
  also adds/removes rules and shows load diagnostics; shutdown sends an empty plan to stop
  listeners.
