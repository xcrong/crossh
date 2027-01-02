# Design

## Context

动机见 `proposal.md` 的 Why，行为契约见 `proposal.md` 的 Capabilities 与三份 delta spec（`specs/remote-git/spec.md`、`specs/remote-note/spec.md`、`specs/remote-crossh/spec.md`）。现有约束：

- `crates/crossh-session` 已提供长度+kind+JSON 帧协议、版本与能力交集握手、TLS 指纹与令牌校验、回环/LAN 同一帧路由；`serve.rs` 当前在单连接循环内串行处理帧，`read_frame` 双向跳过未知 kind。
- 主 GUI 按 `WorkspaceKey::{Local, Remote(name)}` 同时连接本地与全部远端绑定；`RemoteBinding`（含 host/port/fingerprint/token）由 `crossh_session::remote` 保存在用户配置中，主 GUI、设置与托盘等读取；查看器只接收绑定标识并自行读取保存凭证。
- `crossh-git-view` 的 `session.rs` 是零 GPUI 状态机，已有 `GitOperation` 枚举；`window.rs` 直接调用 `crossh_core::git_*`。`crossh-note-view` 直接持有 `crossh_note::NoteStore`，部分调用在主线程同步执行。两者都是独立进程，各自经 `single_instance` 的单窗口模型复用本地路径。
- 纯逻辑边界：`crossh-session` / `crossh-note` / `crossh-core` 零 GPUI；独立二进制是薄装配；单个源文件 <2000 行、函数 <100 行。
- 临时终端目前只在本地模式可用：`TerminalView::from_daemon_create` 固定 `LinkTarget::Local`，`scratch_initial_cwd` 使用客户端本机 `dirs::home_dir()`，`Client::create_shell` 发送客户端 `caller_env()`；主窗口在 `remote_mode` 下于状态栏、命令面板、toggle/show 与切换工作区处隐藏/禁用/关闭它。`DaemonLink`/`Client::connect_to` 已支持 `LinkTarget::Address(DaemonAddr)` 的 TLS + 令牌连接，`serve.rs` 当前只对 `Shutdown` 限制远端连接，`Create` 未做远端区分。

## Goals / Non-Goals

**Goals:**

- daemon 以结构化 RPC 提供远端 Git 全量查询/操作与 daemon 侧笔记读写，权限继承既有 TLS + 令牌握手。
- Git Viewer、主窗口状态栏 Git 状态与 Note Viewer 复用同一套 UI/状态机，仅替换数据源；本地模式路径与行为保持不变。
- 客户端/daemon 新旧版本能力协商降级，不因缺少远端数据能力影响既有会话与工作区功能。
- 本地与各远端、以及远端路径之间严格按目标身份隔离，令牌不进入独立进程命令行或日志。
- 远端临时终端复用既有终端会话协议与能力协商（`remote-scratch-v1`），在活动远端 daemon 创建并由 daemon 解析主目录与环境；本地临时终端保持原行为。

**Non-Goals:**

- 不把 Git/笔记解析逻辑复制到客户端或 daemon 两份；不新增通用 shell `exec` 代理（远端临时终端仅复用既有终端会话协议创建交互 shell，不提供任意远程命令接口）。
- 不迁移本地模式的 Git Viewer / Note Viewer 走 daemon（本地仍用本机子进程与本地 `note.db`）。
- 不做文件同步、笔记多端合并/CRDT、远端系统监控/编辑器/链接预览，也不复活已归档 `remote-workspace` proposal 中的 QUIC/多 daemon 聚合方案。

## Decisions

