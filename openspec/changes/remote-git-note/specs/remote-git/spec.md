# Spec Delta

## Purpose

定义远端 daemon 向已配对 GUI 提供 Git 数据与操作的契约：数据与操作由持有仓库的远端执行，客户端 Viewer 与状态栏按绑定身份消费，能力缺失时安全降级且不改变本地单机行为。

## ADDED Requirements

### Requirement: 远端 Git 数据与操作由 daemon 代理

当双方协商具备 `git-v1` 且当前工作区为远端绑定时，远端模式下 Git Viewer 与状态栏的 Git 查询和操作 MUST 由该绑定的 daemon 在其文件系统执行并返回结构化结果，客户端 MUST NOT 在本机对远端 cwd 调用 Git 或要求该路径在本机存在。查询 MUST 覆盖状态、变更、diff、历史、分支、stash、remote 与 worktree；操作 MUST 覆盖现有 stage/unstage/discard（含 hunk）、commit、push/pull、fetch、分支切换、stash、remote 管理、worktree 管理与冲突解决。失败 MUST 返回可展示错误，并经本地与远端共用的凭据脱敏规则处理。

#### Scenario: 远端仓库数据来自远端 daemon

- **WHEN** 用户在远端模式下打开仅存在于远端设备上的仓库 Git Viewer
- **THEN** Changes、History、Branches、Stashes、Remotes 与 Worktrees 页面显示该远端仓库的数据
- **AND** 不出现客户端本机路径不存在或读取本机仓库的错误

#### Scenario: 远端写操作改变远端仓库

- **WHEN** 用户在远端 Git Viewer 中暂存并提交某个远端文件、切换分支或执行 stash 操作
- **THEN** 变更实际发生在远端设备该仓库上，远端 daemon 的后续查询返回对应新状态
- **AND** 客户端本机同名路径不被修改

#### Scenario: 失败与凭据脱敏

- **WHEN** 远端 Git 操作因远端仓库错误失败，或错误输出中包含远端 remote URL 的凭据片段
- **THEN** Viewer 显示失败状态且不声称操作成功
- **AND** 本地与远端错误都经同一脱敏规则处理，错误文案中不出现凭据原文

### Requirement: 远端 Git 入口与目标身份隔离

当 `git-v1` 可用且当前工作区为远端绑定时，命令面板与状态栏 Git 入口 MUST 可用并指向当前 pane 的远端 cwd，状态栏 MUST 展示远端仓库状态；打开远端 worktree MUST 以远端路径切换。窗口、单实例转发与状态缓存 MUST 以「绑定身份（绑定名与证书指纹）+ 路径」区分目标，不得只按路径字符串或仅按绑定名合并本地与远端、两个远端或同名重配前后的状态。

#### Scenario: 远端入口与状态栏

- **WHEN** 用户切换到已协商 `git-v1` 的远端工作区
- **THEN** 状态栏显示该 pane 对应远端仓库的分支与变更状态
- **AND** 点击状态栏 Git 按钮或命令面板的 Git Viewer 命令打开远端仓库的 Git Viewer

#### Scenario: 同路径不同目标不串数据

- **WHEN** 本机与远端设备都存在 `/repo`，或两个远端绑定都有 `/repo`
- **THEN** 分别打开各自的 Git Viewer 时显示各自仓库的数据
- **AND** 在一个目标刷新、切换 worktree 或写入缓存不会覆盖另一个目标的显示

#### Scenario: 同名绑定重新配对不串旧目标

- **WHEN** 同一绑定名因重新导入配对串而更换了证书指纹，用户从新目标打开 Git Viewer 或状态栏
- **THEN** 新目标使用独立窗口/缓存身份，不显示旧目标缓存的仓库状态
- **AND** 旧目标已打开的窗口不会连到或覆盖新目标的数据

#### Scenario: 打开仅存在于远端的 worktree

- **WHEN** 用户在远端 Git Viewer 的 Worktrees 页打开一个只存在于远端设备的 worktree 路径
- **THEN** Viewer 切换到该远端路径并展示其 Git 数据
- **AND** 不触发本机目录存在性拒绝

### Requirement: 能力缺失时降级且不回退本机

