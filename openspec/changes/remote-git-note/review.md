# Review: remote-git-note

- 评审日期：2026-12-27
- 评审对象：`proposal.md` / `specs/remote-git/spec.md` / `specs/remote-note/spec.md` / `specs/remote-crossh/spec.md` / `design.md` / `tasks.md`
- 结论：**通过**（初审 2026-12-27 为**带条件通过**；同日按 `review.md` 修订规划产物后，C1–C12 已全部关闭并复核）
- 说明：按 `AGENTS.md — OpenSpec Change Review Gate` 执行。本次为三路子代理并行只读评审汇总（A：规格与覆盖，B：架构与协议，C：安全、兼容与任务闭环），只读对照真实代码与主规格，未改代码或产物、未运行测试。以下“发现”保留初审记录；修订后逐条关闭证据见文末“规划修订复核”与“条件状态”。实现阶段按 `tasks.md` 补齐测试验收，归档前复核全部条件关闭。

## 核验方式与正向结论

不采信提案自述，关键主张均以源码核对验证：

| 主张 | 证据 | 结论 |
| --- | --- | --- |
| 帧只追加、未知 kind 双向跳过、当前协议版本 3 | `crates/crossh-session/src/protocol.rs:13-108,196-205`、`crates/crossh-session/src/serve.rs:146-179`、`crates/crossh-session/src/client.rs:42-68`、`crates/crossh-session/src/handshake.rs:10` | 成立；追加 `GitRequest/GitReply/NoteRequest/NoteReply` 与 `git-v1/note-v1` 可行 |
| 能力协商取交集、未知标志忽略、版本不符握手拒绝 | `crates/crossh-session/src/handshake.rs:12-33,94-116`、`handshake.rs:152-201` | 成立；新旧四象限降级可用 |
| TLS 指纹固定、令牌常量时间比较、远端 `Shutdown` 拒绝 | `crates/crossh-session/src/remote.rs:37-46,449-500`、`handshake.rs:101-107`、`serve.rs:571-585` | 成立 |
| 当前远端模式禁用点与本地 Git/笔记数据源 | `src/features/workspace/view.rs:536,714,796-831,1108-1110`、`command_palette.rs:102-115,489-529`、`shell/mod.rs:803,864,946,1077`、`git_launcher.rs:38-46`、`note_launcher.rs:29-34` | 现状判断成立 |
| Git 操作枚举与结果类型现状 | `crates/crossh-git-view/src/session.rs:129-175`、`crates/crossh-core/src/git*.rs`、`crates/crossh-core/src/git/types.rs:19-95`（尚无 serde） | 覆盖清单与设计一致；serde 补齐确需做 |
| NoteStore 语义、WAL、`busy_timeout(5s)`、软删/恢复/置顶/密码校验 | `crates/crossh-note/src/lib.rs:36-63,239-304,305-530`、`db_path.rs:8-37` | 服务端复用前提成立 |
| 主 GUI 能力来源缺失 | `crates/crossh-session/src/client.rs:859-873` 丢弃 `HandshakeOk.capabilities`；`client.rs:386-390` 只暴露 reattach；`workspaces.rs:56-64` 无能力字段 | **缺口**，见 F4 |
| 远端查看器启动链路仍有本机假设 | `git_launcher.rs:42-45` 的 `current_dir(cwd)`；`src/bin/crossh-git.rs:33-37` 的 `canonicalize/is_dir` 转发门；`single_instance.rs:223-247`；`git-view/window.rs:866-873` 的 `exists()` | **缺口**，见 F5 |
| `NoteStore` 损坏/并发首开假设 | `crates/crossh-note/src/lib.rs:239-301`、`note-view/window.rs:182-209` | 需要 daemon 单飞懒打开与恢复提示回传，见 F3/F4 |
| 服务端规模与行数门禁 | `serve.rs` 1571 行、`note-view/window.rs` 1875 行、`git-view/window.rs` 1790 行；`scripts/check-architecture.sh:166-169` 硬限 2000 行 | **缺口**，见 F8 |

## 发现

### F1（P1）`git-worktree` 主规格缺少远端行为 delta，远端路径缺失语义冲突

- 证据：`openspec/specs/git-worktree/spec.md:29-42` 要求打开前路径不存在时在 Viewer 错误区报错并刷新列表，且 MUST NOT 打开不存在目录的 Viewer；`specs/remote-git/spec.md:47-51` 却要求只存在于远端的 worktree 打开且不触发本机拒绝；`proposal.md:25-27` 的 Modified Capabilities 未列 `git-worktree`；现状确以本机路径判据 `crates/crossh-git-view/src/window.rs:866-875`（`if !std::path::Path::new(&path).exists()`）。
- 问题：实现者面对两份规格：远端路径存在性应由 daemon 判断，但 delta 未定义远端路径在 daemon 侧也不存在时的可观察行为（报错并刷新列表、不得打开展示）。
- 建议：在 `specs/git-worktree/spec.md` 增加 MODIFIED delta（或在 `specs/remote-git/spec.md` 同步列出），明确远端 worktree 存在性由仓库所在端判定、远端侧不存在时展示错误并刷新列表且不得打开；`proposal.md` Modified Capabilities 补 `git-worktree`；tasks 补两条测试（本机不存在/远端存在成功；两端都不存在拒绝并刷新）。

### F2（P1）笔记错误码契约被「错误统一转为可展示字符串」破坏

- 证据：`design.md:36`、`tasks.md:5`、`tasks.md:17` 要求错误统一为展示字符串；但 `crates/crossh-note-view/src/window.rs:485`（比较 `"empty_content"`）、`:515`（`"not_found"` 回退 create）、`:829-836`（`"not_found"` 视为删除达成）、`:917`（关窗放行 `"not_found"`）依赖原始错误码；码值在 `crates/crossh-note/src/lib.rs:55,58,445,466,483,498`；`specs/remote-note/spec.md:11,23,71,82` 也要求保持这些语义。
- 问题：Note RPC 若把错误码翻成人类可读文本，Note Viewer 的创建回退、空正文清除、关窗与删除成功判定全部失效，直接违反 `remote-note` spec。
- 建议：`NoteReply` 失败分支携带原始 code（或 `{code,message}` 两段，code 原样回传）；`design.md:36`/`tasks.md:1.1/3.1` 明确「笔记错误码是线缆契约」；补远端 `not_found`/`empty_content`/`content_too_large` 断言。

### F3（P1）Note Viewer 异步化缺少挂起意图状态机，失败/切换/关窗语义无法保持

