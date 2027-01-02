# Spec Delta

## MODIFIED Requirements

### Requirement: 远端模式隔离本地路径与本地附属能力

连接到远端 daemon 时，打开项目根 MUST NOT 要求该路径在当前设备存在；路径存在性与 pane 可用性 MUST 以远端 daemon 快照中的状态（如 `ProjectRootMissing`、`CwdMissing`）为准。远端模式下，依赖本机文件与本机进程且未由远端 daemon 提供的能力 MUST 隐藏或禁用：系统监控、编辑器打开、链接预览及其他本机附属能力。Git Viewer、Note Viewer 与临时终端 MUST 仅在 daemon 协商提供对应能力（`git-v1` / `note-v1` / `remote-scratch-v1`）时可用，且其数据与会话 MUST 只针对该 daemon；能力缺失时对应入口 MUST 保持隐藏或禁用，MUST NOT 回退访问本机仓库、笔记库或 shell。能力缺失仅关闭对应入口并按共同能力继续连接，不属于协议版本降级；协议版本不一致仍 MUST 在握手阶段拒绝。远程连接中断时，GUI MUST 保留最后布局并按既有重连循环恢复，连接失败原因 MUST 在状态栏可观察。

#### Scenario: 打开仅存在于远端的路径

- **WHEN** 用户在远端模式下打开远端项目根，该路径在当前设备不存在但在远端存在
- **THEN** 项目正常打开且其 pane 接入远端会话，可直接输入输出
- **AND** 不出现「本地路径不存在」的拒绝提示

#### Scenario: 远端路径缺失由远端判定

- **WHEN** 远端项目根在远端设备上不存在
- **THEN** 快照将该项目下的 pane 标记为不可用并给出远端根缺失原因
- **AND** 布局与会话绑定保持不变

#### Scenario: 远端 Git 与笔记能力可用

- **WHEN** 远端 daemon 协商出 `git-v1` 与 `note-v1`
- **THEN** Git Viewer 与 Note Viewer 入口在远端模式下可用
- **AND** 查看器读写该 daemon 的仓库与笔记，不使用客户端本机的同名路径或笔记库
- **AND** 系统监控、编辑器打开与链接预览仍保持隐藏或禁用

#### Scenario: 旧 daemon 缺少远端能力

- **WHEN** 远端 daemon 未声明 `git-v1`、`note-v1` 或 `remote-scratch-v1`
- **THEN** 对应的远端入口保持隐藏或禁用
- **AND** 客户端不以本机仓库、本机笔记库或本机临时终端替代显示

#### Scenario: 断线与恢复

- **WHEN** 网络中断后恢复
- **THEN** GUI 在连接失败期间保留最后布局并显示重连中
- **AND** 恢复后按既有回放与续接语义接回远端会话

## ADDED Requirements

### Requirement: 远端临时终端由远端 daemon 承载

当活动工作区绑定到远端 daemon 且双方协商具备 `remote-scratch-v1` 时，临时终端 MUST 通过既有终端会话协议在该 daemon 创建交互 shell 会话，MUST NOT 连接客户端本机 daemon 或在客户端本机启动 shell。会话初始工作目录 MUST 由 daemon 解析为其用户主目录，环境 MUST 取自 daemon 自身；客户端 MUST NOT 向远端 daemon 发送本机主目录、工作目录或环境快照。临时终端会话 MUST NOT 写入 daemon 工作区快照或持久化布局。daemon 未协商 `remote-scratch-v1` 时 MUST NOT 启用远端临时终端；未协商该能力的远端连接发送 scratch 创建请求时 daemon MUST 拒绝并返回固定能力错误且不创建会话。本地模式临时终端 MUST 保持既有行为（本机 daemon、本机用户主目录、调用方环境）。

#### Scenario: 远端临时终端在远端 daemon 创建

- **WHEN** 远端 daemon 协商具备 `remote-scratch-v1`，用户在远端模式打开临时终端
- **THEN** 会话在远端 daemon 创建并接入，输入输出在远端设备执行
- **AND** 初始工作目录是 daemon 用户主目录，环境来自 daemon，而非客户端本机路径或环境
- **AND** 会话不出现在 daemon 工作区快照与持久化布局中
- **AND** 客户端不启动本机 shell，也不要求客户端本机存在该主目录

#### Scenario: 未协商能力时禁用并拒绝创建

- **WHEN** 远端 daemon 未声明 `remote-scratch-v1`，或未协商该能力的远端连接发送 scratch 创建请求
- **THEN** 客户端隐藏或禁用远端临时终端入口且不启动本机 shell
- **AND** daemon 拒绝该创建请求并返回固定能力错误，不创建会话

#### Scenario: 本地模式保持原行为

- **WHEN** 用户在本地工作区打开临时终端
- **THEN** 仍连接本机 daemon 并以本机用户主目录与调用方环境创建会话
- **AND** 不要求任意远端能力

### Requirement: 远端临时终端的目标隔离与生命周期

远端临时终端 MUST 保持单例复用：隐藏再显示复用同一会话；退出或切换目标时显式关闭，退出等待 MUST 有界且不阻塞退出。活动目标变更（本地与远端互切、切换远端绑定或同名绑定证书指纹变更）后 MUST 关闭旧会话并在下次打开时针对当前目标新建，MUST NOT 复用旧目标会话。创建失败或链路中断时 GUI MUST 显示可观察错误且不影响工作区其他会话；重新打开时按当前目标重建。

#### Scenario: 隐藏复用与显式关闭

- **WHEN** 用户隐藏后再次显示同目标的远端临时终端
- **THEN** 复用同一远端会话，不新建第二条 shell
- **AND** 退出或关闭临时终端时显式发送关闭请求，daemon 侧会话结束

#### Scenario: 切换目标不复用旧会话

- **WHEN** 活动工作区在本地与远端之间切换、切换到另一远端绑定，或同名绑定的证书指纹变更后重新连接
- **THEN** 旧临时终端会话被关闭并从界面清空
- **AND** 再次打开时在当前目标的 daemon（或本机）新建会话，不复用旧目标会话

#### Scenario: 断线或创建失败显示错误

- **WHEN** 远端临时终端创建失败或既有链路中断
- **THEN** 界面对临时终端显示可观察错误
- **AND** 工作区其他 pane 会话不受影响；重新打开时按当前目标重建
