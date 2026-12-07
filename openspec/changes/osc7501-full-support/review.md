# Review — osc7501-full-support

- verdict: **通过**
- 日期：2026-12-08（复审；初审 2026-12-07 为带条件通过，8 条必改项已全部关闭，见“复审结论”）
- 评审范围（只读核查，未改代码与规划产物）：
  - `openspec/changes/osc7501-full-support/proposal.md`
  - `openspec/changes/osc7501-full-support/specs/terminal-program-status/spec.md`
  - `openspec/changes/osc7501-full-support/specs/program-status-ux/spec.md`
  - `openspec/changes/osc7501-full-support/design.md`
  - `openspec/changes/osc7501-full-support/tasks.md`
  - 对照真实代码：`crates/crossh-core/src/terminal/program_status.rs`、`crates/terminal/src/terminal.rs`、`crates/terminal/src/pty_tap.rs`、`crates/crossh-session/src/feed.rs`、`crates/crossh-session/src/workspace.rs`、`crates/crossh-session/src/workspace_actor.rs`、`crates/crossh-terminal-view/src/view.rs`、`src/features/workspace/{tab_strip,status,projection}.rs`、`crates/crossh-core/src/terminal/shell.rs`、`docs/terminal-compatibility.md`、`docs/release-notes/v0.40.0.md`、`openspec/specs/workspace-state/spec.md`、`locales/en.yml`、`locales/zh-CN.yml`

## 总体判断

方向正确：MVP 现状判断成立（根记录 + 点色 + working 进度后缀 + tooltip，`id/kind/title`、子树 `clear`、Inbox/通知/133 联动/9;4 全部缺失），分层正确（`RecordStore` 下沉 `crossh-core`、零 `gpui`），安全上限意识到位（4096/2048、控制字符整条丢弃）。线缆兼容性断言在字节层面成立（未知 key 忽略）。

但不能直接通过：快照 schema 变更被写成“无需 MODIFIED”、daemon→快照→GUI 的关键链路在 spec/tasks 里没有具名 owner、133/9;4 的信号与层位含糊、通知与已读确认不可验证、类型形状迁移（`StatusUpdate`/`ProgramStatus` 加 `id/kind/title`）没有点名全部调用方。以下必改项全部关闭前不得进入 apply/archive。

## Findings（按文件行号）

### F1（阻断）：proposal 声称无需 MODIFIED，与 design 决策 5 自相矛盾

- `proposal.md:27-28` 写“无。现有 `workspace-state` 只定义布局与 pane 运行状态……只在其快照上传递新增的程序状态字段（实现细节，见 design）”。
- `design.md:29` 决策 5 明确“工作区快照 pane 运行时字段加 `program_status: Option<Aggregated>` + `has_unread: bool`”。
- 但 `crates/crossh-session/src/workspace.rs:217-226` 的 `PaneSnapshot` 当前只有 `id/cwd/size/session/cwd_available/status`，全部 `serde` 序列化；加两个字段就是快照协议变更，需要 `#[serde(default, skip_serializing_if…)]` 兼容旧 GUI/daemon。
- `openspec/specs/workspace-state/spec.md:241` 把“仅运行时字段（可用性、会话绑定、cwd 可用性、pane 状态与存储错误）变化→Applied、保持 revision 并重发快照”写成封闭列表；新增两种运行时字段必须 MODIFIED 该条，否则“保持 revision”的断言对新字段无依据。
- 连带三处实现清单在规划中无人认领：`workspace.rs:542-575` 的 `snapshot()` 装配、`workspace_actor.rs:902-943` 的 `runtime_fields_equal/node_equal` 比较、`projection.rs:114-174` 的同 revision `merge_snapshot` 合并（当前只合 `session/cwd_available/status`，新字段会被吞掉）。

### F2（阻断）：`StatusUpdate`/`ProgramStatus` 形状迁移没有被 spec/tasks 点名

