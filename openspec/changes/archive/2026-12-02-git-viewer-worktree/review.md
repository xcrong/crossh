# Review

## Verdict

带条件通过

## Date

2026-11-30

## Scope

评审对象为 `openspec/changes/git-viewer-worktree/` 的 `proposal.md`、`specs/git-worktree/spec.md`、`design.md`、`tasks.md`，对照实现为 `crates/crossh-core/src/git/*`、`crates/crossh-core/src/git_branch.rs`、`crates/crossh-git-view/src/session.rs`、`crates/crossh-git-view/src/window.rs`、`crates/crossh-git-view/src/branch.rs`、`locales/*.yml`。本次为三路并行评审（规格一致性 / 架构分层 / 正确性风险可测性）的综合结论。

## Findings

### Must-fix

1. [已关闭] spec 析取式不可验证 — `openspec/changes/git-viewer-worktree/specs/git-worktree/spec.md:56-59`
   已统一为双层：删除入口禁用并提示 + core 层二次拒绝。

2. [已关闭] 联动刷新承诺缺 spec — `openspec/changes/git-viewer-worktree/proposal.md:12`、`openspec/changes/git-viewer-worktree/design.md:25`、`openspec/changes/git-viewer-worktree/tasks.md:11`
   已在 `specs/git-worktree/spec.md` 新增 `操作反馈与多列表一致` Requirement，断言 `add/remove` 后 Branches 最终一致。

3. [已关闭] `GitOperation` 穷尽分支未定义 — `crates/crossh-git-view/src/session.rs:108-132`、`crates/crossh-git-view/src/session.rs:512-537`
   已在 `design.md` 明确新增操作在 `operation_affects_path` 为 `=> false`、在 `selected_changes_after_operation` 走默认保持分支。

4. [已关闭] `run_operation` 与刷新开关未闭环 — `crates/crossh-git-view/src/window.rs:1266-1359`、`crates/crossh-git-view/src/window.rs:1281-1298`
   已在 `design.md` 新增 `refresh_worktrees` 开关定义：`add/remove` 三连刷、`lock/unlock/prune` 仅刷 worktrees、失败不刷；执行分发拆 `run_worktree_operation`。

5. [已关闭] `CompactPage::Worktrees` 穷尽点清单缺失 — `crates/crossh-git-view/src/window.rs:45-55`、`crates/crossh-git-view/src/window.rs:412-424`、`crates/crossh-git-view/src/window.rs:435-457`、`crates/crossh-git-view/src/window.rs:471-481`、`crates/crossh-git-view/src/window.rs:1421-1441`、`crates/crossh-git-view/src/render.rs:88-119`
   已在 `design.md` 列出 7 处清单。

6. [已关闭] `open_git_window` pending 重置遗漏 — `crates/crossh-git-view/src/window.rs:1451-1464`
   已在 `design.md` 补重置新增 `pending_worktree_remove/worktree_add_open`，并在打开前重检路径。

7. [已关闭] 窄布局无确定性定义 — `crates/crossh-git-view/src/window.rs:40`、`openspec/changes/git-viewer-worktree/design.md:11`
   已在 `design.md` 定义 `render_worktree_list(compact: bool)` 单渲染器 + `max_w` 截断，以 840 为界。

8. [已关闭] porcelain 解析不完整 — `openspec/changes/git-viewer-worktree/design.md:23-24`、`openspec/changes/git-viewer-worktree/specs/git-worktree/spec.md:11-16`
   已在 `design.md` 定义空行分块、前缀匹配、reason 原样保留、路径整体保留；`spec.md` 明确含空格路径、detached/bare 展示。

9. [已关闭] 主判定与脏判定来源缺失 — `openspec/changes/git-viewer-worktree/specs/git-worktree/spec.md:49`、`openspec/changes/git-viewer-worktree/specs/git-worktree/spec.md:61-64`、`openspec/changes/git-viewer-worktree/design.md:31`
   已在 `spec.md` 定义主为首块路径、脏为目标内 `status --porcelain` 非空并删除未推送提交；在 `design.md` 补确认前重读、generation 推进则中止。

10. [已关闭] 错误通道混淆与鉴权缺失 — `crates/crossh-git-view/src/session.rs:539-571`、`crates/crossh-core/src/git/command.rs:17-56`、`openspec/changes/git-viewer-worktree/design.md:13`
    已在 `design.md` 拆双通道、全部经 `run_git_output`（`GIT_TERMINAL_PROMPT=0`）+ 输入校验 + 凭据截断；在 `spec.md` 明确错误区展示与列表不动语义。

11. [已关闭] tasks 不可验证与纪律冲突 — `openspec/changes/git-viewer-worktree/tasks.md:11`、`openspec/changes/git-viewer-worktree/tasks.md:15-17`、`openspec/changes/git-viewer-worktree/tasks.md:21`
    已在 `tasks.md` 补操作串行单测与 force 被拒断言、禁用矩阵、key 前缀 `git.worktrees_*` + 中英等集校验、`cargo fmt --all -- --check` 与两个定向测试 + `check-architecture.sh`。

### Suggestion

- S1 [已关闭] proposal 越界 — 已将 `proposal.md` Impact 压成能力级一句，细节只留 `design.md`。
- S2 [已关闭] spec 措辞净化 — 已删除 `复用现有`，`明确/展示` 已锚到列表项与错误区。
- S3 [已关闭] 脏定义中的 `未推送提交` — 已删除。
- S4 [已关闭] locked/prunable 应拆 Scenario — 已拆为两个 Scenario。
- S5 [已关闭] add 成功选中迁移 — 已补新建自动选中、删除落点、prune 跳过锁定、open 前重检。
- S6 [已关闭] tasks 4.2 自指 — 已改为落实必改项并标记关闭，由评审人确认。

## Must-fix 关闭条件

- [已关闭] M1/M2/M9/M10 落到 `specs/git-worktree/spec.md`。
- [已关闭] M3-M7 落到 `design.md`。
- [已关闭] M4/M11 落到 `tasks.md`；S1 的 proposal 瘦身已同批完成。
- [已关闭] 关闭验证：`openspec validate git-viewer-worktree --strict` 通过；新增 key 前缀 `git.worktrees_*` 且中英等集；定向 `cargo test -p crossh-core git_worktree` 与 `cargo test -p crossh-git-view worktree` 在 tasks 中具名；`cargo fmt --all -- --check` 与 `scripts/check-architecture.sh` 在 tasks 4.1 具名。
- 本文件已标记各条关闭，可进入 apply；归档前无需另行标记。

## 附录：三路倾向

- 规格一致性：带条件通过（M1/M2 阻塞）。
- 架构分层：条件性认可（M3-M7 阻塞，方向正确）。
- 正确性风险可测性：要求返工（M8-M11 阻塞，需先补齐再 apply）。
