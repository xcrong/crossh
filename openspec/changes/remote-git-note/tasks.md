# Tasks

## 1. 协议与 daemon 数据服务

- [x] 1.1 在 `crossh-session` 追加 `git-v1` / `note-v1` 能力常量（含「不支持时怎么办」注释）并同时加入 `server_capabilities` / `client_capabilities` 与声明断言；在 `protocol.rs`（或独立 `data_protocol.rs`）追加 `GitRequest` / `GitReply` / `NoteRequest` / `NoteReply` 帧、带 `request_id` / 分片序号 / 结束标记的载荷与 `op_id` 字段；为 `crossh-core` Git 查询/操作结果类型补 `serde`。在 `crossh-core` 抽取公共凭据脱敏并在 `command_error` / `git_result` / `git_remote` 等所有 Git `CommandFailed` 出口应用（替换 `git_worktree` 私有副本）；笔记失败保留稳定码 `empty_content` / `content_too_large` / `not_found`。验证 `cargo test -p crossh-session handshake`、`cargo test -p crossh-session protocol`、Git 类型序列化往返与脱敏 fixture 测试通过，`rg` 确认新帧只追加且既有未知 kind 跳过不回归。
- [x] 1.2 新建独立 RPC 处理模块（如 `crates/crossh-session/src/serve_data.rs` + `data_protocol.rs`，`serve.rs` 只保留帧路由）接入 Git / 笔记请求：仅处理已认证且协商对应能力的连接；握手首帧非 `Hello` 先回固定 `ErrorPayload` 再关闭，已认证畸形 `Git` / `Note` 帧回固定错误并保持连接与清理，不进入仓库/笔记操作。Git 分支调用现有 `crossh-core` 函数并 `spawn_blocking`；写操作用 daemon 级 `tokio::sync::Mutex` 串行化，取锁有界等待 30s 超时返回 `busy`，用 owned guard 移入 blocking 闭包；读查询并发，`push/pull/fetch/fetch-all` 归写类。每连接限制在途请求与队列；结果分片（通用单请求重组上限 64 MiB，笔记 `list/search` 256 MiB）且断线/超时丢弃未完成重组缓冲。笔记分支持有单个共享 `Mutex<Option<NoteStore>>` 单飞懒打开（失败不缓存）、daemon 写锁串行、接受带保留期的 purge 请求并回传 `recovered_from`，以 `op_id` LRU 表保证 create/update 在同一 daemon 进程内的重试幂等（daemon 重启后丢失，不去重）；日志/错误不打印 token、配对串、笔记正文或完整请求载荷。验证新增 `remote_data` 定向测试覆盖：能力缺失/握手前/畸形请求不泄数据、写锁 busy/串行、分片与超限/断线清理、单飞首开/恢复提示/purge、`op_id` 同进程重试不重复、断线后不破坏清理。
- [x] 1.3 更新 `crates/crossh-session/README.md` 记录新增能力、帧、模块归属、认证门控、分片/并发上限与目标隔离；验证 `scripts/check-architecture.sh` 对零 GPUI、文件行数约束通过且 `rg` 无业务代码堆进 `serve.rs`。

## 2. 数据客户端与 Git 数据源

