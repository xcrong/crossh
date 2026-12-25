# Proposal

## Why

用户有两台以上设备（如 Linux 桌面 + Mac + Windows），希望在当前设备的 GUI 里直接操作另一台设备上的 crossh daemon。现有 `crossh-session` 已是 C/S 架构（daemon 持 PTY 与工作区，GUI 消费字节流与 `WorkspaceSnapshot`），但 daemon 只监听 `127.0.0.1:0`（`crates/crossh-session/src/instance.rs:196`），客户端连接地址写死回环（`client.rs:182/379/780/828`），发现依赖本机 `daemon.port`。SSH 隧道需在 Windows 侧另配 sshd，不适合作为跨平台的默认体验。

目标是把「本地回环」扩展为「显式开启的局域网直连 + 加密 + 配对鉴权」，让任意平台的 GUI 都能用同一份协议连接另一台设备的 daemon，同时不改动 PTY/工作区协议与本地单机行为。

## What Changes

- daemon 增加默认关闭的局域网监听开关与配对凭证：开启时生成 256-bit 随机令牌与自签 TLS 证书，在局域网接口监听固定端口；关闭时撤销凭证、断开远程连接，回环监听与本地会话不受影响。
- 新增配对串承载 `host:port`、证书指纹与令牌；客户端显式导入配对串后才可连接，证书指纹固定（TOFU），不匹配即拒绝且不自动覆盖。
- 远程连接先建 TLS 再走现有 `Hello` 令牌握手，帧协议与能力集合不变；远程连接禁止 `Shutdown`，且不得触发任何本地 daemon 的拉起、停止或端口文件改写。
- 客户端区分「本地模式」与「选定远端模式」：远端模式下跳过本地工作目录存在性检查（由远端 daemon 的 `is_dir` 与 `ProjectRootMissing` 判定），纯本地附属功能隐藏或禁用；未选远端时行为与现状完全一致。
- 提供 CLI（`crossh daemon remote on/off/pair`、`crossh remote add/list/remove/use`）与 GUI 设置入口管理远端绑定，复用现有状态栏连接指示器与重连循环。
- 可选地用 4 位临时配对码代替手动传递配对串：daemon 将完整配对串（含令牌）上传到 `crossh.xcrong.me` 的配对服务暂存最长 180 秒，一次性兑换；设置页与文档明确披露令牌上传与命令执行权限风险，用户仍可只用局域网配对串直连。

## Capabilities

### New Capabilities

- `remote-crossh`: 局域网监听开关、配对凭证与配对串、TLS 身份固定、远程模式连接生命周期与本地假设隔离。

### Modified Capabilities

- 无。`session-host` 与 `workspace-state` 的会话、回放、输入权、工作区快照语义保持不变；本期无新帧 kind、无新能力标志、无工作区格式变更。

### 与既有 `remote-workspace` 变更的关系

`openspec/changes/remote-workspace/` 是一个范围更大的未实现提案（QUIC、多 daemon 聚合、弱网预测回显与差分、远端只读 exec），评审为「带条件通过」且 C1–C6 未关闭，尚无代码落地。本变更是它的 v1 替代方案：只做单 daemon 局域网直连与加密配对，复用现有 TCP 帧协议，避免一次性引入新传输层、工作区多主与弱网语义。若本变更实施，建议归档 `remote-workspace` 或将其收缩为后续独立提案。

## Impact

- 受影响代码：`crates/crossh-session`（`instance.rs` 监听与凭证、`main.rs` LAN 开关装配、`client.rs` 地址与 TLS 传输、`serve.rs` 远程连接 `Shutdown` 限制、`pairing_service.rs` 配对服务客户端与设备 ID）、`src/features/settings`（远端绑定存储、配对码输入与设置界面）、`src/features/workspace/shell/workspace_connection.rs`、`crates/crossh-terminal-view/src/daemon_link.rs`、`src/app/session.rs`、`src/app/cli.rs`、`src/infrastructure/tray.rs`、`website/worker`（配对码 API 与 Durable Object）。
- 依赖：新增 `tokio-rustls`、`rustls`、`rcgen`（`rustls`/`ring` 已在 `Cargo.lock`）；令牌随机性复用已有的 `getrandom`。无新 crates 进入逻辑层，保持 `scripts/check-architecture.sh` 的 `gpui` 禁令。
- 明确不在本期：QUIC / 连接迁移、mDNS 或广播自动发现、多 daemon 快照聚合、远端只读 exec、文件同步、跨公网直连、`Shutdown` 远程放行、工作区格式版本 bump。配对码服务只临时保管配对串，不解决 NAT 穿透或账号体系。