- 现状 `program_status.rs:37-56`：`ProgramStatus{state,app,msg,progress}`，`StatusUpdate::Set/Clear/Query` 均无 `id/kind/title`。
- `program_status.rs:139-143` MVP 直接 `has_id → None` 整条丢弃；`spec.md:30` 要求改为记录树 + 按 `id` 前缀删子树，必然改变枚举/结构体形状。
- 现有调用方至少三处：`crates/terminal/src/terminal.rs:1920-1939`（`Set/Clear/Query` 三分支）、`crates/crossh-session/src/feed.rs:62-79`（折叠 + `Query` 忽略）、`crates/crossh-terminal-view/src/view.rs:1007-1016`（`acknowledge` 只清本地 `done/error`）。tasks 1.x/2.x 只写“扩展解析/新增 Store”，没有枚举迁移与三处调用方更新清单，`rg StatusUpdate` 可验证缺口。

### F3（阻断）：daemon→快照→GUI 链路在 spec 里是断的

- `specs/terminal-program-status/spec.md:78-85` 写“daemon 的阻塞读循环 SHALL 直接复用同一解析器”“GUI SHALL 通过快照收到聚合结果”，scenario 断言“快照中该 pane 的 cwd 与程序状态同时更新”。
- 真实链路是两条独立扫描器：daemon 侧 `feed.rs:53-96`（`FeedState::push` 折叠成单值 `program`），GUI 侧 `pty_tap.rs:87-108` + `terminal.rs:1920-1939`。且 `workspace.rs:542-575` 的 `snapshot()` 根本不装配 `program`，`FeedUpdate.program` 到快照之间无接线。
- tasks 2.1（`tasks.md:11`）只写“`pty_tap.rs`/`feed.rs` 复用 `RecordStore`”，未回答：daemon 侧每 pane `RecordStore` 归谁持有（`FeedState` 内还是 `workspace_actor/runtime` 内）？快照如何不推 revision 下发？旧客户端反序列化如何兼容？这是本 change 最大的实现风险点，却没有 owner。

### F4（阻断）：OSC 133 联动信号与层位含糊

- 两处 spec（`terminal-program-status/spec.md:57-67`、`program-status-ux/spec.md:50-57`）都只写“`OSC 133` 提示符”，design 决策 4（`design.md:27`）写“prompt-marker 路径”。
- 但代码里有两个提示符通道：裸字节 `133;A/B` 由 `feed.rs:201-263` 的 `PromptTracker` 跟踪；title 通道 `crossh-command-status=` 由 `shell.rs:651-659` 的 `prompt_marker_from_title` 解码、在 `view.rs:139,497-523` 消费。spec/tasks 5.1（`tasks.md:29`）未指明清 `working/blocked` 的触发到底是 `133;A`、`133;B`、两者，还是 title marker。shell hook 每次提示符都发 `133;B…133;A`（`shell.rs:442,456`），选错会提前/滞后清状态。可验证方式：必须点名信号与所在层（daemon `FeedState` 还是 GUI `Terminal`），并补“无集成 pane 不误清”的单测锚点（ux spec 第 52 行的要求本身是对的）。

### F5（阻断）：OSC 9;4 映射欠定义，与现有 bypass 冲突

- 现状 `program_status.rs:492-497` 测试锁定 `9;4` 被 bypass 忽略；`docs/terminal-compatibility.md:96` 在 Deliberate gaps 写“Windows Terminal OSC 9;4 progress: not implemented”。
- ux spec `spec.md:59-67` 要求 `1/3→working、2→error、0→清除` 且“7501 优先、9;4 只补 `progress`”。但 `Osc7501Scanner` 只认编号 7501（`pty_tap.rs`/`feed.rs` 同理），9;4 需要第二扫描器或扩展 `OscNum` 分支——tasks 5.2（`tasks.md:31`）“同路径扫描”四字带过。
- 更关键的是三处未定义：9;4 事件的形状（无 `app/msg` 的 `working` 如何进 `RecordStore`？单独记录还是影子字段？）；来源优先级的状态机（“只补 progress”需要记住当前聚合来自哪条记录）；`0→清除` 的作用域（清整树还是只清 9;4 影子？与 7501 `clear` 子树语义 `spec.md:30` 如何互斥？）。不补则实现必分叉。