1. **新增 `git-v1` / `note-v1` 能力与追加帧，协议版本仍为 3。**
   在 `handshake::capabilities` 追加 `git-v1`、`note-v1`，`server_capabilities`/`client_capabilities` 同时声明；`protocol::MessageKind` 只追加 `GitRequest`、`GitReply`、`NoteRequest`、`NoteReply` 四种帧，载荷为带 `request_id` 的 JSON。旧对端靠未知 kind 跳过与未知能力忽略继续工作；新客户端仅在握手交集含对应能力时发送请求。需要破坏性字段变化时才提升 `PROTOCOL_VERSION`。
   备选 1：提升协议版本——会让新旧端所有连接在握手阶段拒绝，破坏现有本地/远端兼容；不可取。
   备选 2：复用通用 `exec` 通路跑 `git`——需要在 daemon 维护命令 allowlist 与参数解析，且客户端要解析 stdout；结构化 RPC 可直接复用 `crossh-core` / `crossh-note` 的唯一语义与校验。

2. **daemon 无状态代理 Git，笔记以 daemon 侧 `note.db` 为权威源。**
   Git 请求按分支调用现有 `crossh-core` 函数（`git_status::inspect`、`git::scan_changes/diff/stage/...`、`git_history`、`git_branch`、`git_stash`、`git_remote`、`git_worktree`、`git_conflict`），daemon 不缓存仓库数据；笔记请求调用 daemon 侧共享的单个 `NoteStore`（单飞懒打开 `open_default()`，复用现有 schema/WAL/busy_timeout/软删语义），首开失败不缓存、下次请求重试。
   对现有结果类型补齐 `serde` 派生并以结构化结果传输。在 `crossh-core` 抽取公共凭据脱敏函数并在所有 Git `CommandFailed` 出口统一应用（本地与远端共用，删除 worktree 私有副本），daemon 错误映射复用之；笔记失败 MUST 原样保留既有稳定错误码（`empty_content`、`content_too_large`、`not_found` 等），人类文案可另附，不能只返回字符串。`GitSession` / Note UI 不需要知道线缆类型。
   笔记写请求在 daemon 侧由独立写队列/锁串行化并复用 `NoteStore` 内互斥；`purge_deleted` 由打开笔记视图的客户端在 attach 时发一条带保留期的请求（与本地 `SOFT_DELETE_RETENTION_SECS` 对齐），失败只 warn；`NoteStore.recovered_from` 随 store-open 状态回传，远端 Viewer 复用现有备份恢复提示。create/update 请求携带客户端生成的 `op_id`，daemon 对最近成功的 `op_id` 返回同一结果（按操作类型隔离、有界内存 LRU：最多 256 条 / 16 MiB，超限按 LRU 淘汰，重启丢失，只用于断线重试去重），保证保存超时重试不重复创建；该保证限定为同一 daemon 进程未重启且结果尚未被淘汰（daemon 重启或 LRU 淘汰后的重试按新请求处理，见 Risks）。
   备选：daemon 缓存 Git 结果——远端工作树随时被 shell/外部进程改变，缓存会产生陈旧数据且需要失效协议；不做。

3. **RPC 放在独立数据连接上，服务端阻塞工作卸载到 blocking 线程池。**
   `crossh-session` 新增 `DataClient`（阻塞门面 + 内部专属 tokio 运行时/连接线程），底层复用 `remote::connect_stream` 与 `HandshakeRequest`，按 `DaemonAddr`/`RemoteBinding` 建连；每个请求带单调递增 `request_id`。`DataClient` 持有可复用长连接，连续请求只握手一次，断线/超时后下一次请求懒重建；读查询 30s、Git 写操作（含 push/pull/fetch/fetch-all）5min、笔记请求 15s 超时，断开即让在途请求失败。daemon 对 Git/笔记请求 `spawn_blocking` 执行，不阻塞连接读循环与同 daemon 的会话/工作区流量；同连接允许有限并发在途请求，回执按 `request_id` 匹配，每连接在途/队列有上限。
   Git 写操作在 daemon 侧用单独 `tokio::sync::Mutex` 串行化（读查询并发），取锁有界等待 30s 后返回独立 `busy` 错误；锁以 owned guard 移入 blocking 闭包，客户端超时/断线不取消已开始的服务端操作，以重连刷新为准。笔记写由 daemon 写锁 + 共享 `NoteStore` 串行保证。daemon 监听/处理逻辑放独立模块（如 `serve_data.rs` / `data_protocol.rs`），`serve.rs` 保持帧路由；Git/Note 大结果分片，单请求重组上限通用 64 MiB、笔记 `list/search` 256 MiB（`ponytail:` 记录满长度笔记列表上限与分页升级路径），超限返回可展示错误并丢弃缓冲。
   握手首帧非 `Hello` 时先回固定 `ErrorPayload` 再断开；已认证连接的畸形 Git/Note 帧回固定错误、保持连接且清理不跳过；未协商能力的帧回固定能力错误且不进入仓库/笔记处理。
   `workspace` 连接不承载 Git/笔记 RPC；主 GUI 的远端状态栏 Git 状态通过同一 `DataClient` 按活动远端绑定查询并缓存，避免长 `push/fetch` 拖慢工作区快照通道。
   备选：复用 `WorkspaceConnection` 单连接多路复用——需要改动现有工作区帧分发和背压，且 Git/笔记大结果会与布局快照共用通道；独立数据连接更隔离。

