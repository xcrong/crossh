# Proposal

## Why

底部分栏按钮把“拆分”“关闭所有其它 pane”“已有分屏状态”混成一套 toggle 语义：

- 两个按钮都只按 `leaves().count() > 1` 判断选中与 tooltip，左右分屏会让上下按钮同时高亮并显示“关闭底部终端”（`src/features/workspace/view.rs:856-907`）。
- 点击任一按钮会向 daemon 连续发送多个 `ClosePane`，把除活跃 pane 外的所有 pane 全部关闭，`axis` 参数在关闭分支完全未使用（`src/features/workspace/shell/split.rs:348-375`）。
- 快捷键走“始终在活跃 pane 上继续拆分”，按钮走“折叠全部”，同一 tooltip 却展示同一个快捷键（`split.rs:308-337`、`view.rs:876-883`）。
- 旧版按轴状态、最多 4 格限制与窄窗口原因在迁移到递归布局后丢失，`tooltip.split_terminal_narrow` / `split_terminal_vertical_full` 成为死 key。
- 分屏几何在 `view.rs`、`shell/split.rs`、`projection.rs` 多处各写一份，且渲染子尺寸未扣除 12px divider，实际终端矩形与传入尺寸不一致（`view.rs:252-305`、`view.rs:379-407`）。

这不是单个按钮的样式问题，而是分屏命令契约、布局几何与 daemon 边界不统一。

## What Changes

- 底部两个分栏按钮改为明确动作：向右拆分、向下拆分；不再有 selected toggle 状态。多 pane 时额外显示“关闭当前窗格”按钮。
- 新增 `CloseFocusedPane` 命令（快捷键、命令面板、状态栏按钮共享），始终只关闭活跃 pane，并复用现有运行中命令确认流程。
- 在 `crossh-session` 抽出纯布局模块：递归分屏树查询、方向导航、拆分/关闭变换、带 divider 的矩形计算统一为一份实现；关闭焦点规则固定为兄弟子树靠近分隔线的叶子。
- Daemon 在 `SplitPane` 上强制 `MAX_PANES_PER_TAB = 4`，拒绝时返回 `OpErrorKind::PaneLimit`；协议版本升到 v3。
- GUI 新增零 GPUI 的 `split_model`，按活跃 pane 实际矩形与上限计算能力与禁用原因；视图、命令面板、快捷键共用同一结果。
- 渲染、拖拽比例、终端子尺寸、方向导航和能力判断统一使用同一份带 divider 的几何。
- 清理旧 toggle 文案与死 locale key，补齐新动作与禁用原因的中英文文案。

## Capabilities

### Modified Capabilities

- `workspace-state`: 分屏动作语义、单 tab pane 上限、关闭焦点、错误码与布局几何可观察行为明确化。

## Impact

- 代码：`crates/crossh-session/src/workspace.rs` 单测与新增 `workspace/layout.rs` 单测；`crates/crossh-shortcuts`；`src/features/workspace/split_model.rs`、`view.rs`、`projection.rs`、`shell/{split,mod,shell_render,tabs}.rs`、`command_palette.rs`、`status.rs`；`locales/{en,zh-CN}.yml`；`scripts/check-architecture.sh`；协议/架构相关文档。
- 协议：新增 `OpErrorKind::PaneLimit`，`PROTOCOL_VERSION` 2 → 3；旧 daemon 由既有 `ensure_daemon` 路径停止并换新，无兼容分支。
- 用户可见行为：底部分栏按钮不再折叠全部 pane；可用快捷键或状态栏关闭按钮单独关闭当前 pane。每个标签最多 4 个 pane。
