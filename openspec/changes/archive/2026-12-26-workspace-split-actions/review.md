# Review — workspace-split-actions

- 结论：**通过**
- 日期：2026-12-20
- 评审范围：`proposal.md`、`specs/workspace-state/spec.md`、`design.md`、`tasks.md`
- 核查依据（只读）：`src/features/workspace/view.rs:620-740,847-914`、`src/features/workspace/shell/split.rs:25-190,308-420`、`src/features/workspace/shell/mod.rs:1151-1200`、`src/features/workspace/command_palette.rs:61-75,290-315,440-470`、`src/features/workspace/status.rs:390-430`、`crates/crossh-session/src/workspace.rs:971-1044,1154-1400`、`crates/crossh-session/src/workspace_actor.rs:733-745`、`crates/crossh-session/src/handshake.rs:10`、`locales/{en,zh-CN}.yml:146-152`、`scripts/check-architecture.sh`、`openspec/specs/workspace-state/spec.md`

## Findings（规划阶段已修正，作为实现约束）

### F1（已关闭）：按钮状态不区分轴且双按钮同亮

- 证据：`view.rs:856` 单一 `has_split` 同时驱动两个按钮的 `selected`、图标颜色与关闭文案（`view.rs:867-907`）。
- 关闭方式：spec 明确按钮为动作而非模式开关，删除 `has_split`/selected；`split_model` 只按轴向能力与原因判定（design 决策 4、tasks 2.1/2.3）。

### F2（已关闭）：`toggle_split` 循环批量关闭且忽略 axis

- 证据：`split.rs:348-363` 对除 active 外所有 pane 逐个调用 `send_workspace_op(ClosePane)`，`axis` 在关闭分支未使用；`shell/mod.rs:1151-1177` 每个 op 独立 spawn。
- 关闭方式：spec「关闭当前窗格只关闭一个 pane」与「已有左右分屏时点击向下拆分」要求拆分/关闭分离，删除 `toggle_*`，关闭仅复用 `request_close_pane`（design 决策 1、tasks 3.1）。

### F3（已关闭）：`has_split` 与 tooltip 文案、实际保留侧相反

- 证据：`crates/crossh-session/src/workspace.rs:1003` 新 pane 成为 active；`split.rs:360-361` 保留 active、关闭其余；`view.rs:878/903` 文案为关闭右侧/底部。
- 关闭方式：不再提供“关闭右侧/底部”折叠动作，改为明确的关闭当前窗格命令；关闭焦点规则写入 spec（design 决策 2、tasks 1.2）。

### F4（已关闭）：上限与死 key 丢失

- 证据：旧上限文案仍存在于 `locales/en.yml:146-151`，但 `split_pane` 无上限检查；`workspace.rs:971-1014` 任意次拆分；死 key 无代码引用。
- 关闭方式：domain 增加 `MAX_PANES_PER_TAB = 4`，daemon 在分配 id 前拒绝并返回 `PaneLimit`，协议升 v3；清理死 key 并纳入双语测试（spec 达到四格上限、design 决策 3/6、tasks 1.2/1.3/3.4）。

### F5（已关闭）：几何重复且未扣除 divider

- 证据：`view.rs:252-305` 的 `split_child_sizes` 未扣 `TERMINAL_SPLIT_HANDLE_WIDTH=12`，而 `render_split_divider` 占 12px（`view.rs:379-407`）；`shell/split.rs:40-95`、`projection.rs:355-360` 各自实现 rect/clamp；删除的几何测试曾忽略 handle。
- 关闭方式：spec 规定同一纯算法扣除分隔手柄并铺满父区域；design 决策 2/5 与 tasks 1.1/2.2 收敛到一个 `split_child_rects` 与 `LayoutTree` 查询。

### F6（已关闭）：快捷键与按钮语义分叉且 tooltip 广告同一快捷键

- 证据：`split.rs:308-337` 快捷键始终拆分；`split.rs:339-375` 按钮折叠；`view.rs:882/907` tooltip 均显示同快捷键。
- 关闭方式：spec 要求同一命令在所有入口一致且 tooltip 只展示实际命令快捷键；design 决策 1/6、tasks 3.1/3.2 统一命令并新增 `CloseFocusedPane`。

### F7（已关闭）：能力判断按主区而非活跃 pane，scratch 静默忽略

- 证据：`view.rs:42-47` 仅按整个主区宽高；`split.rs:320-322,349-351` scratch 下静默 return。
- 关闭方式：spec「活跃 pane 空间不足」「临时终端打开时」要求按活跃 pane 实际矩形禁用并说明原因；design 决策 4 定义 `SplitCapability` 原因映射。

### F8（已关闭）：daemon 错误未本地化

- 证据：`shell/mod.rs:1179-1189` 直接展示 `reply.error.message`。
- 关闭方式：design 决策 3、tasks 3.3 把 `PaneLimit` 映射为本地化 toast，新增 key 纳入双语守卫。

## 结论与实现约束

无阻断项。实现时必须逐条落实：不保留 `toggle_*` 与旧 key、不新增兼容别名、daemon 上限先于 id 分配、几何计算含 divider、split_model 零 GPUI、协议版本与文档同步。tasks 中复选框由实现完成后勾选。

## 合并前复核补记（2026-12-20）

- 入口一致性：`split_active_pane` 已复用 `split_model::split_capability`，并共享 `AppShell::available_main_size`；非 Ready 不再发送 op。
- 文档同步：`docs/engineering-notes/session-daemon-protocol.md` 协议版本统一为 v3。
- 几何同源：`directional_neighbor` 接收容器矩形与手柄宽度；`split_child_rects` 夹紧退化手柄并补单测。
- 规划一致性：`proposal.md` Impact 已改为 workspace/layout 单测，不再声称修改 `workspace_actor.rs`。
- tasks 4.3 的状态栏标准/紧凑宽度视觉确认经用户确认标记完成（2026-12-26），本变更全部任务完成，可归档。