4. **大结果分片，沿用单帧 8 MiB 上限。**
   diff、提交文件 diff、长历史/笔记结果统一编码后按块拆分到多个 `GitReply`/`NoteReply` 帧（每片带 `request_id`、序号与结束标记），客户端按请求重组；单请求重组上限通用 64 MiB、笔记 `list/search` 256 MiB，超限返回可展示错误而不是 panic 或无限分配。断线/超时丢弃不完整重组缓冲，后续同/新请求不受污染。
   备选：直接提高 `MAX_FRAME`——会放大所有连接的分配上限，且单个超大 frame 仍无出路；分片只在数据结果路径增加少量状态。

5. **数据源后端放 `crossh-session::data`，Viewer 保持本地实现原样。**
   在 `crossh-session` 新增零 GPUI 的 `data` 模块（依赖 `crossh-core` 与 `crossh-note`），定义 `DataTarget { Local | Remote { name, fingerprint } }`、`GitBackend`（同步方法：Local 调现有 `crossh-core` 函数，Remote 调 `DataClient`）与 `NoteBackend`（Local 包装 `NoteStore`，Remote 调 `DataClient`）；主 GUI 与 `crossh-git-view`/`crossh-note-view` 共用同一套后端，两个 View 层 crate 增加 `crossh-session` 依赖（均零新增 GPUI 边界，`crossh-session` 仍是纯逻辑 crate）。`crossh-git-view` 的 `session.rs` 请求携带 `DataTarget + 路径`，`window.rs` 不再直接 import `crossh_core::git_*` 数据函数；`open_worktree` 的存在性判定改走 backend（远端由 daemon 判定）。主 GUI 的 `GitStatusCache` 条目为 `{ status, error }`，key 从 `PathBuf` 变为 `(DataTarget, path_string)`，仅 `DataTarget::Local` 走本机 `dunce::canonicalize`；状态查询接口为 `Result<Option<GitStatus>, String>`（`Ok(None)` 非仓库、`Err` 连接/daemon 错误），失败保留旧 status 并挂 error。
   `crossh-note-view` 把主线程同步 store 调用改为在 `background_executor` 执行，并增加挂起意图状态机：`pending_action { Select | New | Reload | Close | Delete | Restore | Pin }` + 请求代际 + 目标 id/op_id；保存/删除等在途时推迟选择、新建、刷新、关窗，成功才落地、失败/超时保留草稿、脏状态与旧列表并显示可重试错误；距上次请求超时/断线的 create 重试使用同一 `op_id`，由 daemon 幂等表返回首次结果。窗口动作代码按行数拆到独立模块，避免逼近 2000 行。
   daemon 侧 `NoteStore` 与本地 `crossh-note` 共用同一 SQLite 文件，靠既有 WAL + `busy_timeout(5s)` 支持并发进程；daemon 仅在首次收到笔记 RPC 时单飞懒打开，避免未使用笔记时创建/迁移数据库。
   备选：让 UI 直接按 `remote_mode` 分支处理——会把协议、错误与路径身份散落到视图层，且难以对本地/远端复用同一状态测试；不做。