- 证据：`crates/crossh-note-view/src/window.rs:479-512` 的 `persist_if_dirty(&mut self,cx)->bool` 同步返回，调用点 `:579-587`（reload）、`:622-631`（select）、`:751-757`（save）、`:783-796`（autosave/new）、`:908-917`（关窗）用同一同步结果决定是否继续切换/新建/关闭；`design.md:51`、`tasks.md:17` 只写「改到 background_executor + 代际号」；另 `window.rs:505-519` 在 `selected_id=None` 时保存走 `create`，若首次 create 已提交但回执前断线，直接重试可能产生重复笔记（`specs/remote-note/spec.md:73-77` 明确不出现重复记录）。
- 问题：异步保存失败可能先切走再报错，违反 `specs/remote-note/spec.md:55`「保存失败不得切换笔记/清空正文/清除脏标记」；删除二次确认、恢复、置顶同样依赖同步次序；重试幂等语义未定义。
- 建议：设计补充 `pending_action`（Select/New/Reload/Close/Delete/Restore/Pin）+ 请求代际 + 目标 id；在途保存/删除推迟动作，成功才落地、失败保留草稿与脏状态并清挂起；关窗在响应后重放；定义 create 重试的幂等/核对策略（或写进设计接受重复风险并加测试）。

### F4（P1）主 GUI 入口能力门控没有数据来源；NoteStore 服务端生命周期未定

- 证据（能力）：`design.md:59`、`tasks.md:13,18` 要求主窗口按协商能力决定入口；但 `crates/crossh-session/src/client.rs:859-873` 的 `WorkspaceConnection::connect_to` 只判 `kind==Welcome`、未反序列化/保存 `HandshakeOk.capabilities`；`client.rs:183` 的 `Client.capabilities` 私有且只有 `supports_reattach_nudge`（`:386-390`）；`src/features/workspace/shell/workspaces.rs:56-64` 的 `WorkspaceSlot` 没有能力字段；`command_palette.rs:102-115`/`view.rs:714,777-836,1108-1115` 的实际调用点未被任务逐一点名。
- 证据（笔记服务）：`design.md:35,51` 懒打开 `NoteStore` 未提单飞保护；`NoteStore::open` 损坏恢复会做 `std::fs::rename`（`crossh-note/src/lib.rs:239-301`），并发首请求可能同时备份/迁移；`specs/remote-note/spec.md:11` 要求提供「过期软删清理」但未定义触发时机；本地在挂库时调用（`note-view/window.rs:181-210`）；`recovered_from` 备份提示未回传远端；`NoteStore` 实例内 `Mutex<Connection>`（`lib.rs:229-235`）不能替代 daemon 级串行化。
- 建议：任务 1.1/2.1/2.3 明确 `WorkspaceConnection` 反序列化并暴露协商能力、`WorkspaceSlot` 保存 capabilities、主窗口仅按它门控（本地槽始终启用）；任务 1.2 明确 daemon 单个共享 `Mutex<Option<NoteStore>>`（首开单飞、失败不缓存、下次重试）、daemon 级笔记写队列/锁、`purge_deleted` 触发规则与保留期、`recovered_from` 如何呈现（或明示接受限制）；补相应单测与命令面板 remote 过滤测试。

### F5（P1）远端查看器启动/转发仍被本机路径检查与 `current_dir` 卡死；单实例旧实例行为未定义

- 证据：`crates/crossh-core/src/git_launcher.rs:42-45` 无条件 `cmd.arg(cwd).current_dir(cwd)`（测试 `:102-108` 还锁定该行为），远端路径本机不存在时 `spawn` 直接失败；`src/bin/crossh-git.rs:33-37` 先 `canonicalize` 且仅 `is_dir()` 才 `try_forward_git`，远端路径恒假会跳过转发并另起主实例覆盖 `git.port`（`single_instance.rs:28-33` 记录后写者胜出）；`git_launcher.rs:20-28` 用宿主 `is_absolute()`/相对本机 cwd join，Windows→Linux 远端 `/repo` 失败；`single_instance.rs:223-247` 强制本地绝对目录校验；`git-view/window.rs:866-873` 的 `open_worktree` 以本机 `exists()` 拒绝；主入口 `view.rs:1108-1119`、`command_palette.rs:524-536`、`app/session.rs:25-36` 都走 `spawn_git_process(&cwd)`。
- 证据（单实例）：`design.md:55` 只说追加可选 JSON 目标行，未定行序；`single_instance.rs:142-153` 固定写「第1行 path + 第2行 PATH」，`:223-254` 第2行有 `FORWARDED_PATH_TIMEOUT=80ms`（`:38`）且旧服务端会忽略第3行；旧版 `crossh-git` 运行时新客户端转发远端路径可能被旧服务 `is_dir` 拒绝或旧服务忽略目标行而聚焦本机窗口，违反 `remote-git`/`remote-note` 的目标隔离场景。
- 建议：任务 4.1 明确远端目标不把远端路径设为子进程 `current_dir`（用 `temp_dir()` 同 `note_launcher.rs:29-34`），不 `canonicalize/is_dir/is_absolute` 远端路径，不做本机 cwd join；`src/bin/crossh-git.rs` 远端目标仍尝试转发；`open_worktree` 远端跳过本机 `exists()`。任务 4.2 明确线协议顺序 `line1=path, line2=PATH, line3=可选 JSON 目标`、服务端短有界读取目标行、缺省 Local、控制字符（`\n/\r/\0`）拒绝、旧实例 2 行兼容与旧实例运行时的可执行 Rejected/提示；补「本机不存在远端路径仍能启动/转发」「Windows/POSIX 路径语法」「新客户端+旧实例」单测。`crossh git`/`crossh note` CLI 是否支持 `--remote-binding` 也要定死（支持或明确拒绝）。

### F6（P1）凭据脱敏前提不成立：现有脱敏只在 worktree 私有路径

- 证据：`specs/remote-git/spec.md:11,25-29` 要求错误文案不出现凭据原文且「语义与本地执行相同」；`design.md:36` 称沿用 `crossh-core` 凭据脱敏；但 `crates/crossh-core/src/git_worktree.rs:278-303` 的 `sanitize_error/redact_credentials` 是私有且只用于 worktree（`:125,158,188,209,225,232`）；`crates/crossh-core/src/git/command.rs:160-166` 的 `command_error` 原样透传 stderr，`git/ops.rs:118-143` push/pull、`git_remote.rs:25-66` fetch/add/remove 均不脱敏。
- 问题：远端 fetch/push/add-remote 失败可把 `https://user:pass@host` 原文经 `GitReply` 展示/落日志；而「与本地语义相同」目前意味着本地也泄露，spec 两句自相矛盾。
- 建议：把脱敏提取为 `crossh-core` 公共函数（`git/command.rs` 或 `git/redact.rs`），在 `command_error`/`git_result` 等统一出口应用（同步收敛本地与远端），daemon 所有 Git 错误映射复用之；tasks 1.1/1.2 加 fixture 测试断言 fetch/push/worktree 错误与日志不含凭据原文。

