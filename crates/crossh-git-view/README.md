# crossh-git-view

职责：GPUI Git Viewer 功能：会话状态、窗口、输入、键位，以及 Changes / History / Branches / Stashes / 冲突解决的渲染。

边界：

- 只被 `src/bin/crossh-git.rs` 消费；主 `crossh` 二进制通过 sibling 进程使用 Git，不编译本 crate 的视图。
- 本地 Git 协议解析与仓库操作归 `crossh-core`；远端请求、超时与分片归 `crossh-session::data`。本 crate 的 `session.rs` 只保存视图状态，所有请求携带 `DataTarget + 远端路径` 与 `GitBackend`，`window.rs` 不直接调用 `crossh_core::git_*` 数据函数。
- `open_worktree` 的存在性判定走 `GitBackend::worktree_exists`（远端由 daemon 判定，跳过客户端本机 `exists`）；同目标（绑定名 + 指纹）下不同路径复用并切换窗口/标题，不同目标绝不合并。切换目标会重置会话状态并丢弃旧代际回执。
- 远端目标只经 `GitBackend` 访问 daemon，不调用本机仓库查询；状态栏/窗口缓存以 `DataTarget` 身份隔离，本地目标保持原行为。

公开入口：`init`、`open_git_window`、`open_git_window_with_backend`。

快速验证：`cargo test -p crossh-git-view`
