# Design

## Context

现状见 `proposal.md` 的 Why。相关约束：

- 远端 daemon 在 LAN TLS 端口（默认 `42731`）接受已配对连接，握手携带能力交集（`crates/crossh-session/src/handshake.rs`、`serve.rs:624` 的 `handle_conn`）；本机回环连接为明文且 `remote=false`（`serve.rs:356,382`）。
- 帧协议为 4 字节长度 + kind + payload，`MAX_FRAME = 8 MiB`（`protocol.rs:14`），未知 kind 折成 `Unknown` 并由读取循环跳过（`protocol.rs:215`、`client.rs:43`、`serve.rs:224`）；追加 kind 只增不改，协议版本保持 3。
- 每个终端已有独立连接 pump，`DataClient` 使用独立连接；daemon 每个连接在独立 tokio 任务里跑 `handle_conn`。`WorkspaceRuntime` 只承载会话/工作区/Git/笔记。
- 远端绑定与 active 选择在 `remote.rs` 的 `RemoteBinding` / `RemoteConfig` 中，`RemoteBinding` 相等性包含 host/port/fingerprint/token；`sync_remote_workspaces`（`workspaces.rs:283`）在任一字段变化时重连槽位。
- `WorkspaceSlot` 保存最近握手协商能力并提供 `supports(capability)` 门控；`AppShell::new` 会连接本机与所有远端槽位。设置页 Remote 面板在 `src/features/settings/remote.rs`。
- 纯逻辑 crate `crossh-session` 零 GPUI；单个源文件 <2000 行、函数 <100 行（AGENTS.md）。

## Goals / Non-Goals

**Goals:**

- 最小协议增量实现 TCP 端口转发：本机 `127.0.0.1:<local_port>` ↔ 远端 daemon 回环 `127.0.0.1:<remote_port>`。
- 完全复用配对、TLS、令牌握手与能力协商；旧端降级不监听、不回退。
- 规则可持久化、可增删、配置错误与运行状态可观察；编辑规则不触发工作区连接/会话重置。
- 全双工大流量不死锁，并支持 TCP 半关闭；每条规则独立失败与恢复。

**Non-Goals:**

- 不做任意远端主机转发（不提供 `remote_host` 字段或内网代理能力）。
- 不做 UDP、反向转发、单连接多路复用、独立 CLI 管理命令。
- 不改变现有会话/工作区/终端/Git/笔记帧语义与协议版本。
- 不处理 IPv6 监听（仅绑定 `127.0.0.1`；`localhost` 由系统解析回退 IPv4）。

## Decisions

1. **协议追加 4 个 kind，能力 `port-forward-v1`，帧转发 + 每连接独立 TLS 隧道。**
   - `handshake::capabilities::PORT_FORWARD_V1 = "port-forward-v1"`，加入 `server_capabilities` / `client_capabilities`。
   - `MessageKind` 追加：`ForwardOpen = 30`（JSON `ForwardOpenRequest { port: u16 }`）、`ForwardOpened = 31`（空载荷）、`ForwardData = 32`（原始字节块，客户端 ↔ daemon 双向，块上限 `FORWARD_CHUNK = 16 KiB`）、`ForwardClose = 33`（空载荷，表示发送方向的字节流结束，即单向半关闭）。
   - 每条本地 TCP 连接使用一条新的已认证 TLS 连接：握手 → `ForwardOpen` → daemon 回 `ForwardOpened` → 双向帧转发。`ForwardClose` 是方向性半关闭：发送方不再发送 `ForwardData`；接收方 `shutdown` 对应目标/本地写半端，反方向继续转发直到它自己的 `ForwardClose`/EOF；任一方向 IO 错误时取消另一方向并关闭整条隧道。
   - daemon 侧专用连接规则：`ForwardOpen` 仅接受 `state.forward.is_none() && state.bound.is_none() && state.fwd.is_none() && !state.workspace_attached` 的新连接；能力不满足（未协商或本机回环连接）回固定 `capability_required`；请求畸形或端口为 0 回 `bad_request`；仅连接 `127.0.0.1:port`（5s 超时，失败回 `forward_connect_failed`），不接受客户端指定远端主机。成功后发送 `ForwardOpened`、设置 `state.forward`，并 spawn 目标读任务：读目标 TCP 块作为 `ForwardData` 写回，EOF/错误时发 `ForwardClose` 并结束。此后该连接锁定为转发模式：仅处理 `ForwardData`/`ForwardClose`，其他任何 kind（`Create`/`Attach`/`WorkspaceAttach`/`GitRequest`/`NoteRequest` 等）回 `bad_request` 且不执行；收到 `ForwardClose` 时 shutdown 目标写半端并标记该方向已关闭；连接断开/出错时 `DaemonConn::disconnect` abort 目标读任务并 drop 目标写半端。错误请求不创建转发状态且连接仍可处理合法帧。
   - 备选：握手后切原始字节模式。需在 `handle_conn` 拆分前后改路由并绕过帧层容错；帧转发复用 `read_frame`/`send_frame`/`Arc<Mutex<ConnWriter>>`、保留 8 MiB 上限与未知 kind 跳过，且每连接独立任务不会互相阻塞。`ponytail:` 记录：每本地连接一次 TLS 握手与帧拷贝；升级路径是单连接多路复用（带 `forward_id` 的流控帧）。