### F7（P1）主窗口远端 Git 状态/同步/抓取不能只「解除禁用」；状态错误与 `canonicalize` 键需改

- 证据：`tasks.md:13` 先说远端槽位通过 `DataClient` 刷新状态，后又说解除 `remote_mode` 对「状态刷新、同步/抓取与命令面板」的禁用；但 `src/features/workspace/shell/mod.rs:973` 状态栏同步直接调本机 `run_git_sync_blocking(&cwd,..)`，`:1057-1058` 抓取直接调本机 `fetch_all_remotes(&cwd)`，`:904` 状态调用 `crossh_core::git_status::inspect(&cwd)`（`git_status.rs:36-50` 返回 `Option<GitStatus>`，失败与非仓库同值）；`GitStatusCache::canonical_key`（`git_cache.rs:28-32`）会对远端路径做本机 `dunce::canonicalize`，调用点在 `shell/mod.rs:811,844,870,1086`。tasks 2.3 未点名这些调用点与信号。
- 问题：按字面解除 `if self.remote_mode { return; }`（`shell/mod.rs:946` 等）后会在本机对远端 cwd 跑 Git，违反 `remote-git` spec；远端查询失败会落入 `None` 清空状态栏而非显示错误；远端 key 被本机符号链接改写。
- 建议：任务 2.3 明确 `refresh_git_status`（`inspect`）、`run_git_sync`（`run_git_sync_blocking`）、`fetch_then_refresh_git_status`（`fetch_all_remotes`）在远端目标经 `GitBackend/DataClient`；状态查询改为 `Result<Option<GitStatus>,String>`（`Ok(None)`=非仓库，`Err`=连接/daemon 错误），缓存条目带 `error`、失败保留旧值并显示错误；仅 `TargetId::Local` 做本机 canonicalize，远端用原文字符串与绑定身份；补「远端不调用本机 Git 函数」「断线保留旧状态并报错」测试。

### F8（P1）多处改动逼近/超出 2000 行硬门禁，任务未安排拆分

- 证据：`scripts/check-architecture.sh:166-169` 对超 2000 行 `.rs` 直接失败；当前 `crates/crossh-session/src/serve.rs` 1571 行、`crates/crossh-note-view/src/window.rs` 1875 行、`crates/crossh-git-view/src/window.rs` 1790 行、`crates/crossh-note/src/lib.rs` 1716 行；`tasks.md:6,12,17` 把 RPC/后端/异步状态机改造直接写入这些文件，未列拆分。
- 建议：任务 1.2 前明确新模块（如 `serve_data.rs`/`data_service.rs` 与 `tests/remote_data.rs`，协议载荷放 `data_protocol.rs` 或 `protocol.rs` 另模块）；任务 2.2 前把 `window.rs` 的 refresh/operation 抽到 `refresh.rs`/`actions.rs`；任务 3.1 前把笔记落库/删除/置顶/关窗分支抽到 `actions.rs`；验收必须包含 `scripts/check-architecture.sh` 通过。

### F9（P1）`TargetId` 仅用 binding name 不稳定，同名重配会串缓存/窗口

- 证据：`design.md:50,55`、`tasks.md:13,17,19,23` 只用 name；但 `RemoteBinding.name` 来自 `pairing.host`（`src/features/settings/remote.rs:617,647`），`RemoteConfig::add` 按 name 覆盖（`crates/crossh-session/src/remote.rs:182-190`），`RemoteBinding` 含 fingerprint/token（`:130-136`），且 `sync_remote_workspaces` 已在 `slot.binding != binding` 时重置工作区状态（`workspaces.rs:241-254`）说明同名可换 daemon。
- 建议：目标身份改为 `name + fingerprint`（如 `RemoteTarget{name,fingerprint}`）；单实例目标描述、窗口查找、缓存 key 均带 fingerprint；查看器发现绑定指纹变化时视为新目标；`sync_remote_workspaces` 变更路径清理对应缓存；补「同名绑定换指纹后另开窗口且不显示旧缓存」测试。

### F10（P1）并发/超时/锁/连接生命周期语义未定，存在假失败与重复副作用

- 证据：`design.md:40-42,60,64-70` 规定 30s/5min/15s、全局写锁、`spawn_blocking`、按请求重连、旧 daemon 断连风险；`tasks.md:6,11` 只笼统写带超时/断线失败。`spawn_blocking` 本身不可取消；Git 写锁等待计入 5min 会使客户端报失败而服务端稍后成功；若锁 guard 放在 async 任务内被 drop 会提前放锁；`fetch_all_remotes` 在状态栏抓取（`shell/mod.rs:1037-1058`）未归入超时类别；Git Viewer 2s 周期刷新（`git-view/window.rs:239,1324-1336`）与 Note 800ms 自动保存（`note-view/window.rs:90,764-773`）若按字面「按请求重建连接」会每次重做 TLS+Hello；`design.md:70` 说旧 daemon 会断连，实际旧 daemon 的 `read_frame` 跳过未知 kind 不回复（`serve.rs:146-179`），客户端只会超时。另 `design.md:46` 的 64MiB 单请求上限 vs 笔记列表全正文（每条约 1MiB，`crossh-note/src/lib.rs:29,309-411`）会永久拒绝约 65 条满长度笔记。
- 建议：决策 3 明确：服务端取写锁有界等待，超时返回独立 `busy` 错误；锁 guard 在 blocking 闭包内持有（或声明请求任务永不 abort）；超时/断线不取消已开始的服务端操作，以重连刷新为准；fetch/pull/push/fetch-all 统一 5min 并补自动 fetch 流量说明；`DataClient` 持有可复用长连接、失败后下一请求懒重建（连续请求只握手一次）；`NoteStore` 首单单飞；64MiB 上限对 `list/search` 单独放宽或明确分条/更高上限并写 `ponytail:`；更正旧 daemon 风险描述；把这些验收写入任务 1.2/2.1。

### F11（P1）握手前/畸形帧「返回固定错误」与现有 serve 行为不一致

- 证据：`specs/remote-git/spec.md:91-105`、`specs/remote-note/spec.md:89-95` 要求握手前或畸形帧拒绝并返回固定错误；`design.md:59` 同称；但 `crates/crossh-session/src/serve.rs:601-613` 对非 `Hello` 首帧直接 `return Err(InvalidData("expected hello"))` 不发 `Error` 帧并关闭连接；各 JSON handler 用 `?` 向上退出也可能跳过 `state.disconnect` 清理；`handle_unknown`（`:1033-1041`）只覆盖已握手未知帧。
- 建议：二选一并写入 design/tasks 1.2：在 `handshake()` 首帧非 `Hello` 时先回固定 `ErrorPayload` 再断开（并覆盖畸形 `Hello` 与首帧 Git/Note），或把 spec 场景改为「直接断开且不应答任何仓库/笔记信息」；确保畸形请求回固定错误且连接清理不被跳过，补协议测试与既有 session-host 回归。

