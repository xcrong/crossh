# Design

## Context

当前实现把分屏树的纯布局逻辑拆在 `crossh-session/src/workspace.rs`、`src/features/workspace/shell/split.rs` 与 `view.rs` 三处；GUI 直接按 `leaves().count() > 1` 推导按钮状态，并用循环 `ClosePane` 实现 toggle 关闭。目标是一次收敛到纯布局模块、明确命令与 daemon 强制边界。

## Goals / Non-Goals

**Goals:**
- 一套纯分屏布局代数，daemon 与 GUI 共用查询、几何与焦点规则。
- 底部控件语义与快捷键/命令面板/右键菜单一致。
- pane 上限与协议拒绝由 daemon 强制；UI 仅做前置禁用与原因展示。
- 几何包含 12px 分隔手柄，渲染、拖拽、导航、能力判断同源。

**Non-Goals:**
- 不引入新的通用命令框架或新依赖。
- 不保留旧 toggle 兼容层、旧 locale key 或旧按钮 id 的兼容别名。
- 不改变焦点跟随鼠标、分屏比例持久化与 scratch 终端自身的编辑语义。

## Decisions

1. **拆分与关闭分离。**
   状态栏按钮只执行 `SplitRight` / `SplitDown`，不设 selected。多 pane 时显示 `CloseFocusedPane` 按钮；命令面板与快捷键提供同一命令。关闭操作复用 `request_close_pane`，保留命令运行中确认流程。

2. **纯布局模块 `crossh-session::workspace::layout`。**
   通过只读借用视图 `LayoutTree` 同时服务持久树 `PaneNode` 与快照 `PaneNodeSnapshot`，避免两份查询算法。模块拥有：
   - `MAX_PANES_PER_TAB = 4`、`clamp_split_ratio`；
   - `split_child_rects(rect, axis, ratio, handle)`（先扣 `handle` 再按 ratio 分配）；
   - `pane_rects/pane_rect`、`directional_neighbor`、`focused_split_for_resize`、`split_target`；
   - `remove_leaf` 焦点规则：删 `second` 取 `first` 最后一片叶子，删 `first` 取 `second` 第一片叶子。

3. **Daemon 强制上限与协议演进。**
   `Workspace::split_pane` 在分配新 id 前检查目标 tab 的 pane 数，达到 4 返回 `ApplyResult::rejected(OpErrorKind::PaneLimit)`。`OpErrorKind` 新增 `PaneLimit`，`PROTOCOL_VERSION` 升到 3；沿用 `ensure_daemon` 自动停止不兼容 daemon 并拉起新实例，不做双版本兼容。GUI 在 `handle_mutate_result` 把 `PaneLimit` 映射为本地化错误，其他错误保留原 message。

4. **UI 纯能力模型 `src/features/workspace/split_model.rs`。**
   无 `gpui` 导入。输入布局快照、活跃 pane、轴向、主区宽高与 scratch 可见性，输出：
   - `SplitCapability::{Ready, NoActivePane, PaneLimit, PaneTooSmall, ScratchActive}`；
   - 对应 tooltip key 映射函数；
   - `show_close_pane_button(layout)`。
   `PaneTooSmall` 使用活跃 pane 实际矩形：Row 要求 `rect.w >= 160*2 + 12`，Column 要求 `rect.h >= 80*2 + 12`。常量与 view 共用同一份 split_model 导出。
   `AppShell::available_main_size(window)` 统一主区尺寸，状态栏渲染与快捷键/命令面板的 `split_active_pane` 都调用同一 `split_capability`；非 `Ready` 时不发送 op，并把禁用原因转成本地化 toast（scratch 保持静默）。

5. **几何统一到渲染。**
   `render_pane_node` 用 `split_child_rects` 计算 first/second 像素矩形，first wrapper 使用 first 尺寸，second 接收 second 尺寸；拖拽 `total_px` 使用扣除手柄后的可用轴长，比例语义与布局一致。`split_child_rects` 把手柄夹到容器跨度内，退化尺寸也不越过父区域。`directional_neighbor` 显式接收容器矩形与手柄宽度，焦点导航与渲染用同一参数。删除 `split_child_sizes` 和本地 `Rect/collect_rects/clamp_split_ratio`。

6. **命令入口与文案清理。**
   `crossh-shortcuts` 新增 `CLOSE_PANE`（`cmd-alt-w` / `ctrl-alt-w`）。删除 `toggle_terminal_split/toggle_vertical_split/toggle_split`；命令面板新增 `CloseFocusedPane`，split 命令改名为 `SplitRight/SplitDown`。移除死 key `tooltip.split_terminal*`、`close_split`、`split_terminal_narrow`、`close_vertical_split`、`split_terminal_vertical_full`，新增动作/原因/关闭窗格 key 并纳入双语守卫。

## Risks / Trade-offs

- [Risk] 协议版本升到 3 会停止旧 daemon，旧会话结束 → 既有 `ensure_daemon` 已持久化布局并换新；发布说明注明升级行为。
- [Risk] 4 格上限可能拒绝已有超过 4 格的历史布局继续拆分 → 仅限制新增 split，旧布局仍可加载与关闭 pane。
- [Risk] 状态栏按钮不再显示已有分屏高亮 → 这是有意的动作语义，分屏事实由实际窗格和分隔线表达。
- [Risk] 嵌套布局中活跃 pane 可能很小导致按钮禁用 → 与真实渲染矩形一致，不再出现“按钮可用但拆出不可用窄格”。

## Migration Plan

- `workspace/layout.rs` 新增后把 `PaneNode`/`PaneNodeSnapshot` 的查询与变换实现迁入，`workspace.rs` 只保留模型与 apply/ops。
- 先落 daemon 上限与协议 v3，再改 UI 命令与渲染；同一变更内清理旧 key 与架构脚本检查。
- 验证以 `cargo test -p crossh-session`（含 layout 单测与工作区操作单测）、workspace 相关 lib 测试、`cargo fmt --all -- --check`、`scripts/check-architecture.sh` 为准。

## Open Questions

- 无。
