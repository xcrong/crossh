# Proposal

## Why

Git Viewer 目前只能管理单工作区的改动、分支、储藏和远端，看不到 `git worktree list` 的多工作树。用户在主仓外建 linked worktree 后，只能回终端操作，与 Viewer「集中管理 Git 工作」目标不一致。

## What Changes

- Git Viewer 新增独立 `Worktrees` 页，与 Changes / Branches / Stashes / Remotes 并列，支持主 worktree 与 linked worktree 的列表展示。
- 列表展示路径、分支/提交、是否 locked / prunable、是否为主 worktree；支持打开对应 worktree 的 Viewer（复用 `open_git_window` 切换逻辑）。
- 支持完整管理操作：`add`（新建 worktree）、`remove`（删除，可强制）、`lock/unlock`、`prune`，操作失败在 Viewer 内报错并保持列表一致。
- 后台刷新与现有 Branches/Stashes 页一致：进入页面懒加载，操作后刷新 Worktrees 列表，必要时联动刷新 Branches。

## Capabilities

### New Capabilities

- `git-worktree`: Git 多工作树的查看与管理行为，覆盖列表展示、打开切换、新建、删除、锁定/解锁与清理的可观察行为与错误语义。

### Modified Capabilities

- 无。现有 `session-host` / `workspace-state` / `note-search` 的 REQUIREMENTS 不变。

## Impact

- Git Viewer 现有 Git 逻辑与界面范围内新增 Worktrees 能力；i18n 增加对应文案。模块切分与接线清单见 `design.md`。
- 无持久化格式变更，无 daemon 协议变更；只调本地 `git` 命令。
