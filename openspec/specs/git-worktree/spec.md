# git-worktree Specification

## Purpose

让用户在 Git Viewer 内查看与管理多工作树，无需回终端执行 `git worktree` 命令，保持分支、储藏、远端一致的交互体验。

## Requirements

### Requirement: Worktree 列表展示

系统 SHALL 在独立 `Worktrees` 页展示当前仓库的全部工作树，每项包含完整路径、关联分支或提交、是否为主工作树、锁定与可清理标记。路径去前缀后整体即路径，MUST NOT 按空格切分。

#### Scenario: 打开 Worktrees 页看到全部工作树

- **WHEN** 用户进入 `Worktrees` 页
- **THEN** 系统展示主工作树与全部 linked worktree，每项包含完整路径与关联分支或提交
- **AND** 主工作树在列表该项展示主标记，`detached HEAD` 展示提交短哈希，`bare` 展示 bare 标记

#### Scenario: 锁定状态可见

- **WHEN** 某个 worktree 被 `git worktree lock` 锁定
- **THEN** 列表中该项展示锁定标记

#### Scenario: 可清理状态可见

- **WHEN** 某个 worktree 路径已不存在而管理信息残留
- **THEN** 列表中该项展示可清理标记

### Requirement: 打开对应 worktree 的 Viewer

系统 SHALL 支持从 Worktrees 列表打开选中 worktree，以该路径为工作目录的 Git Viewer 展示其改动列表。

#### Scenario: 打开选中的 worktree

- **WHEN** 用户对选中 worktree 执行打开
- **THEN** 系统打开以该 worktree 路径为工作目录的 Git Viewer 并加载其改动列表

#### Scenario: 打开前路径已不存在

- **WHEN** 用户打开的 worktree 路径在外部已被删除或清理
- **THEN** 系统在 Viewer 错误区展示路径不存在错误并刷新 Worktrees 列表
- **AND** MUST NOT 打开不存在目录的 Viewer

### Requirement: 新建 worktree

系统 SHALL 支持在当前仓库新建 linked worktree，用户提供目标路径与新建或现有分支。

#### Scenario: 新建 worktree 成功

- **WHEN** 用户提供合法路径与分支并确认新建
- **THEN** 系统执行创建并刷新 Worktrees 列表，新项出现在列表中并自动选中新项

#### Scenario: 新建 worktree 失败

- **WHEN** 目标路径已存在或分支名非法导致 Git 失败
- **THEN** 系统在 Viewer 错误区展示 Git 原文（涉凭据部分截断后展示）并保持原列表与选中不变

### Requirement: 删除 worktree

系统 SHALL 支持删除选中的 linked worktree。主工作树为 `git worktree list --porcelain` 首块所指路径，UI 须禁用其删除入口且 core 层二次拒绝。脏 worktree 指目标路径内 `git status --porcelain` 非空，默认拒绝删除，需二次确认才可强制删除。

#### Scenario: 删除干净的 linked worktree

- **WHEN** 用户删除 `git status --porcelain` 为空的 linked worktree
- **THEN** 系统执行删除并刷新列表，被删项消失，选中落到主工作树或相邻项

#### Scenario: 主工作树不可删除

- **WHEN** 用户选中主工作树
- **THEN** 删除入口禁用并提示不可删除
- **AND** 即便绕过 UI 调用删除，core 层 MUST 拒绝并在错误区展示原因

#### Scenario: 脏 worktree 需强制确认

- **WHEN** 目标 worktree 内 `git status --porcelain` 非空
- **THEN** 系统要求二次确认，未确认 MUST NOT 删除；确认后执行强制删除并刷新列表

### Requirement: 锁定与清理

系统 SHALL 支持对 linked worktree 加锁与解锁，并支持 `prune` 清理已删除路径的残留管理信息。`prune` MUST 跳过已锁定项。

#### Scenario: 加锁与解锁

- **WHEN** 用户对 linked worktree 执行加锁或解锁
- **THEN** 系统更新该项锁定标记并刷新展示

#### Scenario: 清理残留信息

- **WHEN** 用户执行清理
- **THEN** 系统移除已不存在且未锁定路径的管理信息并刷新列表

### Requirement: 操作反馈与多列表一致

系统 SHALL 区分操作失败与列表刷新失败：操作失败在 Viewer 错误区展示且 Worktrees 列表与选中不动；列表刷新失败在 Worktrees 页展示列表错误态且旧 entries 与选中不动。`add` 或 `remove` 成功后 Worktrees 与 Branches 列表 MUST 最终一致。

#### Scenario: 操作失败不丢列表

- **WHEN** `add`、`remove`、`lock`、`unlock` 或 `prune` 执行失败
- **THEN** 系统在 Viewer 错误区展示 Git 原文且 Worktrees 列表与选中保持不变

#### Scenario: 增删后分支列表一致

- **WHEN** `add` 或 `remove` 成功完成
- **THEN** Worktrees 列表刷新且 Branches 列表在随后刷新后包含或移除对应分支