### F12（P1）「不携带令牌」未进入 spec/场景，`RemoteBinding`/`DaemonAddr` 的 `Debug` 含 token

- 证据：`proposal.md:15`、`design.md:19,55,69` 承诺查看器进程通过绑定标识连接、不在命令行/日志含 token；`tasks.md:22` 断言参数不含 token；但 `specs/remote-crossh/spec.md:39,49-51` 及新增两份 delta 都没有命令行/日志不含令牌的 Requirement/Scenario；`crates/crossh-session/src/remote.rs:55-62,130-138` 与 `instance.rs:50-57` 的 `Debug` 派生包含 `token`，新 DataClient/错误结构若 `{:?}` 打印会直漏（`serve.rs:785` 已有打印载荷字节先例）。
- 建议：在 `remote-git` 或 `remote-note` 增加「查看器启动参数/错误/日志不包含 token/pairing URI」Requirement 与 Scenario（测试断言 launcher argv 与日志不含 token）；任务 1.2/2.1 为含 token 类型改手写脱敏 `Debug` 并加断言，禁止新日志打印完整请求载荷/笔记正文。

### P2（建议一并收敛，不单列阻断条件）

- **远端禁用能力清单漏项**：`specs/remote-crossh/spec.md:7,26` 只列系统监控/编辑器打开/链接预览，实际代码还禁用临时终端（`src/features/workspace/shell/scratch.rs:17,28`、`view.rs:777`、`command_palette.rs:102-115`、`shell/workspaces.rs:304-315`）；MODIFIED 应补「临时终端」或「其他依赖本机文件/进程的附属能力」，并加 `rg remote_mode` 核对。
- **布局与入口调用点未点名**：`tasks.md:13,18,23` 缺 `view.rs:714,777-836,1108-1115`、`command_palette.rs:102-115,489-529` 四处的具体改法与测试；`tasks.md:13` 的 `cargo test -p crossh-git-view` 跑的是 Git Viewer 而非主 bin 的 `GitStatusCache`（在 `src/features/workspace/git_cache.rs:16`），应改 `cargo test --bin crossh`；`tasks.md:23` 的窗口测试不属于 `single_instance` crate。
- **验证/覆盖补充**：Git 操作覆盖应有编译期 `match` 穷举与每种 `GitOperation` 线缆往返测试（含 `StageHunk/UnstageHunk/ResolveConflict/WorktreeLock|Unlock|Prune`）；`tasks.md:5` 未写 `server_capabilities/client_capabilities` 两端声明加入及断言；`proposal.md:29-35` Impact 未列 `crates/*/README.md` 文档范围（tasks 1.3/4.3 已要求）。
- **状态缓存中的 `inspect` 细节**：见 F7 的 `Result<Option<...>>` 与远端不 canonicalize；补远端 `/repo` 不被本机符号链接解析影响用例。
- **其他**：`design.md:46` 分片/重组缓冲清理与每连接在途/队列上限数值需进入 tasks 验收；`design.md:70` 旧 daemon 行为更正为「跳过未知帧不回复→客户端超时」；`proposal.md:34`/`design.md:10` 说明逻辑事件与 worker 线程占用上限（或 `ponytail:` 记录）；`tasks.md:22` 明确 `crossh git`/`crossh note` CLI 对 `--remote-binding` 的支持或拒绝。

## 必须关闭的条件（进入 apply 前修订规划产物并逐条标记；实现阶段补测试并在归档前关闭）

| 编号 | 条件 | 关闭验证 |
| --- | --- | --- |
| C1 | 补 `git-worktree` MODIFIED delta 与远端侧缺失语义；proposal 列 Modified Capabilities（F1） | 两份规格不再冲突；远端路径缺失场景可验收 |
| C2 | 笔记错误码作为线缆契约保留原始 code；更新 design/tasks/spec（F2） | 单测断言 `not_found`/`empty_content`/`content_too_large` 原样到达并触发既有 UI 分支 |
| C3 | Note Viewer 异步挂起意图状态机 + daemon 侧单飞 `NoteStore`/写串行/`purge` 触发与恢复提示 + create 重试幂等语义（F3/F4） | design/tasks 列完整状态与触发规则；测试覆盖保存中断、迟到回执、切笔记/关窗、重复 create、并发首开 |
| C4 | `WorkspaceConnection` 暴露协商能力、`WorkspaceSlot` 保存 abilities、主窗口按能力门控且本地始终启用；点名所有入口调用点（F4/F7 P2） | 无能力时入口隐藏/禁用且不触发本地/远端 Git 请求；命令面板过滤测试绿 |
| C5 | 远端查看器启动/转发去掉本机 `current_dir`、`canonicalize/is_dir/exists/is_absolute` 假设；单实例线格式顺序/超时/旧实例/控制字符/CLI 语义定死（F5/F9） | 本机不存在远端路径时能启动/转发；本机/远端/两远端同路径隔离；新客户端+旧实例有明确定义与测试 |
| C6 | 抽取 `crossh-core` 公共凭据脱敏并在所有 Git 错误出口应用；spec 措辞一致（F6） | fetch/push/worktree 失败错误与日志不含凭据原文测试绿 |
| C7 | 主窗口远端状态/同步/抓取全部经 GitBackend/DataClient；状态返回 `Result<Option<GitStatus>,error>`、保留旧值/报错；仅 Local 做 canonicalize（F7） | 测试断言远端不调用本机 Git、断线保留旧状态并显示错误、同路径不同目标缓存隔离 |
| C8 | 拆分任务避免 2000 行门禁：serve 数据处理模块、Git/Note window 动作拆分（F8） | `scripts/check-architecture.sh` 通过；新增模块有 README/归属说明 |
| C9 | 目标身份含 `name+fingerprint`，贯穿窗口/缓存/单实例转发；同名换指纹不复用旧目标（F9） | 同名绑定换指纹后另开窗口且不显示旧缓存测试绿 |
| C10 | 并发/超时/锁/连接生命周期语义补齐：有界锁等待 busy、guard 在 blocking 内、不取消服务端已开始操作、fetch 类别、DataClient 长连接复用、64MiB 与笔记列表上限、旧 daemon 风险更正（F10） | design/tasks 写入数值与语义；测试覆盖锁占用 busy、连续请求只握手一次、超时/断线恢复、超大列表错误/放宽 |
| C11 | 握手前/畸形帧拒绝行为与现有 serve 对齐：先回固定错误或明确直接断开；不跳过清理（F11） | 协议测试覆盖首帧 Git/Note、畸形 Hello/请求与清理；既有握手测试回归 |
| C12 | 令牌/日志安全进 spec：命令行/日志不含 token/pairing；含 token 类型 `Debug` 脱敏；笔记正文不进日志（F12） | launcher argv、日志与 `Debug` 断言测试；protocol/spec 新增 Scenario |