6. **目标身份贯穿端口文件、参数与窗口选择。**
   目标身份为 `DataTarget::{Local, Remote { name, fingerprint }}`（由现有 `WorkspaceKey` 与绑定数据派生）；`sync_remote_workspaces` 检测到槽位绑定（含指纹）变化时移除该槽位旧目标的状态缓存，查看器不复用旧目标窗口。主 GUI 启动远端查看器时只传 `--remote-binding <name>`（不传 token）及远端 cwd（Git 必需）；查看器从 `crossh_session::remote` 读取保存的绑定并用指纹确认目标，若绑定已更换指纹则视为新目标。单实例端口文件按目标派生：本地保持 `git.port` / `note.port`，远端用 `name+fingerprint` 哈希派生独立端口文件（`single_instance` 泛化为显式端口文件转发）；因此每个目标有自己的查看器进程/窗口，同一目标下不同 cwd 仍复用并切换，不同目标或多远端同路径互不串数据，运行中的旧本机查看器（只用 `git.port` / `note.port`）也不会被远端请求误聚焦。
   远端目标启动时子进程 `current_dir` 固定为系统临时目录（与 `note_launcher` 一致），不把远端路径交给 `Command::current_dir`；`crossh-git.rs` 对远端目标跳过本机 `canonicalize`/`is_dir` 并始终尝试转发；路径按远端字符串校验仅拒绝空串与 `\n/\r/\0` 等控制字符（非法由 daemon 返回错误），不在宿主机做 `is_absolute`/相对本机 cwd join/`exists()`。`crossh git` / `crossh note` 命令行入口保持本地语义并拒绝远端参数；`--remote-binding` 仅作为独立查看器二进制内部参数。
   备选：只传路径——本地与远端、多个远端的 `/repo` 会在单窗口与缓存中串数据（spec 明确禁止）；不做。把 token 放命令行会泄露给 `ps`/审计日志；只传绑定名。

7. **能力缺失与失败态复用现有 UI 语义。**
   `WorkspaceConnection::connect_to` 反序列化并保留 `HandshakeOk.capabilities`，`WorkspaceSlot` 按槽位保存该能力集合，主窗口/命令面板仅按它决定远端 Git/Note 入口可用性；本地槽位始终按本机行为启用，不依赖远端能力。未协商保持原 `remote_mode` 禁用路径。Git/笔记窗口在远端连接失败、超时、协议拒绝时显示可重试错误；读取保留上次成功列表，写失败保留未提交草稿/不更新成功状态；状态栏 Git 查询失败保留旧状态并显示错误，不当作非仓库。daemon `Shutdown` 对远端仍拒绝等既有约束不变；绕过握手、未协商能力或畸形帧按决策 3 返回固定错误且不进入仓库/笔记操作；旧 daemon 跳过未知帧不回复时客户端表现为有界超时错误而非误判成功。
   恢复按目标复用长连接、断线/超时后下一次请求懒重连，不新增后台常驻订阅；现有 Git Viewer 周期刷新、手动刷新与 Note 重试/刷新足以收敛。含 token 的 `RemoteBinding`/`DaemonAddr` 改为手写脱敏 `Debug`，新日志/错误禁止打印完整请求载荷、令牌、配对串或笔记正文。