2. **配置独立于 `RemoteBinding`，加载侧按规则宽松校验。**
   - `RemoteConfig` 追加 `#[serde(default)] pub port_forwards: BTreeMap<String, Vec<PortForwardRule>>`；`PortForwardRule { local_port: u16, remote_port: u16 }`（两端 1..=65535）。
   - 独立 map（而非 `RemoteBinding` 字段）避免 `sync_remote_workspaces` 因规则变化判定 binding 变化而重连/清工作区；`cfg.remove(name)` 删除对应规则，同名重新配对保留 map 项；`add_port_forward` / `remove_port_forward` 校验非零端口并拒绝同绑定重复 `local_port`。
   - `load_config_in` 不再直接反序列化整个 `RemoteConfig`：先按含 `port_forwards: Option<toml::Value>` 的原始结构加载 `remotes` / `active`，再逐项解析 `port_forwards` 表。零端口、越界、非数字、非表结构、同绑定重复 `local_port` 均记录到运行时诊断 `#[serde(skip)] pub port_forward_errors: Vec<PortForwardLoadError>`（`remote: Option<String>, message: String`），合法绑定与合法规则照常加载；重复项记录错误并跳过，避免同端口竞争或静默去重。语法损坏的整份 TOML 沿用现有“返回空配置”回退（本变更不扩大破坏面），但合法 TOML 内的规则错误不再拖垮其他绑定。错误不持久化，重新保存合法配置后清除。
   - `RemoteConfig` 新增字段需同步现有结构体字面量：`src/bin/crossh-git.rs`、`src/bin/crossh-note.rs`、`remote.rs`/`workspaces.rs` 测试等。

3. **客户端隧道与监督器放在 `crossh-session::port_forward`（零 GPUI，`lib.rs` 导出）并保证全双工。**
   - 类型：`ForwardJob { id: u64, addr: DaemonAddr, rule: PortForwardRule }`、`ForwardPlan { jobs: Vec<ForwardJob> }`、`ForwardEvent { job_id, Bound { local_addr } | BindFailed(String) | TunnelFailed(String) | Stopped }`。`ForwardJob` 的完整目标以 `DaemonAddr`（host/port/token/fingerprint）携带；id 由 GUI 在目标身份变化时更新，用于隔离新旧任务事件。
   - `run_port_forward(job, shutdown: watch::Receiver<bool>, events)`：绑定 `127.0.0.1:local_port`（失败立即 `BindFailed` 返回）；成功后 `Bound(local_addr)` 并循环接受连接/shutdown；每条本地连接放入 `JoinSet`，停止时 abort all。每条本地连接：
     1. `connect_stream(&addr)` → Hello（`client_capabilities()` 含 `port-forward-v1`）→ Welcome；未协商出 `port-forward-v1` 时不发 `ForwardOpen`，返回可见错误。
     2. 发送 `ForwardOpenRequest { port: remote_port }`，有界等待（`FORWARD_OPEN_TIMEOUT = 5s`）`ForwardOpened` 或 `Error`。
     3. 拆分为 TLS 读/写半端与本地 TCP 读/写半端，两个方向用**独立任务**并行：`local→remote` 读本地块发 `ForwardData`，本地 EOF 发 `ForwardClose` 并结束；`remote→local` 读服务端帧，`ForwardData` 写本地，`ForwardClose` 时 shutdown 本地写半端并结束。任一任务出错或监听停止时取消另一任务并关闭两端；半关闭只结束对应方向，另一方向继续排空。独立任务使单方向写阻塞不会卡住反方向读取，避免满双工死锁。
     4. 隧道失败发 `TunnelFailed { job_id, message }` 并记录日志（不含 token/载荷），监听器继续运行；远端恢复后的新建本地连接重新拨号。
   - `run_supervisor(plans: mpsc::UnboundedReceiver<ForwardPlan>, events: UnboundedSender<ForwardEvent>)` 串行管理任务生命周期：收到新 plan 时先计算目标键（完整 `ForwardJob` 相等性）差异；对需移除/重建的任务发送 stop，**await 其 JoinHandle（超时兜底 abort 并 await）** 确保旧 `TcpListener` 已释放后再启动任何新任务；再 spawn 新任务并存入活动表；同时清理 `is_finished()` 的已完成任务（`BindFailed` 或自行结束），使下一次 plan 可重试。停止被移除任务后发 `Stopped { job_id }`。通道关闭时停止全部任务。supervisor 的 JoinHandle 由 GUI 持有，`begin_shutdown` 发送空 plan 并 abort/等待。