## 规划修订复核（2026-12-27，C1–C12 全部关闭）

初审后仅修订规划产物（未改代码）；`openspec validate remote-git-note --strict` 通过（含新增 `specs/git-worktree/spec.md`）。逐条关闭证据：

- **C1 → 已关闭**：新增 `specs/git-worktree/spec.md:5-23` MODIFIED「打开对应 worktree 的 Viewer」，明确路径存在性由仓库所在端判定、远端存在可打开、两端缺失均报错刷新且不得打开；`proposal.md:28` Modified Capabilities 补 `git-worktree`；`tasks.md:12`（2.2）含本机不存在/远端存在打开用例。
- **C2 → 已关闭**：`specs/remote-note/spec.md:11` 明确失败应答保留稳定错误码（`empty_content`/`content_too_large`/`not_found`）；`design.md:36` 区分 Git 展示字符串与笔记错误码透传；`tasks.md:5,18`（1.1/3.1）列错误码透传与断言。
- **C3 → 已关闭**：`specs/remote-note/spec.md:55-74` 增补在途动作等待、失败保留原状态与创建超时重试不重复；`design.md:37,53` 定义 `pending_action`+代际/目标 id、daemon 共享单飞 `NoteStore`、`purge_deleted` 触发、`recovered_from` 回传、`op_id` 幂等 LRU；`tasks.md:6,18`（1.2/3.1）列测试。
- **C4 → 已关闭**：`design.md:63` 明确 `WorkspaceConnection::connect_to` 保留并暴露 `HandshakeOk.capabilities`、`WorkspaceSlot` 按槽位保存、主窗口按它门控且本地始终启用；`tasks.md:13,19`（2.3/3.2）点名能力来源、所有入口调用点（`view.rs:714,777-836,1108-1115`、`command_palette.rs:102-115,489-529,524-536`）与测试。
- **C5 → 已关闭**：`design.md:58-59` 定义远端目标 `current_dir=temp_dir`、跳过 `canonicalize/is_dir/is_absolute/exists`、`crossh-git.rs` 远端仍转发、远端路径仅空/控制字符校验、`crossh git`/`crossh note` CLI 保持本地并拒绝远端参数；`tasks.md:23`（4.1）用具名测试与 CLI 拒绝验收覆盖。
- **C6 → 已关闭**：`design.md:36` 明确在 `crossh-core` 抽取公共凭据脱敏并应用于本地/远端所有 `CommandFailed` 出口，删除 worktree 私有副本；`specs/remote-git/spec.md:11,25-29` 改为本地/远端共用同一脱敏规则；`tasks.md:5`（1.1）含脱敏 fixture 测试。
- **C7 → 已关闭**：`design.md:52,63` 定义 `GitStatusCache` 条目 `{status,error}`、key `(DataTarget, path)`、仅 Local 做本机 canonicalize、状态查询 `Result<Option<GitStatus>,String>`（失败保留旧值挂错误）；`tasks.md:13`（2.3）点名 `refresh_git_status` / `run_git_sync` / `fetch_then_refresh_git_status` / `fetch_all_remotes` 经 `GitBackend` 与对应测试。
- **C8 → 已关闭**：`design.md:42,53` 与 `tasks.md:6,12,18` 明确新增 `serve_data.rs`/`data_protocol.rs`、`crossh-session::data` 与 Git/Note 窗口动作拆分模块，验收含 `scripts/check-architecture.sh` 与 <2000 行约束。
- **C9 → 已关闭**：`design.md:52,58` 统一定义 `DataTarget::{Local, Remote{name,fingerprint}}`，目标身份贯穿后端、窗口与缓存，`sync_remote_workspaces` 槽位绑定（含指纹）变化时清理旧目标缓存；`tasks.md:24`（4.2）改为按目标派生独立单实例端口文件（`name+fingerprint` 哈希）并覆盖同名换指纹独立窗口/旧本地实例不受影响测试。
- **C10 → 已关闭**：`design.md:41-42,48,63-64,68-74` 明确长连接复用、30s 锁等待 `busy`、owned guard 移入 blocking、超时/断线不取消已开始操作、fetch 归 5min、64/256 MiB 分片上限与缓冲清理、旧 daemon 跳过未知帧导致超时的风险表述；`tasks.md:6,11` 写入数值与测试。
- **C11 → 已关闭**：`design.md:43,63` 写明握手首帧非 `Hello` 先回固定 `ErrorPayload` 再断开、已认证畸形帧回固定错误并保持连接与清理、未协商帧固定能力错误；`tasks.md:6`（1.2）列对应协议测试与回归。
- **C12 → 已关闭**：`specs/remote-git/spec.md:105,119-123` 与 `specs/remote-note/spec.md:94,108-112` 新增查看器 argv/日志不含令牌/配对串/正文的 Requirement/Scenario；`design.md:64,73` 要求 `RemoteBinding`/`DaemonAddr` 手写脱敏 `Debug` 并禁止打印完整载荷/正文；`tasks.md:6,11,23` 列断言测试。
- **P2 同步收敛**：`specs/remote-crossh/spec.md:7,26` 补临时终端与其他本机附属能力；`proposal.md:32,36` 补 README 文档范围与共享脱敏；`tasks.md:13,23` 修正主 bin 测试命令与窗口测试归属；`tasks.md:11,24` 明确长连接/`op_id`/目标端口隔离；`design.md:74` 更正旧 daemon 行为；`tasks.md:11` 明确脱敏 `Debug` 与日志断言。

## 第二轮复核补记（2026-12-27）

独立复核发现 2 处残留问题，已修订规划产物并复跑 `openspec validate remote-git-note --strict` 通过，结论维持**通过**：

- **F1（规格与设计不一致）**：`specs/remote-note/spec.md:55` 原要求保存/新建重试无条件不产生重复笔记，而 `design.md:37` 的 `op_id` 幂等表为内存 LRU、重启丢失。已把不重复保证限定为「同一 daemon 进程未重启」，同步更新场景（`specs/remote-note/spec.md:70-75`）、`design.md` 决策 2 与 Risks、`tasks.md` 1.2/3.1/5.1 验收措辞；daemon 重启后重试按新请求处理，该已知上限写入 Risks（持久化去重需改 `note.db` schema，本期不做）。
- **F2（措辞张力）**：`specs/remote-crossh/spec.md:7` 明确能力缺失仅关闭对应入口、连接按共同能力继续，不属于协议版本降级；协议版本不一致仍按主规格在握手阶段拒绝。

