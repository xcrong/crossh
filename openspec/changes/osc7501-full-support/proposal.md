# Proposal

## Why

crossh 只实现了 OSC 7501 的 MVP：根记录解析 + 状态点颜色 + `working` 进度后缀 + 悬停提示。`app` 解析了但 tab 从不显示，`id/kind/title` 层级、`done/error/blocked` 的留存与确认语义、Inbox/通知、shell 提示符联动全部缺失。用户在 tab 上看不到“谁在跑、跑成什么样、要不要我处理”，切到后台的 agent 等于失联。现在补齐是合适的，因为解析器、扫描器、快照链路已经存在，只差完整语义与展示闭环。

## What Changes

- 补齐程序状态语义：`id` 记录树、`kind/title` 字段、聚合优先级、进程退出与提示符联动的生命周期（详见两个新 spec）。
- Tab 至少可读：`app:state` 进标题、状态点/徽标/tooltip/hover 卡一致，窄 tab 截断（详见 `program-status-ux`）。
- 跨 tab 可找回：Inbox 聚合 + 已读确认 + 原生通知 + 点击跳转闭环（详见 `program-status-ux` 与 design 决策 7-8）。
- 信号补齐：`OSC 133` 提示符联动、`OSC 9;4` 降级只补进度（详见 design 决策 5-6）。
- 快照协议扩展：`workspace-state` 新增运行时字段（详见 Modified Capabilities 与 design 决策 4，serde 兼容旧端）。

## Capabilities

### New Capabilities

- `terminal-program-status`: 7501 线缆解析、记录树存储、生命周期、聚合优先级、特性探测与快照一致性，覆盖 parser/daemon 状态机可观察行为。
- `program-status-ux`: tab 标题/徽标/tooltip/hover 卡、Inbox 聚合与已读确认、原生通知与跳转、`OSC 9;4` 降级映射的用户可见行为。

### Modified Capabilities

- `workspace-state`: `PaneSnapshot` 新增运行时字段 `program_status: Option<AggregatedProgramStatus> + has_unread: bool`，沿用“仅运行时字段变化→`Applied`、保持 revision 并重发快照”规则；旧快照反序列化兼容（`serde(default)`），同 revision 合并覆盖新字段。具体语义见 `specs/workspace-state/spec.md`，接线见 design 决策 4。

## Impact

- 影响 `crates/crossh-core/src/terminal/program_status.rs`（解析器扩展 `kind/title` + 记录树）、`crates/terminal/src/pty_tap.rs`、`crates/crossh-session/src/feed.rs`、`crates/terminal/src/terminal.rs`、`crates/crossh-terminal-view`、`src/features/workspace/tab_strip.rs/status.rs/projection.rs`、Inbox 新视图、通知模块、shell hook（`crossh-core/src/terminal/shell.rs`）。
- 不改 PTY 字节流（仍只观察不改写），不改 workspace 持久化结构（程序状态为运行时字段，随快照下发不落盘）。
- 兼容性：旧 MVP 只认根记录的客户端仍能工作；新字段全部向后兼容，未知 key 忽略；旧 GUI/daemon 收到带新字段的快照可忽略并正常显示布局。