### F6（阻断）：通知需求不可验证，焦点/合并/跳转三要素缺失

- ux spec `spec.md:41-49` 要求原生通知“focus 静默、5 秒同 `id` 合并、点击跳转”，tasks 4.2（`tasks.md:22`）写“验证通知单测/手动点击跳转可用”。
- 现实：原生通知在 headless 单测里发不出；现有通知 infra 是 bell 路径（`view.rs:61-197` 的 `terminal_notification_tag` + `AppShell::handle_system_notification_response`→`reveal_pane`，见 `shell/notifications.rs:1-64`），没有 program-status 通道。spec 缺：通知 tag/去重键格式（pane 级还是 `pane+id` 级？）；“focus”定义（窗口 focus？pane focus？app focus？daemon 根本不知道 focus，GUI 才知道——限频状态机放哪一层？）；点击跳转是复用 `reveal_pane` 还是新路径？必须拆成“纯策略函数单测（`should_notify/throttle`）+ 手动点击验收”，否则 4.2 无法关闭。

### F7（阻断）：已读确认方向不明，多 GUI 下会“复活”

- ux spec `spec.md:32-39`：切 tab 自动确认 `done/error`；现状 `view.rs:1007-1016` 的 `acknowledge_program_status` 只清本地视图。
- design 决策 5 快照只带聚合 + `has_unread`，Inbox 全量按需拉（`design.md:29`）——但“按需拉”的 RPC 不存在（新 `MessageKind`？新 `WorkspaceOp`？还是 session 查询？tasks 4.1/4.3 未命名，`protocol.rs` 无对应项）。
- 若 ack 只清本地，daemon `RecordStore` 里的 `done/error` 下次快照会把未读点“复活”；若 ack 回写 daemon，则 A 客户端切 tab 会把 B 客户端的未读也清掉。spec 必须定义 ack 方向与多 GUI 语义，`stale` 版本号规则（design 风险项只有一句话）需要可测试的版本号来源。tasks 4.3 “双 GUI 一致性手动检查”无通过标准，不可关闭。

### F8（必改）：Tab 标题格式写死模板，与截断/i18n 约束打架

- ux spec `spec.md:11` 强制模板 `{cwd名或自定义标题} · {app}:{state} {progress%}`。现状 `projection.rs:84-99` 的 `tab_title` + `tab_strip.rs:211-215` 只拼 ` 40%` 后缀；`title.rs:8` 有 25 列截断（含 CJK 宽度）。长 `app` + 状态名在窄 tab 下必然溢出，spec 无截断规则。
- `status.rs:53-67` 的 tooltip/i18n 现只有四个状态名（`locales/en.yml:138-143`、`zh-CN.yml:138-143` 已双语齐备，是加分项），但新 UI 还需要：`app:state` 组合文案、`kind` 三值标签、hover 卡字段名、Inbox 列名/空态、通知标题正文——key 清单一个没列，“i18n 中英文 SHALL 齐备”（`spec.md:25`）不可验证。应列出新增 key 或指向既有测试模式（如 `link_preview.rs:880` 的双语断言）。

### F9（必改）：spec 写了实现步骤，proposal/specs/design/tasks 四处复述

- `terminal-program-status/spec.md:78-80` “daemon 的阻塞读循环 SHALL 直接复用同一解析器”是 how 不是 what，应移到 design。
- proposal `What Changes` 7 条（`proposal.md:9-17`）与两个 spec 的 7+6 条 requirements、design Goals/Decisions（`design.md:9-31`）、tasks 1-5（`tasks.md:5-31`）几乎一一对应复述。按门禁要求，spec 只保留可观察行为，机制语言归 design，tasks 只保留可执行验证。至少把 F3 的那句机制表述移出 spec。

### F10（肯定项，无需改，但评审已验证成立）