## 条件状态

- C1–C12：**全部关闭**（规划层面；实现验收测试已列入 `tasks.md` 1.1–5.2，归档前复核）。

## 备注

- 三路评审均给出「带条件通过」建议，无 P0 阻塞项；核心方向（结构化 RPC + 能力协商 + 本地/远端 backend 隔离 + 笔记 daemon 权威源）成立。
- 评审期间未修改任何项目代码或规划产物；`openspec validate remote-git-note --strict` 当前通过，但系统性地解决上述条件后应再次运行。

## 实现阶段独立复核与关闭（2026-12-27）

实现完成后进行三路独立只读复核（安全/协议、规格覆盖、架构+协议）；复核发现的问题已全部关闭，最终结论维持**通过**。以下为逐项修复与验证证据：

### 安全与协议类

- 凭据脱敏从仅 `user:pass@` 扩展为折叠 scheme URL 的 userinfo（含 token-only）与 query/fragment，并在本地/远端 Git `CommandFailed` 出口复用：`crates/crossh-core/src/git/command.rs:175`（测试 `redacts_credentials_but_keeps_other_text`、`redacts_query_tokens_and_userinfo_without_colon`）。
- `op_id` 幂等缓存按操作类型隔离（Create/Update 键不互串）、限制 256 条 / 16 MiB 并 LRU 淘汰：`crates/crossh-session/src/serve_data.rs:44,94`（测试 `note_op_id_cache_scopes_kind_and_rejects_invalid_ids`、`op_cache_bounds_entry_count_and_total_bytes`）；同步对齐 `specs/remote-note/spec.md:55,70-74`、`design.md:37,76` 与 `tasks.md:35`，明确淘汰或重启后不保证去重。
- 远端 Git/Note 请求的嵌套仓库相对路径在客户端与 daemon 均校验（Diff 的 `FileChange`、ShowCommitFile、Stage/Discard/Hunk/ResolveConflict 等）：`crates/crossh-session/src/data_protocol.rs:260`、`crates/crossh-session/src/data/git.rs:103`（集成测试覆盖伪造 `/etc/passwd` 与 `.git` Discard 返回 `bad_request`）。
- 含凭据/握手结构的 `Debug` 手写脱敏（`DaemonCredentials`/`PinnedCertVerifier`/`HandshakeRequest`/`DataTarget`）：测试 `debug_output_redacts_tokens_and_fingerprints` 扩展覆盖。
- `NoteBackend::create/update` 在封帧前按 `MAX_CONTENT_BYTES` 预检并返回 `content_too_large`，避免超长正文撑爆 `MAX_FRAME` 断开共享连接：`crates/crossh-session/src/data/note.rs:152,167`（真实 daemon 集成测试断言错误码且后续请求复用连接继续成功）。
- `serve.rs` 帧处理统一收口为 `let result: io::Result<()>`，任一写回执/处理错误先 `state.disconnect(&runtime.commands)` 再返回，不跳过解绑与 forwarder 清理：`crates/crossh-session/src/serve.rs:577-639`。

### 规格覆盖复核条件（C1–C4）

- **C1 笔记失败重试状态**：`WriteKind` 携带目标 id/置顶意图，`ListErrorRetry` 覆盖 `Delete/Restore/Pin`；恢复失败保留 `pending_restore_id`（仅 `not_found` 清除并显示真实撤销失败文案），置顶失败显示置顶专属错误并重试相同 `set_pinned` 意图，删除失败重试同一删除；系统标题栏关闭接入 `window.on_window_should_close` 并走 `prepare_close/should_close_window` 保存脏草稿：`crates/crossh-note-view/src/window/actions.rs:23,94,945,1226`、`window.rs:1319`（测试 `note_remote_restore_failure_keeps_undo_and_retry_restores`、`note_remote_pin_failure_shows_pin_error_and_retry_pins`、`note_remote_delete_failure_keeps_state_and_undo_restores`、`note_remote_system_close_guard_saves_dirty_draft`）。
- **C2 `op_id` 契约一致**：已按上节同步 spec/design/tasks；实现与测试明确 LRU 上限与淘汰语义。
- **C3 验收测试补齐**：
  - 1.1 Git 结果类型 serde 往返：`crates/crossh-session/src/data_protocol.rs:351` `git_result_types_roundtrip_json`；真实 daemon 集成补齐 `ShowCommitFile`、非空 stash/remote 往返。
  - 1.2 分片部分缓冲超时后清理并重连：`crates/crossh-session/src/data/client.rs:847` `partial_chunk_buffer_is_discarded_after_timeout_before_reconnect`。
  - 2.2 Worktrees 窗口级测试：`git_window_open_worktree_remote_success_switches_without_reentrant_panic`、`git_window_open_missing_remote_worktree_errors_and_refreshes_list`、`git_window_open_worktree_rpc_error_is_not_reported_as_missing`、`git_window_open_missing_local_worktree_stays_on_error`。
  - 2.3 能力接线：`WorkspaceConnection::connect_to` 保存协商能力（`crates/crossh-session/src/client.rs:1234` `connect_to_retains_negotiated_capabilities`）；`WorkspaceSlot::apply_capabilities/git_backend`（`src/features/workspace/shell/workspaces.rs:102,108`，测试 `remote_git_backend_requires_negotiated_git_capability`）；`PaletteAvailability::for_slot` 直接读取真实槽位（`src/features/workspace/command_palette.rs:91`，测试 `palette_availability_uses_real_slot_capabilities`），无能力远端返回 None 且不构造/调用本机 Git。
  - 4.1 查看器未知/缺少绑定错误：`resolve_binding`（`crates/crossh-session/src/remote.rs:273`）接入两查看器二进制，`crossh-git`/`crossh-note` 各自单元测试未知绑定与已配置身份。
  - 5.1 集成覆盖：真实 daemon 测试安装日志捕获器并断言日志不含 token/笔记正文；两独立 `DataClient` 并发更新与更新/删除竞争；第二个同名不同指纹 daemon 与同一远端路径隔离；本机与远端同仓库路径隔离。见 `crates/crossh-session/tests/remote_data.rs`。
- **C4 行为对齐**：`open_worktree` 区分 `Ok(true)`/`Ok(false)`/`Err`，连接错误显示 `git.worktrees_check_failed` 而非路径不存在且不刷新列表；Git Viewer 读失败通过 `list_state_body_preserving_stale`（`crates/crossh-ui-component/src/list_state.rs:28`）在错误提示下继续渲染最后一次成功行（测试 `error_with_stale_rows_keeps_rows_rendered`）；系统标题栏关闭已按上文接入。

### 架构与协议复核

