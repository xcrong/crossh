# Proposal

## Why

远端 daemon 模式已经能复用远端终端会话与工作区，但 Git 数据与笔记数据仍全部来自客户端本机：Git Viewer 与 Note Viewer 是读取本机仓库 / `note.db` 的独立进程，远端模式下入口被直接禁用，状态栏 Git 状态也为空。用户在远端工作区里无法看提交历史、管理改动或使用自己的远端笔记，工作流被迫切回终端。

现在 daemon 已具备 TLS 配对、令牌握手与能力协商，`crossh-core` 的 Git 查询/操作以及 `crossh-note` 的存储语义也都已独立成纯逻辑层，适合把 Git 与笔记的数据来源抽象为本地 / 远端两种实现，使远端 GUI 获得与本地一致的 Git Viewer、状态栏 Git 状态与 Note Viewer，同时不改变本地单机行为。

## What Changes

- daemon 新增结构化的 Git 与笔记远程数据服务：Git 在 daemon 所在设备的仓库上执行查询与现有全部写操作，笔记以 daemon 配置根的 `note.db` 为权威数据源提供列表、检索与增删改置顶。
- 新增可协商的远端能力标志；客户端仅在双方协商具备对应能力时启用远端 Git / 笔记入口，旧 daemon 或旧客户端缺少能力时维持现有隐藏/禁用行为，不回退到本机数据。
- Git Viewer 与主窗口状态栏接入远端 Git 数据源：远端模式下所有页面、刷新、操作反馈与本地一致；打开远端 worktree 走远端路径，不以本机路径存在性为判据。
- Note Viewer 接入 daemon 笔记数据源：远端模式下读写 daemon 侧笔记库，保持现有排序、检索、校验与软删语义；保存失败保留草稿并显示错误。
- 本地与远端、不同远端的目标身份必须隔离：窗口、单实例端口与状态缓存按「绑定名 + 证书指纹 + 路径」区分，同一路径在不同设备或同名重配前后互不串数据；独立查看器进程只通过绑定标识连接 daemon 并自行读取保存凭证，不在命令行或日志中携带令牌。
- 明确不在本期：文件同步/mount、把渲染或界面搬到远端、远程系统监控/编辑器打开/链接预览、笔记多端同步或冲突合并、通用 shell 执行代理。

## Capabilities

### New Capabilities

- `remote-git`: 远端 daemon 提供 Git 查询与操作、Git Viewer 与状态栏在远端模式下的行为、能力协商降级、断线与错误语义、本地/远端路径身份隔离。
- `remote-note`: 远端 daemon 持有并服务笔记库，Note Viewer 的远端目标、并发写、草稿失败保留与能力降级行为。

### Modified Capabilities

- `remote-crossh`: 修订「远端模式隔离本地路径与本地附属能力」：Git Viewer 与 Note Viewer 不再无条件禁用，协商到对应能力时允许访问远端 daemon 数据；能力缺失时仍须隐藏/禁用且不得回退本机数据；系统监控、编辑器打开、链接预览与临时终端等仍属本地禁用能力。
- `git-worktree`: 修订「打开对应 worktree 的 Viewer」：路径存在性由仓库所在端（本机或远端 daemon）判定，远端路径不要求客户端本机存在；仓库所在端不存在时仍须报错并刷新列表且不得打开。

## Impact

- 协议与 daemon：`crates/crossh-session` 的 `protocol.rs`、`handshake.rs`、`serve.rs`、`client.rs` 与新增独立 RPC 处理模块，新增 Git / 笔记请求应答帧、能力标志与请求关联；daemon 侧复用 `crossh-core` Git 函数与 `crossh-note::NoteStore`；`crossh-core` 抽取共享凭据脱敏并补齐 Git 结果类型序列化。
- 数据源与视图：`crates/crossh-session` 提供 `DataTarget` 与 Git/笔记数据后端（Local / Remote）；`crates/crossh-git-view`、`crates/crossh-note-view` 接入远端数据源、异步状态机与目标隔离。
- 主应用与入口：`src/features/workspace` 的命令面板、状态栏 Git 状态与远端能力门控、Git 状态缓存键；`single_instance` / `git_launcher` / `note_launcher` 与 `src/bin/crossh-git.rs`、`src/bin/crossh-note.rs` 的远端绑定传递与按目标隔离的单实例端口。
- 兼容性：协议版本保持严格一致，新增帧只追加 kind、未知 kind 跳过；能力不匹配不导致断连，仅关闭远端 Git / 笔记入口。本地模式仍走现有本机 Git 子进程与本地笔记库，不依赖远端能力。
- 文案与文档：`locales/zh-CN.yml`、`locales/en.yml` 增加远端 Git / 笔记错误与连接态文案；`docs/architecture.md`、`scripts/check-architecture.sh` 与 `crates/*/README.md` 同步逻辑归属、数据源边界与目标隔离说明。