- [x] 2.1 在 `crossh-session` 新增 `data` 模块的 `DataClient`：按 `RemoteBinding` 建 TLS + 令牌握手连接，声明/协商能力，提供带超时的同步阻塞门面与专属 tokio 运行时；持有可复用长连接（连续请求只握手一次）、断线/超时后下一次请求懒重建，处理 `request_id` 多路应答、分片重组与缓冲清理；超时常量读查询 30s / Git 写含 fetch 5min / 笔记 15s。将 `RemoteBinding` / `DaemonAddr` 的 `Debug` 改为手写脱敏（token/fingerprint 不显示原文）；错误文案与日志不打印 token、配对串或带凭据 URL。验证 `cargo test -p crossh-session data` 覆盖成功/乱序多请求、分片与 64/256 MiB 超限、超时/断线清理、下一请求重连成功、连续请求只握手一次、能力缺失、绑定缺失、脱敏 `Debug`/日志不含 token。
- [x] 2.2 在 `crossh-session::data` 定义 `DataTarget { Local | Remote { name, fingerprint } }` 与 `GitBackend`（Local 复用现有 `crossh_core::git_*`，Remote 经 `DataClient`）；为 `crossh-git-view` 增加 `crossh-session` 依赖，在 `session.rs` 请求携带 `DataTarget + 远端路径`，`window.rs` 不再直接 import `crossh_core::git_*` 数据函数，`open_worktree` 的存在性判定改走 backend（远端由 daemon 判定，跳过本机 `exists`）。验证 `cargo test -p crossh-git-view` 定向覆盖：Local 不触网、Remote 查询/全部 `GitOperation` 请求形状与串行、切换目标重置状态、旧代际结果丢弃，以及本机不存在但远端存在的 worktree 可打开。
- [x] 2.3 主窗口接入远端 Git：`WorkspaceConnection::connect_to` 反序列化 `Welcome` 为 `HandshakeOk` 并保留/暴露协商能力，`WorkspaceSlot` 按槽位保存 `capabilities`；命令面板/状态栏/Git 按钮按槽位保存 `capabilities` 门控（本地槽始终按本机行为启用，不依赖能力），逐一点名改 `src/features/workspace/view.rs:714,777-836,1108-1115`、`command_palette.rs:102-115,489-529,524-536` 与 `app/session.rs` 启动路径；`GitStatusCache` 条目改为 `{status,error}`、key 改为 `(DataTarget, 原始 path 字符串)`，仅 `DataTarget::Local` 做本机 `canonicalize`；`refresh_git_status` / `run_git_sync` / `fetch_then_refresh_git_status`（含 `fetch_all_remotes`）经 `GitBackend`，状态查询接口 `Result<Option<GitStatus>, String>`，失败保留旧值并挂错误不清空成非仓库。验证 `cargo test --bin crossh`（现有 Git 缓存/工作区状态测试定向过滤）覆盖：远端不调用本机 Git、远端同路径不串缓存、断线保留旧状态并报错、无能力隐藏/禁用而本地仍工作、命令面板 remote 过滤。
- [x] 2.4 更新 `crossh-session` / `crossh-git-view` README 说明 `DataTarget`、能力来源、GitBackend 边界与远程目标规则；确认 `scripts/check-architecture.sh` 仍通过（零 GPUI、无新越层）。

## 3. 笔记后端与 Note Viewer

- [x] 3.1 在 `crossh-session::data` 增加 `NoteBackend`（Local 包装 `NoteStore`，Remote 经 `DataClient`）并保留稳定错误码透传；为 `crossh-note-view` 增加 `crossh-session` 依赖，把列表、检索、保存、删除、恢复、置顶与 purge 请求改为后台执行，并实现挂起意图状态机（Select/New/Reload/Close/Delete/Restore/Pin + 代际 + 目标 id + `op_id`）：在途保存/删除等推迟切换/新建/关窗，成功才落地；失败/超时保留草稿、脏状态、旧列表并显示可重试错误；读取失败保留旧列表；`recovered_from` 展示备份恢复提示；`op_id` 同进程重试不重复 create（daemon 重启后不去重）。把 `window.rs` 的落库/删除/置顶/关窗分支拆到独立动作模块以保持 <2000 行。验证 `cargo test -p crossh-note-view` 定向覆盖本地直连 `NoteStore`、远端 CRUD/检索与错误码、保存中断不切笔记、迟到回执不覆盖新编辑、关窗/新建挂起重放、断线重试与 `op_id` 同进程去重、purge 触发，并跑 `scripts/check-architecture.sh`。
- [x] 3.2 主窗口与命令面板解除远端笔记入口禁用，按活动槽位协商能力决定入口可用，远端目标传 `--remote-binding <name>`；`crossh-note` 支持读取该参数并从保存绑定读取凭证（无 token 进 argv），远端模式只打开 daemon 侧笔记库且不回退本机库；更新 `locales/zh-CN.yml` / `locales/en.yml` 的远端加载、保存、连接、错误文案。验证现有文案 key 中英集合相等测试通过、无能力隐藏/禁用、有 `note-v1` 打开远端目标、编辑/删除/置顶不串本机或另一远端数据。

## 4. 独立查看器目标身份与单实例

