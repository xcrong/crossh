# Tasks

## 1. 纯布局模块与 daemon 边界

- [x] 1.1 新增 `crates/crossh-session/src/workspace/layout.rs`，迁入 `PaneNode`/`PaneNodeSnapshot` 查询与变换，提供 `LayoutTree`、`Rect`、`split_child_rects`、`pane_rect(s)`、`directional_neighbor`、`focused_split_for_resize`、`split_target`、`clamp_split_ratio` 与 `MAX_PANES_PER_TAB = 4`；`cargo test -p crossh-session` 验证带手柄矩形铺满、嵌套导航与拆分目标。
- [x] 1.2 实现关闭焦点规则（删 `second` 取 `first` 最后叶子，删 `first` 取 `second` 第一叶子）并把 `split_pane` 上限检查放在分配 id 前，返回 `OpErrorKind::PaneLimit` 且不 bump revision；补 workspace 操作单测覆盖 4 格上限与嵌套关闭焦点。
- [x] 1.3 `PROTOCOL_VERSION` 升到 3，更新握手/协议相关文档与注释；确认 `cargo test -p crossh-session` 覆盖协议版本测试。

## 2. UI 纯能力模型与几何

- [x] 2.1 新增零 GPUI 的 `src/features/workspace/split_model.rs`：能力枚举、活跃 pane 实际矩形判定、tooltip key 映射、关闭按钮可见性；表驱动单测覆盖单 pane、嵌套、上限、过小、scratch。
- [x] 2.2 重写 `view.rs` 分屏渲染使用 `split_child_rects` 与 split_model 常量，删除 `split_child_sizes` 与本地几何/clamp；拖拽 `total_px` 使用扣除手柄后的可用轴长。
- [x] 2.3 重写状态栏分栏控件为向右拆分、向下拆分与多 pane 时关闭当前窗格三个动作按钮，禁用时显示原因 tooltip，不再使用 selected 与 `has_split`。
- [x] 2.4 `AppShell::available_main_size` 统一渲染与动作的主区尺寸；`split_active_pane` 复用 `split_capability`，非 Ready 不发送 op 并提示原因。
- [x] 2.5 `directional_neighbor` 接收容器与手柄参数并用于 `move_split_focus`；`split_child_rects` 夹紧退化手柄并补单测。

## 3. 命令入口与清理

- [x] 3.1 删除 `toggle_split` 系列；新增 `CloseFocusedPane` action/处理函数并绑定 `crossh_shortcuts::global::CLOSE_PANE`，接入 `shell_render` 的 `on_action`。
- [x] 3.2 命令面板改名为 `SplitRight`/`SplitDown` 并新增 `CloseFocusedPane`；`crossh-shortcuts` 新增 `CLOSE_PANE` descriptor。
- [x] 3.3 `shell/mod.rs` 将 `OpErrorKind::PaneLimit` 映射为本地化 toast；清理 `projection.rs` 重复 clamp 与 `split.rs` 本地几何测试。
- [x] 3.4 更新 `locales/en.yml` 与 `locales/zh-CN.yml`：新增拆分/关闭/禁用原因 key，删除旧 toggle 与死 key；更新 `status.rs` 双语守卫清单。
- [x] 3.5 `scripts/check-architecture.sh` 增加 `split_model.rs` 禁止 GPUI 导入检查；更新协议工程笔记中的 v3 说明。

## 4. 验证

- [x] 4.1 运行 `cargo test -p crossh-session --lib`、`cargo test -p crossh-shortcuts` 与工作区相关定向测试，确认全部通过。
- [x] 4.2 运行 `cargo fmt --all -- --check` 与 `scripts/check-architecture.sh`，确认无格式与分层违规。
- [x] 4.3 手动验收（需有 GUI 的本地环境）：标准与紧凑状态栏宽度下三个按钮不挤压/不裁切；左右/上下/嵌套分屏按钮状态与 tooltip 原因正确；关闭当前窗格只关一个 pane；快捷键与按钮一致。