客户端 MUST 仅在握手共同能力包含 `git-v1` 时才发送 Git 请求并启用远端 Git 入口；未协商该能力时，远端模式 MUST 保持现有隐藏或禁用行为且 MUST NOT 访问本机仓库来填充数据。本地模式 MUST 保持本机 Git 行为不变，不依赖该能力。未知能力标志仍 MUST 被忽略，协议版本不一致仍 MUST 在握手阶段拒绝。

#### Scenario: 旧 daemon 缺少能力

- **WHEN** 客户端连接到未声明 `git-v1` 的 daemon
- **THEN** 该远端工作区的 Git 入口保持隐藏或禁用，状态栏不显示 Git 状态
- **AND** 客户端不发起本地 Git 查询，也不弹出远端仓库路径不存在错误

#### Scenario: 旧客户端不声明能力

- **WHEN** 新 daemon 与不声明 `git-v1` 的客户端完成握手
- **THEN** 连接按共同能力继续工作，daemon 不向该连接推送或响应 Git 数据
- **AND** 既有会话与工作区功能不受影响

#### Scenario: 本地模式不受能力影响

- **WHEN** 用户切换到本地工作区
- **THEN** 本地 Git Viewer 与状态栏继续通过本机行为工作
- **AND** 即使当前配置的远端 daemon 缺少 `git-v1`，本地 Git 功能也不受影响

### Requirement: 远端 Git 请求的断线与错误可见

远端 Git 请求 MUST 在超时或连接断开时以可见错误结束，不得无限等待；未完成的操作 MUST NOT 显示为成功。读取失败时 MUST 保留最后一次成功的列表与选中并显示错误，后续刷新或重连成功后 MUST 恢复更新；写操作失败 MUST 报告错误，不得把未落地的变更假装为已应用。状态栏远端 Git 查询失败时 MUST 保留最近一次成功的状态并显示连接错误，不得把失败当作非仓库清空状态。

#### Scenario: 刷新中断线

- **WHEN** 远端 Git Viewer 正在刷新远程仓库时连接中断
- **THEN** Viewer 保留最近一次成功的数据并显示连接失败状态
- **AND** 连接恢复后刷新请求成功并更新显示

#### Scenario: 写操作未完成

- **WHEN** 远端 commit、push 或分支切换请求在回执前连接中断或超时
- **THEN** Viewer 显示操作失败，不进入成功状态
- **AND** 连接恢复后远端仓库的实际状态成为下一次刷新的依据

#### Scenario: 状态栏查询断线

- **WHEN** 远端工作区状态栏正在刷新 Git 状态时 daemon 连接断开
- **THEN** 状态栏保留最后一次成功的分支与变更状态并显示连接错误
- **AND** 不将该 pane 清空成非 Git 仓库

### Requirement: 远端 Git 请求受连接认证保护

daemon MUST 只对通过既有 TLS 与令牌握手且协商出 `git-v1` 的连接处理 Git 请求；未认证、未协商或畸形请求 MUST 被拒绝且应答 MUST NOT 泄露仓库路径、分支、提交或工作区内容。查看器进程启动参数、错误文案与日志 MUST NOT 包含令牌子串或配对串原文；进程只接收绑定标识并从保存的配置读取凭证。

#### Scenario: 未认证或未协商请求被拒

- **WHEN** 连接在握手前发送 Git 请求帧，或握手共同能力不含 `git-v1` 时发送 Git 请求帧
- **THEN** daemon 拒绝该请求并返回固定错误
- **AND** 应答不包含任何仓库路径、分支、提交或工作区信息

#### Scenario: 畸形 Git 请求不泄露数据

- **WHEN** 已认证连接发送无法解析或缺少必填字段的 Git 请求
- **THEN** daemon 返回错误且不执行任何仓库操作
- **AND** 连接不会因此泄露仓库数据

#### Scenario: 查看器命令行与日志不含令牌

- **WHEN** 主窗口在远端模式启动 Git Viewer 进程
- **THEN** 进程命令行只包含绑定标识与远端路径，不包含令牌或配对串原文
- **AND** 查看器错误与日志中不出现令牌、配对串或带凭据的 remote URL 原文