- [x] 4.1 扩展独立查看器 CLI 与 launcher：`crossh-git` / `crossh-note` 接受内部参数 `--remote-binding <name>` 与远端路径（仅 Git），查看器从 `crossh_session::remote` 加载绑定及其 fingerprint；`crossh git` / `crossh note` CLI 保持本地语义并明确拒绝远端参数；主 GUI `spawn_git_process` / `spawn_note_process` 支持远端目标，只传绑定名与远端路径，不把 token 放命令行；远端目标 `git_process_command` 的 `current_dir` 固定为系统临时目录（同 `note_launcher`），跳过 `canonicalize` / `is_dir` / `is_absolute` / 本机相对路径 join，`crossh-git.rs` 对远端目标跳过本机目录转发门并始终尝试转发；远端路径只做空/控制字符校验，存在性由 daemon 判定。验证 `cargo test -p crossh-core git_launcher`、`note_launcher` 与参数测试覆盖本地/远端、argv 不含 token、缺少/未知绑定错误、本机不存在远端路径仍可构造命令且 `current_dir` 非远端路径、控制字符拒绝；CLI 拒绝远端参数有测试。
- [x] 4.2 单实例按目标隔离：`single_instance` 泛化为显式端口文件转发；本地保持 `git.port` / `note.port`，远端由 `name+fingerprint` 派生独立端口文件（稳定哈希）；每个远端目标独立进程/窗口，旧本地实例（只监听 `git.port` / `note.port`）不被远端请求影响；同一目标下不同 cwd 仍复用并切换，不同目标或同名绑定更换 fingerprint 时新建/不复用旧窗口；`sync_remote_workspaces` 检测槽位绑定（含指纹）变化时清理旧目标状态缓存。`open_git_window` / `open_note_window` 按 `DataTarget` 选择/创建窗口并更新标题。验证 `cargo test -p crossh-core single_instance`、`cargo test -p crossh-git-view` 窗口测试、`cargo test -p crossh-note-view` 窗口测试覆盖：本地/远端同路径隔离、两远端同路径隔离、同名重配新指纹独立窗口、旧本地实例不受远端转发影响、远端 cwd 切换仍复用。
- [x] 4.3 更新 `docs/architecture.md` 与 `crossh-session`、`crossh-git-view`、`crossh-note-view`、`crossh-core` README 的目标身份、单实例端口派生、数据源边界与远端连接说明；确认 `scripts/check-architecture.sh` 通过且新增逻辑层零 GPUI。

## 5. 集成验证与发布检查

- [x] 5.1 增加跨模块集成测试（临时仓库 + 临时 `note.db` + 真实 daemon/TLS 或本地回环测试端点）：远端模式下 Git 查询/写操作改变远端仓库与状态栏、Note CRUD/检索/错误码写入 daemon 库；未协商能力时入口禁用且无本地回退；断线/超时产生可见错误并在重连后恢复；`op_id` 同进程重试不重复（daemon 重启后不去重）；凭据脱敏；查看器 argv/日志不含 token 或正文；本机与远端同路径/同名重配不串数据。验证定向测试通过，且不运行 `cargo test --workspace` 全量套件。
- [x] 5.2 运行 `cargo fmt --all -- --check`、`scripts/check-architecture.sh`、`cargo clippy`（macOS 本地门禁）以及改动 crate 的定向测试（`crossh-session`、`crossh-core`、`crossh-git-view`、`crossh-note-view`、`cargo test --bin crossh`）；确认 `.github/workflows/ci.yml` 的 Windows/Linux `cargo check` 覆盖新增跨平台代码，若有平台专属测试则在 handoff 中具名对应 CI job。

## Workflow follow-up

- 初审 C1–C12 的规划修订已关闭；实现阶段按 tasks 验收测试逐条落实，任何新增设计变更回写 `review.md` 并在归档前确认条件全部关闭。
- 实现阶段对齐：`op_id` 幂等缓存为按操作类型隔离的有界 LRU（256 条 / 16 MiB），仅保证 daemon 未重启且结果未淘汰前的重试去重；淘汰或重启后按新请求处理，与 `specs/remote-note/spec.md` 和 `design.md` 一致。
- 实现完成后检查 `review.md` 标记与 `openspec validate remote-git-note --strict`，再按归档流程归档本 change。
