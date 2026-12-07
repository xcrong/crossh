# Design

## Context

现状见 proposal：`crates/crossh-core/src/terminal/program_status.rs` 只有 `parse_program_status` + `Osc7501Scanner`（根记录、无 `id/kind/title`），`crates/terminal/src/pty_tap.rs` + `crates/crossh-session/src/feed.rs` 做旁路扫描，`crates/terminal/src/terminal.rs:program_status: Option<ProgramStatus>` 存聚合单值，`tab_strip.rs:209-238` 只画点色 + `working` 进度后缀 + tooltip。约束：纯逻辑层零 `gpui`（`crossh-core` 不得引 `gpui`），`main.rs` 保持薄，单文件 ≤2000 行，PTY 字节只观察不改写、零 unsafe。

## Goals / Non-Goals

**Goals:**

- 协议全集可用：`id` 树、`kind/title`、聚合优先级、生命周期、`?` 探测、`OSC 133` 联动、`OSC 9;4` 降级。
- Tab 至少可读：`app:state + 进度` 进标题，点色 + 徽标 + tooltip + hover 卡一致。
- 跨 tab 可找回：Inbox + 通知 + 跳转 + 已读确认闭环。

**Non-Goals:**

- 不做 Dock 图标/任务栏进度、不做通知按钮回填（一次跳转足够）。
- 不持久化程序状态（运行时字段，快照下发）。
- 不猜测：不发 7501 的程序不推断 `app/state`，只保留现有 `ALT_SCREEN` 橙点。

## Decisions

1. **记录树放 `crossh-core`，零 `gpui`**：新增 `RecordStore`（`HashMap<Id, Record>` + 根），`apply(StatusUpdate)` 处理 `Set/Clear/Query`，`aggregated()` 按 `blocked>working>done/error>idle` 取最近更新，`app` 向上继承。替代：放 `terminal` crate——否，daemon 也要复用，必须下沉到 `crossh-core`。
2. **形状迁移（F2 接线）**：`ProgramStatus` 新增 `id: Option<RecordId>`（`None`=根）、`kind: Option<ProgramKind>`（`permission/question/auth`）、`title: Option<String>`（解码后 ≤192 字节，超限整条丢弃，明确是解码长）；`StatusUpdate` 改为 `Set(RecordEvent)` / `Clear { id: Option<RecordId> }`（`None`=清空整树）/ `Query`；未知 `kind` 一律视为缺失（`blocked` 下保留记录、`non-blocked` 下忽略该字段，`state` 照常生效）。调用方三处同步改：`crates/terminal/src/terminal.rs:1920`（`Set/Clear/Query` 三分支按 `id` 入树）、`crates/crossh-session/src/feed.rs:62`（折叠改为 `store.apply`，`Query` 仍忽略）、`crates/crossh-terminal-view/src/view.rs:1007`（`acknowledge` 改为发确认操作，见决策 7）。另带 `pty_tap.rs` 同样改 `store.apply`。
3. **Scanner 与 Store 分离**：`Osc7501Scanner::feed -> Vec<StatusUpdate>` 不变（只观察），调用方（`pty_tap`/`feed.rs`）再 `store.apply`。替代：扫描器直接持状态——否，daemon 重放/测试需要无 IO 纯函数。
4. **daemon→快照→GUI 接线（F3 owner）**：每 pane `RecordStore` 由 daemon 侧 `FeedState` 持有（per-pane 单树，与 `program: Option<ProgramStatus>` 同位置替换）；`workspace.rs:542-575 snapshot()` 装配点读取各 `FeedState` 聚合为 `program_status` + `has_unread`；发布路径沿用运行时推送（`workspace_actor.rs:902-943 runtime_fields_equal/node_equal` 扩展两字段比较，revision 保持）；GUI 侧 `projection.rs:114-174 merge_snapshot` 同 revision 覆盖两字段；旧端兼容靠 `#[serde(default, skip_serializing_if)]` 忽略新字段；`cwd` 与程序状态同批更新靠 `feed.push` 同批派生 + 快照同批装配（单测锁死，见 tasks 2.1）。
5. **生命周期挂进程退出 + `OSC 133`（F4 钉死）**：`register_task_finished` 清 `working/blocked`（已有）不变；新增 prompt 路径只认 daemon 侧裸字节 `ESC ] 133 ; A|B ... ST` 的上升沿（`FeedState::PromptTracker` 置位边沿，`feed.rs:201-263`），`133;C/D` 只退出提示符不触发清除；标题通道 `crossh-command-status=`（`shell.rs:651-659 prompt_marker_from_title`）只做命令历史/cwd，不触发清除；从未见过 `133` 序列的 pane 永不自动清除。
6. **`OSC 9;4` 同路径低优先（F5 接线）**：扫描器扩展在 `OscNum` 分支（`pty_tap` 与 `feed.rs` 同改，原只认 `7501`，现追加 `9` 后跟 `;4;` 的子状态机）；9;4 事件形状为无 `app/msg` 的 `working/error/clear` 并打 `source=osc94` 标记（与 7501 `source=7501` 区分，存于 `Record` 影子字段）；`0` 只清 9;4 影子，不碰 7501 树；合并规则是 7501 优先：有同 pane 7501 聚合时 9;4 只补 `progress`（记住来源的状态机，来源记忆存聚合侧）。
7. **快照只传聚合 + 未读位，ack 回写 + 按需拉取（F7 接线）**：新增运行时写 `WorkspaceOp::AcknowledgeProgramStatus { pane_id }`（revision-neutral，任一 GUI 确认即全局已读，last-writer-wins，与 `ActivateTab` 同仲裁）；Inbox 全量走新增只读帧 `MessageKind::ProgramRecordsGet { pane_id, expected_revision }` / `ProgramRecords { pane_id, records, revision }`，版本号即快照 `revision`，GUI 比对当前快照 revision，落后标 `stale` 并可刷新。替代：ack 只清本地——否，下次快照会把未读点复活。
8. **探测回写走现有应答通道**：`StatusUpdate::Query` 触发 `write_to_pty(FEATURE_DETECTION_REPLY)`（display-only 下 no-op，需补必要通道测试）。替代：忽略探测——否，规范 MUST。
9. **通知可测拆分（F6 接线）**：纯函数 `should_notify(old, new) -> bool`（新 `blocked/done/error` 首达 true，`working/progress/idle` false）与 `throttle_key(pane_id, record_id)`（`pane:id` 拼 key，5s 窗口）放 GUI 侧纯模块（daemon 不知 focus，限频状态机只能在 GUI），单测锁死；通知 tag 格式为 `program-status:{pane_id}:{record_id_or_root}`；`focus` 定义为窗口级（任一窗口获焦即静默）；点击跳转复用 `AppShell::handle_system_notification_response → reveal_pane`（`view.rs:61-197` bell 路径），不另开通道。
10. **i18n key 清单与文档同步（F8 接线）**：新增 key（既有 `tab.status.*` 四键不动，只增量）：`tab.program.kind.{permission,question,auth}`、`tab.program.hover.{app,state,kind,progress,title,msg}`、`inbox.{title,empty,blocked_group,mark_read}`、`notify.program.{blocked,done,error}.{title,body}`，中英双语断言复用 `link_preview.rs:880` 模式；`docs/terminal-compatibility.md:58-65` 删除 MVP 裁剪声明、`96` 删除 9;4 gap，release notes 新版本条目（见 tasks 3.3/6.2）。

