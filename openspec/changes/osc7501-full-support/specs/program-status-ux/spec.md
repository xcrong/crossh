# Spec Delta

## Purpose

把程序状态变成用户看得见、用得上的界面：tab 至少显示谁在跑和跑成什么样，Inbox 聚合跨 tab 状态，通知在需要人时打扰一次。

## ADDED Requirements

### Requirement: Tab 显示 app 与状态

有程序状态时 tab 标签 SHALL 在现有标题后追加 `app:state` 与进度后缀（仅 `working/blocked` 且有 `progress` 时显示百分比）；无 `app` 时只显示状态名，无状态时回退现有标题；状态点颜色 SHALL 为 `working=accent`、`blocked=warning`、`done=accent`、`error=danger`；徽标 SHALL 为 `working` 转圈、`blocked` 待处理、`error` 三角、`done` 对勾（本 tab）/未读点（后台 tab）；标题总长 SHALL 复用现有 25 列截断（含 CJK 宽度）。

#### Scenario: 最小可见性

- **WHEN** 前台程序上报 `state=working:app=opencode:progress=40`
- **THEN** tab 在原标题后显示 `opencode:working 40%` + accent 状态点 + 转圈徽标。

#### Scenario: 无 app 与无状态回退

- **WHEN** 上报 `state=working` 无 `app`，随后 `state=clear`
- **THEN** 前者显示状态名，后者回到纯原标题与原有点色。

#### Scenario: 窄 tab 截断不断裂

- **WHEN** 标题加 `app:state` 后超 25 列
- **THEN** 按现有截断规则截断，不出现重叠文字与不可达内容。

### Requirement: Tooltip 与悬停卡

tab 悬停 SHALL 显示 `状态名[: msg]`，hover 卡 SHALL 显示 `app/state/kind/progress/title/msg` 全量（`msg/title` 解码后原文），无 `msg` 时只显示状态名；中英文 SHALL 齐备（新增 key 见 design 决策 9）。

#### Scenario: 悬停看到原因

- **WHEN** 记录为 `blocked/kind=permission/msg=Approve rollout`
- **THEN** tooltip 显示 `Blocked: Approve rollout`，hover 卡另给出 `app` 与 `kind=permission`。

### Requirement: Inbox 聚合与已读确认

系统 SHALL 提供 Inbox 按 `blocked > working/done/error` 排序列出所有 tab 的聚合记录行（`tab 名 + app + state + msg`），`blocked` 置顶分组；用户激活该 tab SHALL 向 daemon 回写确认其 `done/error`（全局已读，任一 GUI 确认即对所有 GUI 生效）；Inbox 全量 SHALL 按需拉取并携带版本号，版本落后 SHALL 标 `stale`。

#### Scenario: 切回确认全局已读

- **WHEN** 后台 tab 收到 `done`（未读点亮），用户切到该 tab
- **THEN** `done` 被确认，未读点清除；其他 GUI 的同 tab 未读点同样清除。

#### Scenario: 版本落后标 stale

- **WHEN** Inbox 拉取全量时快照已推进到更新 revision
- **THEN** Inbox 行标 `stale` 并可一键刷新，不展示过期 `msg` 为最新。

### Requirement: 通知与跳转

新的 `blocked/done/error` 首达 SHALL 发原生通知（含 `app + msg`，窗口级 focus 时不弹）；点击 SHALL 跳转到对应 tab；`working/progress/idle` SHALL NOT 发通知；5 秒内同 pane 同 `id` 重复 SHALL 合并为一条。

#### Scenario: 需要人时打扰一次

- **WHEN** 后台 pane 从 `working` 变为 `blocked:kind=question`
- **THEN** 发一条通知，点击后定位到该 tab；随后的 `progress` 更新不再发。

#### Scenario: 进度与前台静默

- **WHEN** 前台窗口获焦时后台 pane 上报 `done`，或任意 pane 上报 `progress`
- **THEN** 前者不弹通知，后者永不弹通知。

### Requirement: OSC 9;4 降级映射

系统 SHALL 把 `OSC 9;4;1/3` 映射为 `working`（`1` 带百分比）、`2` 映射为 `error`、`0` 只清除 9;4 影子而不碰 7501 记录树；7501 与 9;4 同时存在 SHALL 以 7501 为准（9;4 只补 `progress`，不覆盖 `msg/kind/app`）；9;4 事件 SHALL 标记来源，来源记忆用于实现该优先规则。

#### Scenario: 老程序进度仍有圈

- **WHEN** 程序只发 `ESC ] 9;4;1;40 BEL` 无 7501
- **THEN** tab 显示转圈 + `40%`，无 `app/msg`；随后 7501 到达即接管展示。

#### Scenario: 共存只补进度

- **WHEN** 已有 7501 `working/app=deploy`，随后 9;4 上报不同进度
- **THEN** tab 进度更新为 9;4 值，`app/msg/kind` 保持 7501 原值；9;4 发 `0` 时 7501 记录不受影响。

### Requirement: 无上报时零打扰

未发过 7501 的 pane SHALL 与现状完全一致（标题、点色、`ALT_SCREEN` 运行色不变）；解析器 SHALL 只观察不改写字节，零 unsafe。

#### Scenario: opencode 不发也能用

- **WHEN** pane 内跑不发 7501 的全屏程序
- **THEN** tab 保持现有 `ALT_SCREEN` 橙点逻辑，不出现 `app:state` 后缀，不弹通知。
