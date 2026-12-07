# Spec Delta

## MODIFIED Requirements

### Requirement: 布局修改有回执与可判定的 revision

每个工作区修改 MUST 返回回执，包含请求标识、结果、当前 revision、本次新建的标识、`durable` 与可选的存储错误。结果 MUST 是 `Applied`、`Unchanged`、`Conflict` 或 `Rejected` 之一。revision MUST 只在持久布局字段（项目、tab、pane、分屏、顺序、名称、cwd、尺寸、焦点与活跃位置）实际变化时增加 1；仅运行时字段（可用性、会话绑定、cwd 可用性、pane 状态、程序状态聚合与未读位、存储错误）变化的操作 MUST 返回 `Applied`、保持 revision 并重发快照；有效但无变化 MUST 返回 `Unchanged`；冲突与拒绝 MUST NOT 改变 revision。请求 MAY 携带 `expected_revision`，不匹配 MUST 返回 `Conflict`；未携带时按最后写入者生效。回执与随后的快照 MUST 携带同一 revision，客户端 MUST 合并同 revision 快照的运行时字段（含程序状态聚合与未读位）。等待回执超时 MUST 视为失败。

#### Scenario: 新建对象返回稳定标识

- **WHEN** 客户端请求在某个 pane 上建立分屏
- **THEN** 回执为 `Applied`，携带新的分屏与 pane 标识以及增加后的 revision
- **AND** 其他客户端收到的快照包含同一批标识

#### Scenario: no-op 修改不增加 revision

- **WHEN** 客户端激活一个已经活跃的项目，或用相同比例设置分屏
- **THEN** 回执为 `Unchanged`，revision 与操作前相同
- **AND** 调用方不会因为等待 revision 前进而超时

#### Scenario: 并发修改按 CAS 判定

- **WHEN** 两个客户端都携带同一个 `expected_revision` 修改同一 tab
- **THEN** 先到者得到 `Applied`，后到者得到 `Conflict` 与当前 revision
- **AND** 后到者可以按新 revision 重试

#### Scenario: 修改被拒绝

- **WHEN** 客户端请求修改一个 live pane 的 cwd
- **THEN** 回执为 `Rejected` 并给出可判定的错误码
- **AND** revision 与布局均不变化

#### Scenario: 显式物化不推进 revision

- **WHEN** 客户端在已有客户端 attach 时请求确保一个休眠且可物化的 pane 创建会话
- **THEN** 回执为 `Applied`，revision 与操作前相同
- **AND** 快照中该 pane 的状态转为正在启动，布局字段不变
- **AND** 其他客户端收到的同 revision 快照只在该运行时字段上不同

#### Scenario: 已运行或不可用的 pane 不被重新物化

- **WHEN** 客户端请求确保一个已运行、正在启动或不可用的 pane
- **THEN** 回执为 `Unchanged`，revision 不变
- **AND** 不创建新会话

#### Scenario: 可用性刷新只改运行时字段

- **WHEN** 项目根目录的状态发生变化，客户端请求刷新可用性
- **THEN** 回执为 `Applied`，revision 与操作前相同
- **AND** 快照只更新可用性与受影响的 pane 状态，布局字段不变

#### Scenario: 可用性没有变化

- **WHEN** 客户端请求刷新可用性且没有任何运行时字段变化
- **THEN** 回执为 `Unchanged`，revision 不变

#### Scenario: 程序状态更新不推 revision

- **WHEN** 某 pane 的程序状态聚合或未读位变化，但布局字段无变化
- **THEN** 回执为 `Applied`（或无回执的快照推送），revision 与操作前相同
- **AND** 快照中该 pane 的 cwd 与程序状态同时更新

#### Scenario: 旧端忽略新运行时字段

- **WHEN** 旧 GUI/daemon 收到携带 `program_status` 与 `has_unread` 的快照
- **THEN** 反序列化成功并正常显示布局，新字段被忽略且不报错

### Requirement: pane 运行状态与错误可观察

工作区快照 MUST 暴露每个项目的可用状态、每个 pane 的会话绑定、cwd 可用性、运行状态（正在启动、已运行、休眠并携带原因、不可用并携带原因）、程序状态聚合（`program_status`，无状态时缺省）与未读位（`has_unread`，缺省为 false）与工作区的存储错误。原因 MUST 使用稳定错误码：休眠原因为 `not_started` 或 `spawn_failed`，不可用原因为 `project_root_missing` 或 `cwd_missing`。运行状态 MUST 先看会话绑定：已绑定 → 已运行；否则进行中 → 正在启动；否则项目可用且 cwd 存在 → 休眠；否则不可用（项目根缺失或 cwd 缺失）。已绑定会话时 MUST 仍暴露会话标识，项目根或 cwd 缺失 MUST NOT 把该 pane 报成不可用；可用性与 cwd 可用性 MUST 独立暴露。物化失败 MUST 让 pane 保持休眠并记录原因。cwd 缺失 MUST 保留原值并标为 cwd 不可用。无会话且不可用时 MUST NOT 创建会话；已有会话 MUST NOT 因目录缺失被结束。新快照字段 MUST 以 `serde(default)` 兼容旧快照；同 revision 合并 MUST 覆盖 `program_status` 与 `has_unread`。

#### Scenario: 会话创建失败

- **WHEN** 某个 pane 的 shell 创建失败
- **THEN** 该 pane 在快照中显示为休眠并携带失败原因
- **AND** 其余 pane 与 tab 不受影响
- **AND** 客户端可以请求重新物化该 pane

#### Scenario: pane cwd 不存在

- **WHEN** 某个 dormant pane 的 cwd 已被删除
- **THEN** 快照仍然报告该 cwd，并把 pane 标为不可用、原因为 cwd 缺失
- **AND** 用户可以把 cwd 改成存在的目录后重新物化
- **AND** 在 cwd 恢复或修改之前不会为该 pane 创建会话

#### Scenario: 项目根缺失时无会话 pane 不可用

- **WHEN** 某个项目的根目录已被删除，而项目内 pane 的 cwd 仍然存在
- **THEN** 该项目内所有没有会话的 pane 都报告为不可用，原因为项目根缺失
- **AND** 不会尝试为它们创建会话
- **AND** 项目根恢复后它们按 cwd 状态回到休眠或已运行

#### Scenario: live pane 的 cwd 被删除

- **WHEN** 某个已运行 pane 的 cwd 目录被删除
- **THEN** 快照仍然给出该 pane 的会话标识，运行状态仍为已运行
- **AND** cwd 可用性单独报告为不可用，cwd 原值保留
- **AND** 客户端可以继续接入该会话，不会因为目录缺失而新建 shell 或报告 pane 不可用

#### Scenario: live pane 的项目根被删除

- **WHEN** 某个项目的根目录被删除，而项目内某些 pane 仍有运行中的会话
- **THEN** 该项目标记为不可用，但有会话的 pane 保持已运行并携带会话标识
- **AND** 客户端可以重新接入这些会话
- **AND** 项目根恢复后无需重新物化即可报告为可用，且不会重复创建会话

#### Scenario: 同 revision 合并覆盖程序状态

- **WHEN** 客户端收到同 revision 的新快照，其中某 pane 的 `program_status` 与 `has_unread` 已变化
- **THEN** 本地快照的该两字段被覆盖，布局与活跃位置保持不变