## Risks / Trade-offs

- [多记录刷屏] `id` 树可被恶意程序撑大 → 8 层/128 总长/单 pane 上限（如 32 记录）超限整条丢弃 + LRU。
- [通知骚扰] 高频 `progress` 触发通知 → 只有 `blocked/done/error` 首达发，5s 同 `id` 合并，窗口 focus 时静默。
- [`msg` 注入] base64 解码后含控制字符/超长 → 整条丢弃，hover 卡纯文本渲染不解释 OSC。
- [daemon/GUI 一致] 快照只带聚合，Inbox 详情滞后 → Inbox 打开显式拉取，版本号对不上标 `stale`；ack 全局已读，多 GUI 下后确认覆盖先确认。
- [存量行为] 无上报 pane 必须零变化 → 所有 UI 分支先判 `None` 回退老路径，单测锁死。

## Migration Plan

- 纯新增行为，无数据迁移；旧 MVP 根记录语义是子集，解析结果兼容；旧快照靠 `serde(default)` 兼容。
- 回滚：关掉 `RecordStore` 调用、回退 `tab_strip` label 组合即回 MVP，无持久化残留。
- 发布：`docs/terminal-compatibility.md` + `docs/release-notes/` 同步更新，`scripts/check-architecture.sh` 与 `cargo fmt --all` 门禁照常。

## Open Questions

- 无会改变 spec/方案/任务拆分的开放问题。细节（徽标用现有 Lucide 哪几个、Inbox 入口放顶栏还是侧栏）在实现时按周边样式定。