- 解析容错上限与实现一致：`spec.md:11` 的 4096/2048 与 `program_status.rs:12-14` 常量一致；控制字符整条丢弃（`spec.md:21`）与 `program_status.rs:154` 一致；`progress` 仅 working/blocked 有效（`spec.md:39-44`）与 `program_status.rs:174-178` 一致。
- `?` 探测语义与实现一致：`spec.md:69-77` 的回写 `?` 与 `FEATURE_DETECTION_REPLY`（`program_status.rs:18`）及 `terminal.rs:1930-1938` 的 replay 门控一致；replay 不答 stale query 已有单测（`terminal.rs:6478-6507`）。
- 进程退出清 `working/blocked` 留 `done/error`（`spec.md:55-63`）与 `terminal.rs:3504-3516` 及 `view.rs:1006-1016` 的确认方向一致，是正确基座。
- 分层决策正确：`RecordStore` 放 `crossh-core` 零 `gpui`（design 决策 1），`Scanner` 与 `Store` 分离（决策 2），快照只传聚合（决策 5 方向对，只是缺 MODIFIED 程序）。
- 容量与注入风险已在 design Risks 覆盖（`design.md:33-38`：8 层/128 总长/单 pane 上限 LRU、`msg` 控制字符丢弃、hover 纯文本），与代码注释的 `ponytail:` 取舍（`program_status.rs:140-142`）衔接得当。

## 必改项（全部关闭后方可 apply/archive，每条可验证）

1. **补 `workspace-state` 的 MODIFIED delta**：为 `PaneSnapshot.program_status + has_unread` 新增运行时字段需求，写明 serde 默认兼容旧快照、revision-neutral（沿用 `spec.md:241` 的 Applied-不推-revision 规则）、`runtime_fields_equal/node_equal` 与 `merge_snapshot` 的合并语义。验证：`rg "program_status|has_unread" crates/crossh-session/src/workspace*.rs src/features/workspace/projection.rs` 有着落 + 对应单测绿。
2. **点名 `StatusUpdate`/`ProgramStatus` 形状迁移**：`id/kind/title/clear-id` 的新形状、未知 `kind` 非 blocked 下丢弃还是保留、`title` 192 是编码长还是解码长、`clear(id)` 与无 `id` 清空的枚举表达；并列出全部调用方迁移（`terminal.rs:1920`、`feed.rs:62`、`view.rs:1007` 起）。验证：`cargo test -p crossh-core terminal::program_status` 全绿。
3. **点名 daemon→快照→GUI 接线 owner**：每 pane `RecordStore` 归属（`FeedState` vs actor/runtime）、`snapshot()` 装配点、不推 revision 的发布路径、旧客户端兼容。验证：`cargo test -p crossh-session feed` + workspace actor 快照单测覆盖“cwd 与程序状态同批更新”。
4. **钉死 OSC 133 信号与层位**：裸 `133;A/B` 还是 title marker、清 `working/blocked` 的精确触发点（A 到达时？B 到达时？）、无集成 pane 不误清的判定条件。验证：提示符前后状态单测（tasks 5.1 保留，但补信号名）。
5. **钉死 OSC 9;4 映射**：扫描器扩展位置、9;4 事件形状与来源标记、`0` 清除的作用域、7501 优先的合并规则（只补 `progress` 的状态机）。验证：9;4 单发有圈、7501 到达接管、共存只补进度三个单测（tasks 5.2 细化）。
6. **把通知拆成可测单元**：纯函数 `should_notify/throttle_key` 单测（新 `blocked/done/error` 首达发、`working/progress/idle` 不发、5s 同 `id` 合并）+ tag 格式 + focus 定义（窗口级）+ 点击复用 `reveal_pane` 的手动验收标准。验证：纯函数单测绿 + 手动点击步骤有明确通过标准（替代 tasks 4.2 原句）。
7. **定义 ack 与 Inbox 拉取协议**：ack 是本地还是回写 daemon、多 GUI 下未读语义、按需拉全量的 RPC 名称与 `stale` 版本来源。验证：切 tab 确认单测 + 双 GUI 手动标准（替代 tasks 4.3 原句）。
8. **列出新增 i18n key 清单与文档同步**：`kind`/hover 卡/Inbox/通知文案的中英 key（既有 `tab.status.*` 四键已齐备，只需增量），双语断言测试；`docs/terminal-compatibility.md:58-65` 的 MVP 裁剪声明与 `:96` 的 9;4 gap 同步删除，release notes 新版本条目。验证：双语测试绿 + `rg "9;4.*not implemented" docs` 为空。

