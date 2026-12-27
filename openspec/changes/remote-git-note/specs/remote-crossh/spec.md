# Spec Delta

## MODIFIED Requirements

### Requirement: 远端模式隔离本地路径与本地附属能力

连接到远端 daemon 时，打开项目根 MUST NOT 要求该路径在当前设备存在；路径存在性与 pane 可用性 MUST 以远端 daemon 快照中的状态（如 `ProjectRootMissing`、`CwdMissing`）为准。远端模式下，依赖本机文件与本机进程且未由远端 daemon 提供的能力 MUST 隐藏或禁用：系统监控、编辑器打开、链接预览、临时终端及其他本机附属能力。Git Viewer 与 Note Viewer MUST 仅在 daemon 协商提供对应远端数据能力（`git-v1` / `note-v1`）时可用，且其数据与操作 MUST 只针对该 daemon；能力缺失时 MUST 保持隐藏或禁用，MUST NOT 回退访问本机仓库或本机笔记库。能力缺失仅关闭对应入口并按共同能力继续连接，不属于协议版本降级；协议版本不一致仍 MUST 在握手阶段拒绝。远程连接中断时，GUI MUST 保留最后布局并按既有重连循环恢复，连接失败原因 MUST 在状态栏可观察。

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
- **AND** 系统监控、编辑器打开、链接预览与临时终端仍保持隐藏或禁用

#### Scenario: 旧 daemon 缺少远端数据能力

- **WHEN** 远端 daemon 未声明 `git-v1` 或 `note-v1`
- **THEN** 对应的远端 Git 或笔记入口保持隐藏或禁用
- **AND** 客户端不以本机仓库或本机笔记库替代显示

#### Scenario: 断线与恢复

- **WHEN** 网络中断后恢复
- **THEN** GUI 在连接失败期间保留最后布局并显示重连中
- **AND** 恢复后按既有回放与续接语义接回远端会话
