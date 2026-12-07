# Terminal compatibility

The standards boundary and current claim are tracked in
[`xterm-compatibility-profile.md`](xterm-compatibility-profile.md). This
document describes the existing replay and manual smoke workflows.

This project keeps protocol coverage deterministic and treats full-screen
terminal applications as a separate interactive check. Only the local relay
exists: the daemon spawns local PTYs through `portable-pty`, and there is no
SSH transport (`russh`/`ssh2` are not dependencies). SSH relay is not
implemented, so the checks below cover the local path only.

## Automated checks

Truth lives in `.github/workflows/ci.yml` and `ls tests/fixtures/terminal*`. Do not duplicate the job list or fixture inventory here.

```bash
cargo test --workspace
cargo test --release --test terminal_replay -- --test-threads=1
```

## Implemented protocol surface

The pinned Zed `terminal` crate owns the standards-based VT/xterm emulator
path. It delegates to its pinned `alacritty_terminal` and `vte` dependencies
for ANSI/CSI cursor and screen control, SGR colors and styles, alternate
screen, resize and reflow, bracketed paste, focus reporting, OSC 8
hyperlinks, terminal titles, standard mouse modes (including SGR 1006), and
device-status replies. Crossh does not duplicate that screen state. OSC 52
clipboard store/load is compiled off in the pinned Zed configuration
(`Osc52::Disabled`), so remote programs can neither write to nor read from
the user's clipboard through OSC 52.

Crossh adds the layer around that grid:

- Shell bootstrap hooks for Bash, Zsh, and Fish, used by local
  terminals. Temporary rc/env files (a `--rcfile` script for
  Bash, a `ZDOTDIR` directory with `.zshenv` for Zsh, an
  `XDG_DATA_DIRS`/`vendor_conf.d` file for Fish) inject prompt, command
  start/end, and cwd reporting without modifying the user's shell
  configuration. The marker payload rides the terminal title channel (`OSC 0`
  and `OSC 1337` prefixed `crossh-command=`/`crossh-command-status=` markers,
  base64-encoded) so Zed's normal title events carry it; the
  `crossh-core::terminal` title helpers decode it and the terminal view maps
  it to command-history, cwd, and tab-title events. PowerShell hooks are not
  implemented.
- SSH sessions are not implemented: there is no SSH transport in the
  codebase, and `remote_shell_bootstrap_command` has no production caller
  (it is only re-exported and unit-tested). The daemon spawns local PTYs
  through `portable-pty` only, so terminal access is always local.
- Bell completion notifications, gated by a setting and a focus policy
  (notifications are shown only while the terminal is unfocused).
- OSC 8 hyperlink and URL navigation: hyperlink cells from the terminal core
  and hovered-word detection open through the platform opener.
- OSC 133 A/B/C/D-style markers are emitted by the generated hooks for tools
  that read them; Crossh's own parsing is the title-channel marker path
  described above.
- OSC 7501 Program Status: output bytes are scanned for `OSC 7501` state
  sequences on the PTY read path before the emulator sees them
  (observation-only; the scanner never consumes or rewrites bytes), and the
  parsed state drives tab `app:state` labels, status dots, progress suffixes,
  tooltips and hover cards. The feature probe (`OSC 7501;?`) is answered with
  the supported state set. Hierarchical `id` sub-records, `kind/title`
  fields, `OSC 9;4` progress mapping (low priority, progress only), Inbox
  aggregation, native notifications with jump, and prompt-marker cleanup of
  stale `working/blocked` are implemented (see release notes).

There is no second incremental parser for screen state: output bytes are
consumed by the single Zed/alacritty emulator for the local session, and the title-channel markers hold up across PTY-read boundaries
because they travel through the emulator's normal OSC-title handling. The
only exception is the observation-only OSC 7501 scanner described above,
which watches the same byte stream, alters nothing, and produces no screen
state.

## Deliberate gaps