4. **GUI 按完整绑定身份对账，状态与旧事件隔离。**
   - `AppShell` 新增：`forward_plan_tx`、`_forward_supervisor_task`、`_forward_event_task`、`forward_next_id: u64`、`forward_jobs: Vec<ForwardJobSpec { id, binding: RemoteBinding, rule }>`、`pub(crate) port_forward_status: BTreeMap<(String, PortForwardRule), PortForwardStatus>`；运行时事件经 tokio mpsc → `cx.spawn` 任务回主线程。
   - `PortForwardStatus { WaitingForCapability, Unsupported, Invalid(String), Starting, Running { local_addr: SocketAddr, last_error: Option<String> }, Error(String) }`。等待能力用于槽位尚未完成握手；已握手但未协商到能力或能力被移除显示不支持；配置错误由加载诊断显示。
   - `reconcile_port_forwards`：从 `remote::load_config()` 与工作区槽位生成本地期望列表：
     - 槽位本地/无绑定：忽略（不监听、不回退）。
     - 远端槽位 `!supports(PORT_FORWARD_V1)`：若 `slot.connection.is_some()` 或 `slot.capabilities` 非空 → `Unsupported`（并停止旧任务）；否则 `WaitingForCapability`。
     - 具备能力：遍历该绑定的合法规则；沿用仅当完整 `RemoteBinding`（name/host/port/fingerprint/token）与规则都未变化时复用的 `job id`；否则分配新 id，使 supervisor 停旧启新；初始化状态 `Starting`（复用旧 id 保留已有状态）。
     - 生成 `ForwardPlan { jobs }` 发给 supervisor；删除已移除规则的状态。配置加载诊断在设置面板显示。
   - 触发点：`AppShell::new`、`run_slot_connection` 握手应用能力后、`sync_remote_workspaces` 结束；与 `active_workspace` 无关。编辑规则只走 `sync_remote_workspaces` 的转发对账（规则不在 `RemoteBinding` 内，槽位连接不重置）。同名换 host/port/token/指纹都会更新 job id，旧事件因 id 不在 `forward_jobs` 中被忽略。`begin_shutdown` 发送空 plan 停止监听。
   - 备选：直接在 AppShell 持有 JoinHandle 并在事件回调里同步 stop/bind。无法保证旧监听释放后再 bind 且事件易竞态，故采用串行 supervised 任务。

5. **设置页 Remote 面板增加规则管理。**
   - `SettingsWindow` 新增：`forward_remote_select: Option<String>`、`forward_remote_select_open: bool`、两个数字 `LineInput`（`forward_local_port_input` / `forward_remote_port_input`，仅数字、最多 5 位）。面板展示绑定下拉、两个端口输入、添加按钮；按绑定列出规则 `127.0.0.1:<local> → 远端 127.0.0.1:<remote>`、状态文案与移除按钮，并在列表上方显示 `remote_config.port_forward_errors` 中的配置错误。
   - 添加/移除调用 `RemoteConfig::add_port_forward` / `remove_port_forward` 校验，失败写入 `remote_notice` 不保存；成功后 `persist_remote_config` → `sync_remote_workspaces` 触发对账（不重连槽位）。状态通过 `window.rs` 新增的 `pub(crate)` 只读 helper 从 `self.shell.upgrade()` 读取（`shell` 字段在 `window.rs` 私有，不能从 `remote.rs` 直接访问）。
   - `locales/zh-CN.yml` 与 `locales/en.yml` 增加对称文案；现有 `i18n_locale_files_have_identical_key_sets` 测试保持通过。

