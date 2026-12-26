# Design

## Context

现有分层见 `docs/engineering-notes/session-daemon-protocol.md`：`crossh-session` 是纯逻辑 crate，daemon 在 `instance.rs` 用身份锁 + 本机 `daemon.port` 保证单实例并绑定 `127.0.0.1:0`；`serve.rs` 的 `handle_conn` 处理帧；`client.rs` 的 `ensure_daemon` / `Client::connect` / `WorkspaceConnection::connect` 是全部连接入口。协议握手在 `handshake.rs` 用 `verify_handshake` 校验版本与令牌，错误文案固定且不泄露会话信息。

本变更只增加「到达 daemon 之前的一层传输与地址选择」，不引入新帧、不引入新能力标志、不改工作区格式。

## Goals / Non-Goals

**Goals:**
- 任意平台 GUI 通过局域网直连另一台设备的 daemon，TLS 加密 + 证书指纹固定 + 256-bit 令牌鉴权。
- 本地单机行为与现有测试完全不变；远程模式不碰本机 daemon 生命周期。
- 配对一次即用，凭证可撤销，令牌与证书不出现在日志里。

**Non-Goals:**
- QUIC / 连接迁移 / 弱网预测与差分 / 多 daemon 聚合 / mDNS 自动发现（属于或延续 `remote-workspace`）。
- 跨公网直连、文件同步、远端只读 exec、让远程客户端停止 daemon。
- 为本地回环连接加 TLS（同一用户本机进程，无额外收益）。

## Decisions

1. **双监听而非改绑地址。**
   `claim_instance` 继续绑定 `127.0.0.1:0` 并写 `daemon.port`；开启局域网时额外绑定 `0.0.0.0:<port>`（默认固定端口，可配置，不允许 `0`——配对串需要稳定端口）。两个 accept 循环都进 `serve::run`，给每条连接打 `remote: bool` 标记；只有回环 accept 的连接允许 `Shutdown`，LAN accept 的连接回 `Error { code: "shutdown_local_only" }`。这样本地发现与身份锁零改动，也避免用 `peer_addr` 判断带来的误判。

2. **TLS 1.3 + 证书 DER 指纹固定。**
   用 `tokio-rustls`/`rustls` + `rcgen` 生成自签证书；TLS SNI 使用固定值（如 `crossh-remote`），身份由 SHA-256(DER 证书) 指纹唯一确定，不依赖 DNS 名称。TLS 包装完成后再收发现有 `Hello/Welcome`，因此帧编解码与 `handshake.rs` 不用改。客户端校验指纹先于发送 `Hello`，不匹配即断开，不覆盖已保存绑定。备选：Noise/手工 AES-GCM——否，自造握手更容易出错且 `rustls`/`ring` 已在锁文件。备选：mTLS——本期不需要双向证书，令牌已承担客户端鉴权。

3. **配对串同时解决发现、指纹与令牌分发。**
   语法 `crossh-remote://<host>:<port>#<fingerprint>@<token>`；`host` 由 daemon 从本机局域网接口地址推断，用户可手改（例如通过 VPN 地址）。daemon 侧凭证与客户端绑定分别存 `<config-root>/daemon/remote/` 与 `<config-root>/remote.toml`，Unix `0600`、目录 `0700`，不混入通用 `settings.toml`。`remote off` 或轮换即删除 daemon 侧凭证，旧配对串自然失效。令牌从既有 `getrandom` 取 32 字节，比较用常量时间实现。

4. **一个地址载体，一处连接选择。**
   `DaemonAddr` 增加 `host: String`（默认 `127.0.0.1`）与 `tls_fingerprint: Option<String>`（默认 `None`）；`None` 走原明文回环 TCP，`Some` 走 TLS 到 `host:port`。`crossh_session::connect_configured()` 统一决定「本机 `ensure_daemon()` 还是已选远端直连」，`WorkspaceConnection::connect()`、`DaemonLink`、`tray`、CLI 都收敛到它；远程分支不调用 `spawn_detached` / `remove_port_file_if_matches` / `stop_incompatible_daemon` / `daemon_stop`。不新增端点 trait 或抽象层（ponytail：当前只有两种传输）。