## 复审结论（2026-12-08，8 条必改项逐条关闭）

> 初审 F1-F10 与“总体判断/必改项”原文保留为历史快照；以下为复审逐条验证结论以本节为准：**8/8 已关闭，附带 F9 一并关闭，可进 apply**。

1. **workspace-state MODIFIED → 已关闭**：`specs/workspace-state/spec.md:5-7`（MODIFIED Requirement 修订 revision 规则，运行时字段列表含“程序状态聚合与未读位”，客户端 MUST 合并同 revision 快照两字段）+ Scenario `程序状态更新不推 revision`（:57-61）/ `旧端忽略新运行时字段`（:63-66）/ `同 revision 合并覆盖程序状态`（:107-110）+ `pane 运行状态与错误可观察`（:70，`serde(default)` 兼容、同 revision 合并覆盖）；`proposal.md:22-24` Modified Capabilities 不再声称“无需 MODIFIED”；`design.md:26` 决策 4 给出 `runtime_fields_equal/node_equal` 与 `merge_snapshot` 合并语义；`tasks.md:12-13`（2.2/2.3）具名 owner。
2. **`StatusUpdate`/`ProgramStatus` 形状迁移 → 已关闭**：`design.md:24` 决策 2 定义新形状（`id: Option<RecordId>`、`kind: Option<ProgramKind>`、`title` 解码后 ≤192 超限整条丢弃、`Clear{id}`/`None`=清空整树、未知 `kind` 视为缺失且 `state` 照常生效）并点名全部调用方（`terminal.rs:1920`、`feed.rs:62` 含 `pty_tap`、`view.rs:1007`）；`specs/terminal-program-status/spec.md:49` 字段语义 + Scenario 未知 kind 不阻断（:56-59）/title 超限丢弃（:61-64）；`tasks.md:5-7`（1.1/1.2/1.3）枚举迁移与三处调用方更新清单齐备。
3. **daemon→快照→GUI 接线 owner → 已关闭**：`design.md:26` 决策 4 点名 `RecordStore` 归属（daemon 侧 `FeedState` per-pane 持有）、`workspace.rs:542-575 snapshot()` 装配点、不推 revision 发布路径（`workspace_actor.rs:902-943 runtime_fields_equal/node_equal` 扩展比较）、`projection.rs:114-174 merge_snapshot` 同 revision 覆盖、旧端 `#[serde(default, skip_serializing_if)]` 兼容、cwd 与程序状态同批更新；`specs/terminal-program-status/spec.md:109-114` 快照传播一致性 Scenario 锁“cwd 与程序状态同时更新”；`tasks.md:11-13`（2.1/2.2/2.3）各段 owner 与单测锚点齐备。
4. **OSC 133 信号与层位 → 已关闭**：`specs/terminal-program-status/spec.md:86` 只认 daemon 侧裸 `OSC 133;A/B` 上升沿、`C/D` 不触发、标题通道 `crossh-command-status=` 不触发、从未见过 133 的 pane 永不自动清除 + Scenario 提示符结束运行态（:88-91）/无集成 pane 不误清（:93-96）；`design.md:27` 决策 5 点名层位（daemon `FeedState::PromptTracker`，`feed.rs:201-263`）；`tasks.md:32`（5.1）补信号名与单测锚点。
5. **OSC 9;4 映射 → 已关闭**：`specs/terminal-program-status/spec.md:118-123`（9;4 识别为无 `app/msg` 事件、非该形态忽略不污染 7501 树）；`specs/program-status-ux/spec.md:67-77`（`1/3→working`、`2→error`、`0` 只清 9;4 影子、7501 优先只补 `progress` + 双 Scenario）；`design.md:28` 决策 6 点名扫描器扩展位置（`OscNum` 分支）、事件形状（`source=osc94` 影子字段）与来源记忆状态机；`tasks.md:33`（5.2）细化为三个单测（单发有圈/7501 接管/共存只补进度且 `0` 不碰 7501 树）。
6. **通知可测拆分 → 已关闭**：`design.md:31` 决策 9 给出纯函数语义（`should_notify` 新 `blocked/done/error` 首达 true、`working/progress/idle` false；`throttle_key(pane_id, record_id)` 5s 窗口放 GUI 侧纯模块）、tag 格式 `program-status:{pane_id}:{record_id_or_root}`、focus 定义为窗口级、点击复用 `reveal_pane`（`view.rs:61-197` bell 路径）；`specs/program-status-ux/spec.md:53-63` 双 Scenario（打扰一次/进度与前台静默）；`tasks.md:25-26`（4.2 纯函数单测 + 4.3 手动四步通过标准）替代原不可验证句。
7. **ack 与 Inbox 拉取协议 → 已关闭**：`design.md:29` 决策 7 定义 ack 方向（`WorkspaceOp::AcknowledgeProgramStatus { pane_id }` 回写 daemon、全局已读 last-writer-wins）与按需拉取 RPC（`MessageKind::ProgramRecordsGet/ProgramRecords`，版本号即快照 `revision`，落后标 `stale`），并书面否决“只清本地”（下次快照复活）；`specs/program-status-ux/spec.md:39-49` 双 Scenario（切回确认全局已读/版本落后标 stale）；`tasks.md:27-28`（4.4 切 tab 确认单测 + 4.5 双 GUI 手动标准：A 确认→B 同步清除、旧 revision 标 `stale`）。
8. **i18n key 清单与文档同步 → 已关闭**：`design.md:32` 决策 10 列出增量 key（`tab.program.kind.*`/`tab.program.hover.*`/`inbox.*`/`notify.program.*`，既有 `tab.status.*` 四键不动）+ 双语断言复用 `link_preview.rs:880` 模式 + 文档同步点（`terminal-compatibility.md:58-65` 与 `:96`、release notes）；硬编码标题模板已消除（`specs/program-status-ux/spec.md:11` 现为“在现有标题后追加 `app:state` 与进度后缀”，复用 25 列截断）；tooltip 新增 key 指向决策 9（ux `:30`）；`tasks.md:19-20`（3.1/3.2/3.3，双语测试 + `rg "9;4.*not implemented" docs` 为空）。
- **F9 附带 → 已关闭**：“daemon 的阻塞读循环 SHALL 直接复用同一解析器”机制表述已移出 spec（`rg` 在 `specs/` 下零命中，仅本 review 初审引文残留），接线语义归 `design.md:26` 决策 4；spec 仅保留可观察行为。

**更新专员遗留三点处置**：① ack 全局回写接受（决策 7 已书面否决本地确认并给出复活理由，Risks 同步多 GUI 覆盖语义）；② 新增 RPC 名（`AcknowledgeProgramStatus`/`ProgramRecordsGet/ProgramRecords`）为规划级命名，实现时可重命名，不阻断 apply；③ `--strict` 超长 warning 豁免接受（`specs/workspace-state/spec.md:7` 单行 Requirement 长句，预期内；`openspec validate` valid、`status` 4/4）。

**门禁结论**：8/8 必改项关闭 + F9 附带关闭 → verdict **通过**，可进 apply（archive 仍待实现与测试关闭 tasks 验收）。

## 备注（非阻断，建议实现时顺手处理）

- spec `app ≤32` 应补字符集（与 `is_app_byte` 对齐），`id` 段规则应注明字节还是字符。
- design 开放问题（`design.md:48`）把徽标/Inbox 入口留到实现时是对的，不扣分。
- tasks 6.2 的 `cargo fmt --all -- --check` 与 `scripts/check-architecture.sh` 门禁引用正确；继续保持“不跑全 workspace 测试”，定向测试即可。
