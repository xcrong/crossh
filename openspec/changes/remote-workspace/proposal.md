# Proposal

## Why

本地单机模式限制了 crossh 的使用场景：开发者在 Linux 服务器上有常跑的项目与会话，但本地 crossh 无法把远端项目当作本地一个项目直接打开与操作。现有 `crossh-session` 已是 C/S 架构（daemon 持 PTY + WorkspaceActor，GUI 为字节流客户端），但传输写死为 `127.0.0.1` TCP 字节流，对高延迟敏感且无远端概念。现在是将本地回环扩展为可寻址 daemon 网、实现“远端即本地项目”的时机。

## What Changes

- 新增远端设备与端点概念：`RemoteHost`（SSH alias / QUIC 直连地址）+ `DaemonEndpoint { Local | SshTunnel | Quic }`，本地与远端 daemon 可被 GUI 同时连接与复用。端点收敛到新增 `crossh-link`，上层会话与工作区连接不变；`quinn` 与降级 TCP 均经该层收敛。
- 远端项目即本地项目：`Project` 新增 `remote?: { host_id, remote_root, … }`，身份键为 `(host_id, remote_root)`，与本地 `root` 正交；本地 WorkspaceActor 仍是布局唯一真相并串行仲裁，PTY 真相下放到各 daemon；远端 pane 与本地 pane 共用 tab/分屏/ratio/focus 逻辑。远端可用性走远端探测而非本地 `is_dir`，持久化格式版本与旧版拒绝语义由 spec 定义。
- 传输协商优先 QUIC：仅当握手交集含 `quic-v1` 时使用 `quinn` + TLS 1.3 + 连接迁移，`Input` 高优流与差分低优流分离；否则 MUST 降级 TCP。降级保留除迁移外的同一语义，输入优先降级时 MUST 可观察（UI 角标与日志）。
- 弱网语义：行编辑本地预测回显（全屏 TUI 关预测）；超车帧丢弃只发生在传输层（按序号丢弃被超车帧），差分由已持有字节流的 GUI 侧计算，daemon 不新增 VT 网格状态；差分仅当交集含 `screendiff-v1` 且对端声明消费能力时发送，否则 MUST 回退字节回放。全屏重连复用现有 `replay_prelude + redraw_nudge`，不靠字节回放重建屏幕。
- 远端执行通道：Git 状态/历史/分支等只读先行走远端 `exec`，allowlist 由 daemon 侧强制（GUI 自律不算），解析仍在本地 `crossh-core`；写操作与文件同步不在本期。
- 断线隔离与聚合位置：多 daemon 快照聚合住 GUI 侧新模块，不进 `WorkspaceActor`；每个 `RemoteRef` 独立 `watch` 连接状态，远端掉线只标该 Project `Unavailable`（保留 `Live+session` 加降级角标，不清空会话），不影响本地布局与其他远端。

## Capabilities

### New Capabilities

- `remote-workspace`: 远端 host 管理、daemon 端点连接、远端项目打开/遗忘/状态观察、多 daemon 快照聚合（GUI 侧）。覆盖“连上 Linux 后把服务器项目当本地项目”的完整行为。

### Modified Capabilities

- `session-host`: 接入与传输语义从“本地 TCP 字节回放”升级为“协商到才用 QUIC 差分 + 输入优先 + 全屏/行编辑分流 + 连接迁移续接”。旧 TCP 字节流保留为降级路径，无 `screendiff-v1` 交集时 MUST 回退字节。
- `workspace-state`: 工作区从“单 daemon 单文件真相”扩展为“本地布局真相 + 多 daemon 会话真相聚合”，新增 remote 项目的状态与可用性语义；各 daemon revision 独立、不合并，布局 revision 只归本地。

## Impact

- 受影响代码：新增 `crates/crossh-link`（端点抽象、QUIC/TLS/降级收敛；同步进 `docs/architecture.md` crate 图与 `scripts/check-architecture.sh` 执法、`Cargo.toml` workspace lints）；`crates/crossh-session/src/client.rs`（endpoint 抽象）、`protocol.rs`（新增帧 kind 只增，帧表与 `Attach.end_seq` 兼容字段由 spec 定死）、`serve.rs`（传输层丢帧与续接）、`workspace.rs` 下新 `remote` 模块（`RemoteRef/RemoteHost/RemoteStatus`，`workspace_actor.rs` 保持只拥有本地模型）、`crossh-terminal-view`（预测回显与差分渲染）、`crossh-git-view`（远端 exec 只读）。
- 协议：`MessageKind` 新增值，`decode_frame/read_frame` 双向 `Unknown` 跳过，保持新老混跑；握手 `capabilities` 新增 `remote-v1/quic-v1/screendiff-v1`，缺失语义由能力矩阵定义（逐能力拒绝/降级，per-daemon 连接粒度，保本地可用）。
- 依赖：新增 `quinn`（纯 Rust + tokio）；认证为 TLS 1.3 + token 双层，token 分发通道、首次指纹确认与轮换由 design 定死，SSH 隧道首版保留为兼容路径。
- 明确不在本期：文件双向同步/rsync/mount、远端 Git 写操作（switch/stash/conflict）、多设备 workspace CRDT/主从合并、Tailscale/mDNS 自动发现（仅手动 `remote add`）、daemon 侧 VT 网格渲染。