6. **安全与兼容边界。**
   - daemon 仅接受已配对 LAN TLS 连接且协商 `port-forward-v1`；本地回环连接即使声明能力也拒绝；目标固定 `127.0.0.1`，不接受主机字段，不成为内网代理。
   - 客户端监听固定 `127.0.0.1`，不暴露局域网；TLS 加密整条隧道；日志/错误不含 token、指纹原文、转发载荷；`DaemonAddr`/`RemoteBinding` Debug 已脱敏。
   - 旧 daemon 不声明能力 → GUI `Unsupported` 且不绑定端口；旧 GUI 不声明能力但新 daemon 声明 → 互不发送转发帧；协议版本仍为 3，未知帧跳过不变。旧版本 GUI 不识别 `port_forwards`，若其重写 `remote.toml`（如切换工作区写入 active）会丢弃规则：这是混合版本的已知降级限制，设计明确记录，不破坏新版本格式。

## Risks / Trade-offs

- [每条本地连接一次 TLS 握手，连接数高时有延迟与文件描述符开销] → 局域网开发场景可接受；每条连接独立、失败互不影响；升级路径为单连接多路复用（决策 1 `ponytail:`），本期不做。
- [帧拷贝/分配开销] → 16 KiB 块降低开销，受 `MAX_FRAME` 上限保护；不记录载荷。
- [满双工死锁/半关闭截断] → 客户端两个方向使用独立任务与独立读写半端，daemon 读目标与主循环写目标分离；`ForwardClose` 表示方向性半关闭；测试覆盖大流量并发双向与半关闭请求/响应。
- [替换监听触发 EADDRINUSE 竞态或失败任务滞留] → 监督器停止旧任务并 await（超时 abort 并 await）释放监听后才启动新任务；清理 `is_finished()` 任务，`BindFailed` 规则状态 Error 并在下一次对账重试；测试覆盖同端口换目标重启与失败后重试。
- [GUI 事件竞态/旧目标状态污染] → 任务 id 仅在完整 `RemoteBinding`+规则不变时复用；事件只带 job id，主线程忽略不在当前 `forward_jobs` 的事件；测试覆盖同指纹换 host/port/token。
- [手工 `remote.toml` 非法规则拖垮配置] → 宽松分字段加载 + 规则级诊断；合法 TOML 内非法端口/重复只影响该规则；语法损坏整份文件仍沿用原有空配置回退（已知边界）。
- [远端断线时监听器仍占端口但新连接失败] → 有意保持端口稳定，远端恢复后新连接自动可用；`last_error` 可观察。
- [跨绑定/外部进程端口冲突] → bind 失败显示 Error，不自动换端口；其他规则不受影响。
- [回滚到旧 GUI 会丢规则] → 迁移说明明确：旧 GUI 重写 `remote.toml` 时丢弃 `port_forwards`；需要保留规则时先备份配置，回滚仅影响转发，不影响会话/工作区。
- [极大并发连接资源] → 每连接独立隧道；令牌持有者已具备远端 shell 权限，信任边界未扩大；后续可加并发上限。

## Migration Plan

1. 先落 daemon 侧能力声明与转发帧处理（含未协商/回环/专用连接/半关闭/清理测试），旧 GUI 不受影响。
2. 再落 `crossh-session::port_forward`（隧道+监督器）与 `RemoteConfig.port_forwards`/宽松加载校验，默认无规则时不监听，旧 `remote.toml` 直接加载。
3. 最后接入 GUI 对账/状态/设置面板与退出清理，旧 daemon 下显示不支持且不监听。
4. 回滚：回滚 GUI 停止监听并隐藏规则；回滚 daemon 后新 GUI 协商不到能力自动停用；旧版本 GUI 重写 `remote.toml` 会丢失 `port_forwards`（无向后未知字段保留），回滚前备份规则，不影响会话/工作区/工作区格式。

## Open Questions

- 无；本期固定：仅 TCP、仅远端回环目标、仅设置面板管理、每本地连接独立 TLS 隧道、支持半关闭、协议版本 3。