5. **GUI 的远端态是连接属性，不是工作区数据。**
   当前选中的远端绑定由本机应用状态持有（不进入 `WorkspaceSnapshot`，不改 daemon 的 `Workspace`）。`open_project_root` 在该状态为真时跳过 `normalize_local_cwd`，由远端 daemon 既有的 `is_dir` 与 `PaneStatusReason::ProjectRootMissing` 给出可用性；系统监控、编辑器打开、`crossh-git`/`crossh-note`、链接预览按同一远端态隐藏或禁用。

6. **协议与版本兼容零改动。**
   `PROTOCOL_VERSION` 仍为 `3`，`MessageKind` 不变，`capabilities` 不变。两端版本不一致仍由现有 `HandshakeError::VersionMismatch` 拒绝；远程连接因 TLS 先建，不匹配时同样在交换会话数据前失败。

7. **配对服务前置校验 + SQLite Durable Object 单实例暂存。**
   4 位码空间仅 10,000，必须与短 TTL、一次性兑换、活跃码上限和限流配合；KV 的最终一致性与非原子兑换不适合作为唯一状态。Worker 在写入前校验配对串与设备 ID；单个 SQLite-backed DO 用同步事务完成唯一性插入、过期清理、`DELETE ... RETURNING` 原子兑换与限流计数，`alarm()` 到期清理明文配对串。限流计数落库避免 DO 驱逐重置；IPv6 按 `/64` 聚合；全局失败熔断要求多个独立来源同时失败，避免少数 IP 锁死所有合法兑换。服务只承担临时存储柜，不引入账号、鉴权或 NAT 穿透；设备 ID 仅作匿名统计，不参与鉴权。

## Risks / Trade-offs

- [Risk] 配对串等同于目标机器的 shell 权限 → Mitigation：默认关闭、令牌 `0600`、不落日志、可一键关闭/轮换；UI 文案明确提示配对即授权。
- [Risk] Windows 首次监听 `0.0.0.0` 弹防火墙授权，macOS 弹「本地网络」权限 → Mitigation：命令输出与文档给出平台提示；不自动尝试绕过防火墙。
- [Risk] 证书轮换导致所有已配对客户端需重新导入 → Mitigation：指纹固定本来就是防中间人的代价；`remote pair` 输出新串，用户显式重配。
- [Risk] 远端模式下本地附属功能突然消失被当成回归 → Mitigation：状态栏显示远端标识与连接原因，设置面板可见当前模式。
- [Risk] 局域网明文令牌嗅探 → Mitigation：TLS 在 `Hello` 之前建立，令牌不出现在明文链路。
- [Risk] 配对码服务暂存含令牌配对串，且 4 位码可被爆破或限流被滥用锁死 → Mitigation：180 秒 TTL、一次性兑换、到期 `alarm()` 清理、活跃码上限 64、按来源/全局限流与多来源熔断、设置页/CLI/README 明确披露并保留不上传令牌的局域网配对串路径。

## Verification Strategy

- 纯逻辑单测（`cargo test -p crossh-session`）：配对串编解码与非法输入拒绝、令牌常量时间比较、远端 `Shutdown` 错误码、地址选择分支（远端不触碰本机 `daemon.port`）。
- 集成测试（`cargo test -p crossh-session --test '*'`）：在环回地址上分别启回环与「LAN」监听，验证 TLS 握手成功、指纹不匹配拒绝、坏令牌固定文案、LAN 连接 `Shutdown` 被拒且本地会话存活、关闭监听后旧配对串失效。
- 门禁：`cargo fmt --all -- --check`、`scripts/check-architecture.sh`（`crates/crossh-session/src` 零 `gpui` 导入）。
- 跨平台手动验收由 CI 的 Windows / Linux 作业与 macOS arm64 本地环境分别覆盖：Windows GUI ↔ macOS daemon、Linux GUI ↔ Windows daemon 的配对、打开远端路径、断线重连、关闭监听。

## Open Questions

- 默认局域网端口取值（建议 `42731`，占用时由用户显式指定；不接受自动改端口，见 Decision 1）。
- GUI 设置面板的最小交互形态：列表 + 「添加配对串 / 使用 / 移除」+ 当前远端标识，不引入多设备同时连接。
