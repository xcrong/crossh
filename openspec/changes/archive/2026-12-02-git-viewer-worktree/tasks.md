# Tasks

## 1. 核心逻辑层

- [x] 1.1 新增 `crates/crossh-core/src/git_worktree.rs`，实现 `list_worktrees` 空行分块 + 前缀匹配（`worktree/HEAD/branch|detached/bare/locked/prunable`，路径整体保留），覆盖主/detached/bare/含空格路径/锁定带 reason/可清理单测并声明最低 Git 版本，验证 `cargo test -p crossh-core git_worktree` 通过
- [x] 1.2 实现 `add_worktree` / `remove_worktree` / `lock_worktree` / `unlock_worktree` / `prune_worktrees`，全部经 `run_git_output`（`GIT_TERMINAL_PROMPT=0`），含路径遍历检查 + `--` 分隔 + `check-ref-format --branch` 校验，主删除双层拒绝、脏经目标内 `status --porcelain` 预检、错误截断凭据后透出，验证对应单测通过

## 2. Viewer 状态与操作链路

- [x] 2.1 新增 `crates/crossh-git-view/src/worktree.rs` 的 `WorktreeState`（独立 `worktree_generation` 防旧结果、选中保持：保留旧选中→新项→主项），在 `session.rs:108-132` 显式 `=> false`、在 `session.rs:512-537` 走默认保持分支接入 `GitSession`，验证 `cargo test -p crossh-git-view worktree` 通过（含 stale 不覆盖用例，对照 `branch.rs:144-153`）
- [x] 2.2 扩展 `GitOperation::WorktreeAdd/Remove/Lock/Unlock/Prune`，拆独立 `fn run_worktree_operation` 接入 `window.rs:run_operation`，新增 `refresh_worktrees` 开关（`add/remove` 三连刷、`lock/unlock/prune` 仅刷 worktrees、失败不刷），区分 `OperationState::Error` 与 `WorktreeListState::Error` 双通道，验证操作串行单测与一次 `remove --force` 被拒集成断言通过

## 3. 界面与文案

- [x] 3.1 按清单接入 `CompactPage::Worktrees` 七处（定义/show/refresh/is/back/render 分发/tabs 高亮/loading），新增 `worktree_render.rs:render_worktree_list(compact: bool)` 复用单渲染器并沿用 `max_w` 截断，以 840 为界验证标准宽与窄窗（最小 720x480）均无裁剪遮挡
- [x] 3.2 接入打开切换（打开前重检路径）、add 输入弹窗（复用 `remote_add_open` 模式）、remove 强制二次确认（含脏提示）、lock/unlock 与 prune 入口，落实禁用矩阵（主不可删、`Running` 全禁、脏需二次确认）并在 `open_git_window` 切换时重置新增 pending，验证各状态可手动逐项触发
- [x] 3.3 补充 `locales/zh-CN.yml` 与 `locales/en.yml` 前缀为 `git.worktrees_*` 的文案，`OperationState::Error` 的 Git 原文不走 i18n，验证中英 key 集合相等（`rg` 对比）且无硬编码中文

## 4. 集成验证

- [x] 4.1 在临时仓库构造主 + linked + locked + 脏 worktree，覆盖列表/打开/add/remove/lock/unlock/prune 全链路，验证 `cargo fmt --all -- --check`、`cargo test -p crossh-core git_worktree`、`cargo test -p crossh-git-view worktree`、`scripts/check-architecture.sh` 均通过
- [x] 4.2 落实 `review.md` 的 M1-M11 必改项并在文件中标记关闭，验证 `openspec validate git-viewer-worktree --strict` 通过后才可进入 apply