8. **远端临时终端复用既有终端会话协议，新增 `remote-scratch-v1` 能力与 daemon 侧 scratch 语义。**
   在 `handshake::capabilities` 追加 `remote-scratch-v1`（注释写明不支持的对端：客户端隐藏/禁用远端临时终端且不回退本机，daemon 拒绝未协商的 scratch 创建并回固定能力错误），`server_capabilities`/`client_capabilities` 同时声明；协议版本仍为 3。`CreateRequest` 只追加 `#[serde(default)] scratch: bool`，不新增帧 kind，也不改 `Create`/`Attach`/`Input`/`Resize`/`Close` 流式路径；`DaemonLink` 已支持 `LinkTarget::Address(DaemonAddr)`，`Client::connect_to` 对带指纹的地址已有 TLS + 令牌握手。
   daemon 的 `handle_create` 接收本次连接的 `remote` 标志与协商能力：请求携带 `scratch: true` 时 MUST 位于已协商 `remote-scratch-v1` 的连接，否则返回固定 `capability_required` 且不创建会话；远端 scratch 忽略客户端提供的 `cwd`/`env` 并拒绝非空 `command`，初始 cwd 由 daemon 解析为 daemon 用户主目录、环境使用 daemon 自身快照（走既有 `env: None` + `effective_env` 路径）；主目录解析失败返回可展示错误，不回落到 daemon 进程当前目录/临时目录。会话进入既有会话表但不绑定工作区、不出现在工作区快照与持久化布局中（`ROLE=none` 语义同本地临时会话）。非 scratch 的本地/远端 `Create` 保持既有语义不变（含 `crossh run` 与工作区 pane 创建）。
   客户端侧：`TerminalView`/`DaemonLink` 增加远端 scratch 创建目标（`LinkTarget::Address` + scratch 请求，`Client` 新增发送 `scratch: true, cwd: None, env: None` 的方法），本地临时终端仍走 `from_daemon_create` 的本机 home + 调用方环境；`scratch_initial_cwd` 只服务本地模式，远端不向 UI 传入客户端路径，初始 cwd 以 `Attached`/`Meta` 回报的 daemon cwd 为准。`LinkMode::Create` 需区分本地 shell 与远端 scratch 请求，避免把本机路径/环境编码进远端帧；发送 scratch 前校验 `Client` 握手协商结果包含 `remote-scratch-v1`，未协商时不发送请求并显示可见错误。
   门控与生命周期：状态栏按钮、`PaletteAvailability::for_slot`、`toggle/show_scratch_terminal` 与 `ensure_scratch_terminal` 按活动槽位 `supports(REMOTE_SCRATCH_V1)` 决定启用（本地槽恒 true），不再用整块 `remote_mode` 禁用；命令面板在远端无能力时隐藏该项，能力就绪后启用。切工作区按目标身份（`Local` 或 `Remote { name, fingerprint }`）比较，目标变化时先向旧目标发送 `Close` 并清空视图/订阅，下次打开针对新目标懒创建；同一目标保持现有单例复用。链路 `Dead`/`Closed` 时清理临时终端视图，下次打开按当前目标重建；退出保持现有有界 `Close` 宽限（1.5s），不阻塞退出。
   备选：新建专用 scratch RPC/会话类型——与既有 `Create`/流式协议重复且需重做回放、输入权、多客户端尺寸等既有语义；复用 `Create` 加 capability + scratch 标志更小且与终端会话协议一致。备选：远端 scratch 继续传客户端 cwd/env——会把客户端本机路径/环境带给远端且远端通常不存在该路径；不做。

## Risks / Trade-offs

