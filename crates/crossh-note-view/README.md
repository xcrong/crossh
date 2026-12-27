# crossh-note-view

职责：GPUI Note Viewer 功能：窗口、列表/搜索/标签、`crossh-editor` 输入态与 Markdown 预览。

边界：

- 只被 `src/bin/crossh-note.rs` 消费；笔记存储层在 `crossh-note`，远端数据经 `crossh-session::data::NoteBackend`，文本编辑语义来自 `crossh-core`。
- 不初始化终端、工作区与设置功能；远端模式只打开 daemon 侧笔记库，不回退本机 `NoteStore`。
- 窗口以 `DataTarget`（本地或绑定名 + 指纹）区分目标：不同目标各自窗口，同目标复用并更新标题；本地/远端/同名重配前后互不串列表、草稿或错误。

模块划分：

- `window.rs` — 窗口状态、脏保护与自动保存、软删与撤销、列表与编辑区渲染、快捷键分发。
- `window/actions.rs` — 后台列表/检索/保存/删除/恢复/置顶/purge 动作与挂起意图状态机（`Select/New/Reload/Close/Delete/Restore/Pin`）：写操作串行，在途期间意图排队、成功才落地，失败/超时保留草稿、脏状态与旧列表；同内容重试复用 `op_id`，读取失败保留旧列表；`recovered_from` 展示洗库备份提示。
- `context_menu.rs` — 编辑区右键菜单的构建与动作分发（平台快捷键文案集中在一张表里）。
- `window/tests.rs` + `window/tests/` — 窗口行为、远端状态机与目标隔离测试。
- `find_panel.rs` — 笔记内查找浮层（面板 UI + 查询输入 + 上下一个匹配）。
  匹配引擎与命中高亮由 `crossh-editor` 的 `TextareaState::search_session` 提供。
- `format.rs` — 纯格式化逻辑（标题截断、相对时间、错误码文案），零 `gpui` 依赖。
- `markdown.rs` — Markdown 预览，直接复用 `crossh_editor::TextView`。

公开入口：`init`、`open_note_window`、`open_note_window_with_backend`、`remote_window_title`。

快速验证：`cargo test -p crossh-note-view`
