# git-worktree Delta

## MODIFIED Requirements

### Requirement: 打开对应 worktree 的 Viewer

系统 SHALL 支持从 Worktrees 列表打开选中 worktree，以该路径为工作目录的 Git Viewer 展示其改动列表。路径存在性 MUST 由仓库所在端判定：本机目标检查本机目录，远端目标检查对应 daemon 的远端路径，不以客户端本机路径存在性为准。目标路径在仓库所在端不存在时 MUST 在 Viewer 错误区展示路径不存在错误并刷新 Worktrees 列表，且 MUST NOT 打开不存在目录的 Viewer。

#### Scenario: 打开选中的 worktree

- **WHEN** 用户对选中 worktree 执行打开，且该路径在仓库所在端存在
- **THEN** 系统打开以该 worktree 路径为工作目录的 Git Viewer 并加载其改动列表

#### Scenario: 打开仅存在于远端的 worktree

- **WHEN** 远端目标下选中的 worktree 路径只存在于远端设备，客户端本机不存在该路径
- **THEN** 系统打开以该远端路径为工作目录的远端 Git Viewer 并加载其改动列表
- **AND** 不触发客户端本机目录存在性拒绝

#### Scenario: 打开前路径已不存在

- **WHEN** 用户打开的 worktree 路径在仓库所在端已被删除或清理
- **THEN** 系统在 Viewer 错误区展示路径不存在错误并刷新 Worktrees 列表
- **AND** MUST NOT 打开不存在目录的 Viewer
