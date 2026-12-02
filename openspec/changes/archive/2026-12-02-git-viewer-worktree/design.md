# Design

## Context

Git Viewer 现有结构见 `proposal.md` 的 Impact：`crossh-core` 纯逻辑层封装 `git -C` 调用（`git/command.rs` 的 `run_git_output` / `run_git`），`crossh-git-view` 以 `GitOperation` + `*State`（如 `BranchState`）+ `CompactPage` 组织页面。`git_branch.rs` 是最接近的参照：`list_branches` 用 `for-each-ref` + `\0` 解析，`switch_branch` 先校验再执行。`open_git_window` 已支持按 cwd 切换并复用窗口。本设计沿用该分层，不碰 daemon 协议与持久化格式；`window.rs` 约 1524 行、`render.rs` 约 1378 行，均接近 2000 行红线，新增接线须保持最小。

## Goals / Non-Goals

**Goals:**

- `Worktrees` 页与 Branches/Stashes/Remotes 行为一致：懒加载、后台刷新、操作后刷新。
- 写操作与现有 `GitOperation` 串行模型一致，一次仅一操作；操作失败走 `OperationState::Error`，列表刷新失败走 `WorktreeListState::Error`，两者均保留 entries 与选中。
- 路径与分支输入复用 `TextEditingState` 与远端新增弹窗模式（`window.rs:682-750`）。
- 无新增设置项：branch/stash/remote 均无独立 settings，worktree 无持久化项，不新增。

**Non-Goals:**

- 不做 worktree 内文件改动的跨 worktree 合并或冲突解决。
- 不监听文件系统自动发现外部新建的 worktree，依赖进入页面与操作后刷新。
- 不支持 `git worktree move/repair`，超出本次用户确认的完整管理范围可后续增补。

## Decisions

- **新增 `crossh-core/src/git_worktree.rs`（顶层）而非 `git/worktree.rs`：** `git/` 子目录指 worktree 改动扫描（`git/mod.rs:1`），顶层 `git_branch/git_stash/git_remote` 指 git 子命令；worktree 解析与 branch/stash 自成一体，独立顶层模块与 `git_branch.rs` 对齐。备选塞入 `git/ops.rs` 会继续膨胀，违反小文件约束。新文件零 `gpui` 导入，只用 `crate::git::{GitError, command::{run_git_output, field}}`。
- **解析用 `--porcelain` 空行分块，前缀匹配：** 每块必有 `worktree <path>` + `HEAD <sha>`，分支为 `branch <ref>` 或 `detached`，`bare` 独立成行，`locked [<reason>]` / `prunable <reason>` 按行前缀匹配、reason 原样保留；`worktree` 去前缀后整体即路径（含空格不切分）；缺 `locked/prunable/bare` 视为 false；`detached`/`bare` 不丢弃。备选 `--verbose` 含本地化风险，已否决。
- **主与脏判定前置校验：** 主 = `porcelain` 首块路径（bare 同理）；脏 = 目标路径内 `git status --porcelain` 非空。`remove` 先校验主与非法路径，再预检脏；确认弹窗关闭前重读列表，若 generation 已推进则中止，以关 TOCTOU。对照 `git_branch.rs:37-45` 先 `check-ref-format` 再执行。
- **全部经 `run_git_output`：** 带 `GIT_OPTIONAL_LOCKS=0` + `GIT_TERMINAL_PROMPT=0`，防后台无 TTY 鉴权挂住；输入经路径遍历检查 + `--` 分隔 + `check-ref-format --branch`；`add` 含 URL 时错误透出截断凭据后展示。对照 `git_remote.rs:24-74` 先校验再执行。
- **Viewer 状态新增 `WorktreeState` + `GitOperation::Worktree*`：** 复用 `BranchState` 的独立 `worktree_generation`、`selected` 保持、`apply_list` 逻辑；`GitOperation` 新增 `WorktreeAdd/Remove/Lock/Unlock/Prune`，在 `session.rs:108-132 operation_affects_path` 显式列为 `=> false`，在 `session.rs:512-537 selected_changes_after_operation` 走默认保持分支。
- **`window.rs` 接线清单（防漏改）：** `CompactPage::Worktrees` 定义（45-55）、`refresh_current_page`（412-424）、`show_worktrees` + `refresh_worktrees`（参照 536-603）、`is_worktree_page`（471-481）、`back_to_changes`（1421-1441）、`render.rs:88-119` 穷尽 `match`、`render.rs:102-107` 分发、`render.rs:165-208` tabs 高亮、`render.rs:313-325` loading，共 7 处；`run_operation` 新增 5 arms 并新增 `refresh_worktrees` 开关：`add/remove` 成功后 `refresh_list + refresh_worktrees(true) + refresh_branches(true)` 三连，`lock/unlock/prune` 仅 `refresh_worktrees(true)`，失败不刷新。为避 `run_operation` 超 100 行，执行分发拆独立 `fn run_worktree_operation`，`window.rs` 只留 show/select/move/refresh 最小接线。
- **打开复用 `open_git_window(cwd)` 并补重置：** 选中路径直接为新 cwd；切换时与 `window.rs:1451-1464` 同批重置新增 `pending_worktree_remove/worktree_add_open`，防确认框跨 worktree 泄漏；打开前重检路径存在，不存在则报错并刷新列表。
- **窄布局单渲染器：** 新增 `render_worktree_list(compact: bool)`，宽窄复用同一列表，仅紧凑模式收起次要列；长路径/分支名沿用 `render.rs:272-281 max_w` 截断策略，以 `GIT_COMPACT_WIDTH=840` 为界。

## Risks / Trade-offs

- [旧 Git 缺字段] → 缺失容忍 + tasks 明确最低版本并加旧版输出单测。
- [`remove --force` 丢改动] → 脏默认拒绝 + 二次确认写明风险；主 UI 禁用且 core 二次拒绝纵深防御。
- [`add` 耗时阻塞] → `background_executor` + `Running` 单串行，`Running` 期间全部 worktree 入口禁用（对照 `window.rs:643-750`）。
- [op 与 list 错误 conflation] → 已拆双通道，op 失败不动 Worktrees 选中/entries，list 失败不动旧 entries/选中。