- **P0 Git Viewer 打开 worktree 重入崩溃**：`open_worktree`（`crates/crossh-git-view/src/window.rs:823`）在实体 `update` 租借结束后经 `AsyncApp::update` 调用 `open_git_window_with_backend`，不再在 `weak.update` 内重入读取同一实体；新增远端成功窗口测试覆盖实际切换路径且不 panic。
- **P1 同路径切走再切回旧代际污染**：`switch_target`（`crates/crossh-git-view/src/session.rs:240`）跨会话单调推进主/子状态代际计数（`carry_generations_from`）；`apply_scan/apply_diff` 先校验代际再触碰 `refresh`/`diff_in_flight`；测试 `switch_away_and_back_to_same_path_rejects_old_inflight_responses` 覆盖扫描、diff、operation 与五类子列表旧回执。
- **P2 worktree 存在性一致**：新增 `crossh_core::git_worktree::is_worktree_directory`（`git_worktree.rs:128`）统一覆盖普通 `.git` 目录、linked `.git` 文件、裸仓库（`HEAD`+`objects`+`refs`），拒绝普通目录；本地 `GitBackend` 与 daemon `serve_data` 共用；core 单测与真实 daemon 集成同时覆盖普通目录、裸仓库与本地/远端一致性。
- **P2 Unix 冒号文件名**：`validate_repo_relative_path`（`crates/crossh-core/src/git/types.rs:60`）仅在 Windows 或 `C:/`、`C:\` 形态拒绝盘符，Unix 上 `a:note.txt` 合法；测试 `colon_filenames_are_valid_on_unix`。
- **P2 列表失败隐藏旧数据**：见上文 `list_state_body_preserving_stale` 与组件渲染测试。

### 实现阶段验证结果（当前树）

- `cargo fmt --all -- --check` → 通过。
- `scripts/check-architecture.sh` → `architecture checks passed`。
- `openspec validate remote-git-note --strict` → `Change 'remote-git-note' is valid`。
- `cargo clippy -p crossh-core -p crossh-session -p crossh-git-view -p crossh-note-view -p crossh-ui-component --all-targets -- -D warnings --force-warn clippy::too_many_lines` 与 `cargo clippy -p crossh --all-targets -- ...`：无错误；仅有既往/测试函数长度 `too_many_lines` force-warning（`serve.rs::handle_conn` 101 行等）。
- 定向测试（全部通过，未跑 `cargo test --workspace` 全量）：`crossh-core --lib` 206、`crossh-session --lib` 153、`crossh-session --test remote_data` 1、`crossh-git-view --lib` 43、`crossh-note-view --lib` 74、`crossh-ui-component --lib` 15、`--bin crossh` 105、`--bin crossh-git` 2、`--bin crossh-note` 2。
- 本地为 Linux x86_64，仅执行上述本地检查；macOS arm64 门禁与 Windows/Linux CI 专项行为按 `AGENTS.md` 交由 `.github/workflows/ci.yml` 的 `macos-quality`、`windows-check`、`linux-check` 作业覆盖（Windows/Linux `cargo test -p crossh-session` 会运行新增 `remote_data` 集成测试）。
- 实现阶段复核条件（SpecCoverage C1–C4、ArchProtocol 必须修复项）已全部关闭；最终 verdict：**通过**。

## 追加范围评审：远端临时终端走远端 daemon（2026-12-27）

- 评审对象：更新后的 `proposal.md` / `specs/remote-crossh/spec.md` / `design.md` / `tasks.md`（新增 `tasks.md` 6.1–6.5）。
- 结论：**通过（规划修订）**；实现待 `tasks.md` 6.1–6.5 完成，实现后按本节条件补充测试证据，归档前复核。
- 说明：按 `AGENTS.md — OpenSpec Change Review Gate` 对追加范围做只读对照真实代码评审；未修改实现代码，未运行 Cargo 测试。

### 现状核验

| 主张 | 证据 | 结论 |
| --- | --- | --- |
| 临时终端本地走 daemon 会话协议，但创建路径固定连本机 | `src/features/workspace/shell/scratch.rs:66-68` 调 `TerminalViewEntity::from_daemon_create`；`crates/crossh-terminal-view/src/view.rs:234-252` 固定 `LinkTarget::Local`；`crates/crossh-terminal-view/src/daemon_link.rs:19-21,112-137` 已支持 `LinkTarget::Address` 与 `Client::connect_to` | 成立；远端只需新增目标路由，无需新帧 |
| 本地临时终端使用客户端本机 cwd/环境，不能原样发给远端 | `scratch.rs:82-89` 用本机 `dirs::home_dir()` + `normalize_local_cwd`；`crates/crossh-session/src/client.rs:457-470` 的 `create_shell` 发送 `caller_env()`；daemon 以 `client.rs:120-130` 的临时目录 cwd 启动，`spawn_session`（`crates/crossh-session/src/serve.rs:1510-1525`）在 `env: None` 时回落 daemon 环境，`spawn.rs:245-247` 仅在 `cwd: Some` 时设置 cwd | 成立；需 daemon 侧解析主目录/环境并忽略客户端字段 |
| 远端 `Create` 目前未做能力门控，仅 `Shutdown` 被拒 | `crates/crossh-session/src/serve.rs:675-698` 的 `MessageKind::Create` 不接收 `remote`/协商能力，`handle_create`（`:814-846`）直接 `spawn_session`；`handshake.rs:10,12-48` 已有能力交集模式与 `capability_required` 先例（`serve_data.rs:395,449`） | 成立；需把连接 `remote` 标志与能力传入 `handle_create` |
| 主窗口当前按整块 `remote_mode` 禁用并清理临时终端 | `src/features/workspace/shell/scratch.rs:16-30`；`src/features/workspace/view.rs:790-807`；`src/features/workspace/command_palette.rs:91-99`（单测 `:1105-1160`）；`src/features/workspace/shell/workspaces.rs:398-403` 切到远端即 `close_scratch_for_shutdown` | 成立；需改为按槽位能力门控并按目标身份切换清理 |
| 现有能力来源可直接复用 | `crates/crossh-session/src/handshake.rs:12-48`；`crates/crossh-session/src/client.rs:872-873,977`（已保留 `HandshakeOk.capabilities`）；`src/features/workspace/shell/workspaces.rs:96-112`（`WorkspaceSlot::supports` / `apply_capabilities`） | 成立；追加 `remote-scratch-v1` 即可复用门控 |
| 退出宽限与临时会话不进工作区布局 | `src/features/workspace/shell/scratch.rs:48-60` 与 `quit.rs:83-` 的 1.5s Close 宽限；`serve.rs:814-846` 的 `Create` 不绑定工作区快照；本地临时会话 `ROLE=none` 语义 | 成立；复用既有生命周期即可 |

### 追加评审条件（规划层面已关闭）

| 编号 | 条件 | 关闭方式 |
| --- | --- | --- |
| S1 | 远端 scratch 的初始 cwd/环境必须由 daemon 解析，客户端不得发送本机主目录/cwd/env；daemon 不得回落到临时目录 | `specs/remote-crossh/spec.md` ADDED Requirement 明确 daemon 主目录/daemon 环境与禁止回退本机；`design.md` 决策 8 定义 `scratch` 标志、daemon 侧解析与失败报错；`tasks.md` 6.1/6.2/6.5 列入测试 |
| S2 | 旧 daemon/旧客户端兼容与能力门控：未协商时不发送 scratch、UI 隐藏/禁用、daemon 拒绝未协商 scratch 且连接存活、非 scratch 的本地/远端 Create 不回归 | `design.md` 决策 8 明确 `remote-scratch-v1` + `CreateRequest` `#[serde(default)] scratch` 与 `capability_required`；spec 场景「未协商能力时禁用并拒绝创建」「旧 daemon 缺少远端能力」；`tasks.md` 6.1/6.3 |
| S3 | 目标隔离：单例 scratch 不能跨本地/不同远端/同名换指纹复用；切换目标关闭旧会话并在新目标懒创建 | `specs/remote-crossh/spec.md` 场景「切换目标不复用旧会话」；`design.md` 决策 8 按目标身份比较并清理；`tasks.md` 6.3/6.5 |
| S4 | 生命周期与失败：隐藏复用、退出/切换显式 Close、有界等待、Dead/Closed 后可重建、不阻塞退出、会话不进入工作区布局 | spec ADDED Requirement 与场景「隐藏复用与显式关闭」「断线或创建失败显示错误」；`design.md` 决策 8；`tasks.md` 6.2/6.3/6.5 |
| S5 | 门控调用点完整且现有测试同步更新：`scratch.rs` toggle/show/ensure、`view.rs:790-807`、`command_palette.rs:91-99` 与 `palette_availability_uses_real_slot_capabilities` 断言、`workspaces.rs:398-403` 切换逻辑 | `tasks.md` 6.3 逐项点名并列出测试；`proposal.md`/`design.md` Impact 与决策 8 一致 |
| S6 | 文档与验证：README/architecture 记录新能力与语义，定向测试与 fmt/architecture/clippy 门禁 | `tasks.md` 6.4/6.5 |