- [大 diff、长历史或长笔记列表超过单帧上限] → 决策 4 分片 + 通用 64 MiB / 笔记 list/search 256 MiB 单请求上限，超限返回错误并丢弃缓冲；单测覆盖分片、重组、清理与超限。
- [Git 写操作串行化范围过粗，跨仓操作互相等待] → 首版按 daemon 全局写锁保证简单一致（`ponytail:` 注释记录按仓分组锁的升级路径），取锁有界等待 30s 超时返回 `busy`；owned guard 移入 blocking 闭包，客户端超时/断线不取消已开始操作；读查询仍并发。
- [主线程同步笔记调用改异步后出现旧回执覆盖新编辑/先切走丢草稿] → 决策 5 的挂起意图 + 代际号 + 目标 id；只有当前选中与代际匹配的成功回执可清除脏标记并重放挂起动作；`op_id` 幂等表防 create 重试重复；单测覆盖保存中断、迟到回执、切笔记/关窗与重试。
- [daemon 与本地 Note Viewer 同时打开同一 `note.db`] → 复用 `NoteStore::open_default` 的 WAL、`busy_timeout(5s)` 与损坏备份保护；daemon 单飞懒打开，`recovered_from` 回传远端提示；若本机另一进程在 daemon 长连接期间重命名损坏库，daemon 读失败时重新打开并在设计中保留该已知上限。
- [多客户端并发写笔记为最后写入者生效，可能覆盖他人编辑] → 明确写在 `remote-note` spec 与文档中，不做静默合并；后续若需冲突检测再基于 `updated_at`/版本号扩展协议。
- [远端查看器子进程泄露令牌或日志泄露路径/正文] → 命令行只传 binding name；`RemoteBinding`/`DaemonAddr` 手写脱敏 `Debug`；错误文案与日志不打印 token/pairing URI/笔记正文/完整请求载荷；既有配对测试与日志断言扩到新路径。
- [旧 daemon 跳过未知帧导致新客户端超时] → 旧 daemon 的 `read_frame` 跳过未知 kind 不回复、不断连；客户端仅按协商能力发帧，未协商时保持禁用；超时作为可见失败，测试覆盖旧/新组合与未知 kind 跳过。
- [在 GUI 进程里直接切数据源导致本地模式回归] → `DataTarget::Local` 继续走原函数/原 `NoteStore`，新增回归测试断言本地路径不经过 `DataClient`、不依赖能力标志；远端状态/同步/抓取全部走 backend，禁止对远端 cwd 调本机 Git。
- [daemon 在 create 已提交但回执前重启，或幂等结果被有界 LRU 淘汰] → `op_id` 幂等表仅在内存且最多保留 256 条 / 16 MiB，重启或淘汰后重试按新请求再创建一条；`remote-note` spec 已把不重复保证限定为同一 daemon 进程未重启且幂等结果未淘汰。持久化去重需改 `note.db` schema，本期不做（`ponytail:` 记录升级路径）。

- [远端临时终端在 GUI 崩溃或网络中断时可能遗留 daemon 会话] → 与本地临时会话一致的语义：会话由显式 `Close`、daemon 终止或会话自身退出清理；退出与切换目标发送有界 `Close`，网络不可达时超时兜底退出，不新增自动重连；`remote-scratch-v1` 能力缺失时客户端不发 scratch 请求且入口隐藏，daemon 拒绝未协商的 scratch 创建；测试覆盖 Close、目标切换与旧 daemon 降级。

## Migration Plan

1. 先落协议追加帧、能力标志（含 `remote-scratch-v1`）与 daemon 处理端（含旧端跳过/拒绝测试）；旧 GUI 不受影响。
2. 落 `DataClient` 与 Git/笔记后端，默认只在远端且协商成功时启用；本地路径保持原实现。
3. 独立查看器参数、按目标派生的单实例端口与窗口身份切换；最后打开主窗口远端入口、状态栏查询与远端临时终端入口/目标切换逻辑。
4. 发布顺序：daemon 可先升级；旧 GUI 连接新 daemon 仍按共同能力工作。回滚 GUI 只隐藏远端 Git/笔记与远端临时终端入口，无持久化格式变更；回滚 daemon 后新 GUI 自动降级为当前禁用行为。远端临时终端随同一能力协商落地：daemon 先声明 `remote-scratch-v1`，客户端只在协商成功后启用远端入口；回滚 GUI 仅隐藏远端临时终端（本地行为不变），回滚 daemon 后新 GUI 自动隐藏该入口，无持久化格式迁移。验证跑定向协议/后端/窗口测试、`cargo fmt --all -- --check`、`scripts/check-architecture.sh` 与 `cargo clippy` 本地门禁；新 Windows/Linux 行为由 CI 覆盖。