This is a narrow profile built on the locked Zed terminal core, not an
implementation of every terminal-vendor extension. The following are not
implemented in the current codebase. Several of them *were* implemented by
the pre-Zed self-built renderer (protocol parser, input encoding, image
codecs, and view layers) and were removed when Crossh adopted the Zed
terminal core and its forked `TerminalElement` on 2026-08-08; the
`terminal_compatibility.hex` replay fixture survives from that era. Restoring
them is a deliberate non-goal: terminal work is now bug-fix only.

- Kitty graphics and animation (`APC`): no image transmission, chunking,
  Unicode placeholders, z-ordering, deletion, or acknowledgements. This also
  means no animation-frame controls (`a=f`, `a=a`, `a=c`), no file or
  temporary-file transmission (`t=f`, `t=t`), and no shared-memory transport.
- iTerm2 inline images (`OSC 1337`) and Sixel (`DCS`): not implemented. The
  `OSC 1337` prefix is only used internally by the shell hooks as a title
  marker channel.
- Kitty OSC 99 notifications and OSC 9 / OSC 777 completion notifications:
  not implemented. Only BEL and program-status (`blocked/done/error`) trigger
  a native notification, without chunking, stable-ID replacement beyond
  `program-status:{pane}:{id}`, explicit close, `alive` queries, buttons,
  activation reports, focus actions, expiry, or capability queries.
- Windows Terminal OSC 9;4 progress: mapped to `working/error` (low priority,
  progress only; `0` clears only the 9;4 shadow, 7501 takes precedence).
- xterm `modifyOtherKeys` and the Kitty keyboard protocol: no input-encoding
  support beyond Zed's basic ESC-sequence encoding. The checked-in Vim
  fixture proves the emulator decodes `CSI > 4 ; 2 m` / `CSI > 4 ; m`, not
  that Crossh encodes those levels.
- tmux DCS passthrough, DECRQSS, XTGETTCAP, and urxvt CSI 1015 mouse
  reports: not implemented.
- OSC 52 clipboard: disabled by the pinned Zed configuration (no crossh
  policy layer).
- Terminal-size queries beyond the emulator's built-in replies: the earlier
  claim of `CSI 14/16/18/19 t` handling is not backed by code.
- Crossh-side parsing of external data files, remote paths, or shell config:
  remote paths and shell names are untrusted input and are only used to
  select between the Bash/Zsh/Fish bootstrap scripts or the plain-shell
  fallback.

## Manual vttest pass

`vttest` is intentionally an interactive tool, so it is not presented as a
fully automated CI gate. Install it through the platform package manager when
needed; no vttest dependency is added to this repository.

1. Open a local Crossh terminal.
2. Run `vttest` in the terminal.
3. Follow the program's menu, use its `*` selection/continue entry, and follow
   the on-screen keyboard and mouse hints. Exercise cursor movement, colors,
   scrolling, alternate screen, resize, focus, and mouse reporting where the
   menu offers them.
4. If `vttest` is not installed, skip this
   pass and record that fact in the issue report.

## Suggested real TUI smoke

Run whichever applications are already available, in a local terminal.
Missing applications are skipped rather than installed by CI.

- `tmux`: create a session, split panes and windows, scroll, and resize.
- `nvim`: open a file, move/search, edit, use colors, and resize the window.
- `htop` or `btop`: verify continuously updating rows, colors, and scrolling.
- `fzf`: type a query, move the selection, accept, and cancel.
- `less`: page, search, follow/quit, and resize.
- `lazygit`: navigate panes and dialogs, inspect colors, and resize.
- `yazi`: navigate directories, open/close previews, and resize.

These checks are deliberately manual: terminal applications vary by version,
configuration, and available data, making a scripted CI transcript brittle.

## Issue report details

Include the Crossh commit or version, OS/version, build mode, terminal size,
font or scale settings when relevant, and whether the failure reproduces in a
fresh local session. Record the exact application
and command, minimal reproduction steps, expected versus actual behavior, and
whether a resize or focus change is involved. Attach a screenshot and safe
terminal output or escape-sequence sample when useful; redact paths, host
names, tokens, and other secrets. Note which tools were unavailable or which
manual checks were skipped.