### 核验结果

- `openspec validate remote-git-note --strict` → `Change 'remote-git-note' is valid`。
- 追加范围改动仅规划产物，未修改任何 Rust 源码；`tasks.md` 由 14/14 变为 14/19（实现尚未开始），归档前须完成 6.1–6.5 并按本节条件复核。

### 实现与验证证据（2027-01-02）

- 代码落点：`crates/crossh-session/src/{handshake.rs,protocol.rs,client.rs,serve.rs}` 追加 `remote-scratch-v1`、`CreateRequest.scratch` 与 daemon 能力门控/主目录与环境归一化；`crates/crossh-terminal-view/src/{daemon_link.rs,view.rs}` 增加 `LinkMode::CreateScratch`、`Client::create_scratch`、`TerminalView::from_daemon_create_remote` 与 Dead/Exited 清理；`src/features/workspace/{shell/scratch.rs,shell/mod.rs,shell/workspaces.rs,command_palette.rs,view.rs}` 改为按槽位能力门控、记录 `scratch_target` 并在目标切换/重配时关闭旧会话；README 与 `docs/architecture.md` 已同步。
- 条件关闭证据：
  - S1：`serve.rs::prepare_remote_scratch` 拒绝非空 `command`、强制 `cwd=daemon home` 与 `env=None`（`home_unavailable` 错误路径由单元测试覆盖）；真实 daemon 集成测试断言 `cwd` 与 shell 输出为 daemon 主目录/环境而非客户端提供的路径/环境。
  - S2：能力缺失/回环连接/未协商远端连接发送 scratch 均回 `capability_required` 且连接存活（`remote_data.rs` 集成断言 + `serve.rs`/`client.rs` 能力声明断言）；旧 `Create` 请求缺省 `scratch=false`（`protocol.rs` 单测）；本地创建与 `run --` 回归由 `daemon_lifecycle`、`cli_sessions` 覆盖；`terminal-view` 测试覆盖未协商时不发送请求。
  - S3：`scratch_create_target` / `scratch_needs_recreate` 单测覆盖远端无能力/无地址不回退本机、本地/远端/同名换指纹切换需重建且同目标复用；`workspaces.rs` 在 `switch_workspace` 与 `sync_remote_workspaces` 按 `previous_target != active_slot_target()` 关闭旧会话；`terminal-view` 测试覆盖显式 `Close` 帧。
  - S4：`TerminalView` 在 `UiMsg::Dead`/`Exited` 释放 `daemon_link`，错误态保留至下次打开重建；有界 1.5s `Close` 宽限单测保持通过；`remote_data.rs` 验证 scratch 不进入工作区快照与列表角色为空。
  - S5：`PaletteAvailability::for_slot`、`WorkspaceSlot::supports` 与状态栏按钮均改为 `supports(REMOTE_SCRATCH_V1)`（本地恒 true）；命令面板/槽位测试同步断言无能力远端禁用、协商后启用。
  - S6：README 与 architecture 已更新；下方门禁全部通过。
- 验证命令与结果：
  - `cargo fmt --all -- --check` → 通过；`scripts/check-architecture.sh` → `architecture checks passed`。
  - `openspec validate remote-git-note --strict` → `Change 'remote-git-note' is valid`。
  - `cargo test -p crossh-session --lib` → 157 passed。
  - `cargo test -p crossh-session --test remote_data remote_scratch_terminal` → 1 passed；`remote_git_note_roundtrip` → 1 passed。
  - `cargo test -p crossh-session --test cli_sessions` → 2 passed；`daemon_lifecycle` → 1 passed。
  - `cargo test -p crossh-terminal-view` → 18 passed（含 remote scratch TLS/能力门控/本地请求形状/退出事件测试）。
  - `cargo test --bin crossh` → 107 passed。
  - `cargo clippy -p crossh-session -p crossh-terminal-view --all-targets -- -D warnings --force-warn clippy::too_many_lines` → 无错误；仅既有/测试函数长度 force-warning。
  - `cargo clippy -p crossh --all-targets -- -D warnings --force-warn clippy::too_many_lines` → 无错误；仅既有函数长度 force-warning。
  - 平台说明：本地实际运行环境为 Linux x86_64，未运行 macOS/Windows 专属验证；新增 shell 语法集成测试带 `#[cfg(unix)]`，Windows 行为由跨平台协议单测与 CI 覆盖。
- 结论：S1–S6 的实现与测试证据已齐备；本节仅补充实现证据，最终归档 verdict 仍按 Review Gate 在归档前复核确认。
