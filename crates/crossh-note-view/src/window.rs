//! Note 窗口 — 搜索框走 TextEditingState（与侧栏/Git 同一编辑语义），内容区基于 crossh-editor TextareaState。

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use crossh_core::i18n::text;
use crossh_core::input_handler::{
    editing_mark_text, editing_marked_range, editing_replace, editing_selected_range,
    editing_unmark,
};
use crossh_core::text_editing::{
    EditingKeystroke, TextEditingState, byte_index_for_utf16, handle_text_editing_key, utf16_len,
    utf16_slice,
};
use crossh_editor::Textarea;
use crossh_editor::input::{InputEvent, Rope, TextareaState};
use crossh_note::Note;
#[cfg(test)]
use crossh_note::NoteStore;
use crossh_session::data::{DataTarget, NoteBackend};
use crossh_ui::widgets::ime_caret_bounds;
use crossh_ui::{icons, theme};
use crossh_ui_component::{
    Banner, BannerTone, Button, ButtonSize, ButtonVariant, SplitResizer, TextPointerEvent,
    TextPointerPhase,
    context_menu::{ContextMenuState, render_context_menu},
    filter_text_input, pane_toolbar,
};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, Edges, Entity,
    EntityInputHandler, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement,
    ListSizingBehavior, ParentElement, Pixels, Point, Size, StatefulInteractiveElement, Styled,
    Subscription, TitlebarOptions, UTF16Selection, UniformListScrollHandle, Window, WindowBounds,
    WindowOptions, div, point, px, uniform_list,
};

use actions::{InFlightWrite, ListErrorRetry, PendingAction, ReloadFollowup, RetrySave};

use gpui::prelude::FluentBuilder;

use super::context_menu::NoteMenuAction;
use super::format::{SearchSnippet, format_note_time, note_title, search_snippet};
use super::markdown::render_markdown;
use super::nav::{
    LIST_PANE_DEFAULT_WIDTH, LIST_PANE_MIN_WIDTH, NoteNavMove, clamped_list_width_for_viewport,
    max_list_width_for_viewport, uses_compact_note_layout,
};
#[cfg(test)]
use super::nav::{LIST_PANE_MAX_WIDTH, clamp_list_pane_width};
use super::{
    CloseFind, CloseNoteWindow, DeleteNote, EscapePreview, FindNext, FindPrev, NewNote, SaveNote,
    SelectFirstNote, SelectLastNote, SelectNextNote, SelectPageNextNote, SelectPagePrevNote,
    SelectPrevNote, ToggleFind, TogglePreview,
};

const NOTE_WINDOW_CONTEXT: &str = "NoteWindow";
// 预览正文的阅读宽度上限（px）。约 70 个西文字符，超出则居中留白，
// 避免长行在大窗口里难以扫读。
const PREVIEW_MAX_WIDTH: f32 = 720.;
// 编辑器内容的呼吸空间（px）。走 `set_editor_paddings` 而非外壳 padding，
// 这样行号栏紧贴左边缘，分隔线与文字之间不留多余空档。
pub(super) const EDITOR_PADDING_X: f32 = theme::SPACE_4;
pub(super) const EDITOR_PADDING_Y: f32 = theme::SPACE_3;

/// 指针事件 → `TextEditingState` 的选区运算；搜索框与查找框共用。
/// 与 `crossh-git-view` 内同名函数语义一致（Down/Drag/Up 三态），两处不合并引擎：
/// 单行真相在 `core::text_editing`，本函数只做事件到状态机的薄转发。
/// 返回渲染是否需要刷新。
pub(super) fn apply_pointer_selection(
    state: &mut TextEditingState,
    event: &TextPointerEvent,
) -> bool {
    match event.phase {
        TextPointerPhase::Down => {
            state.pointer_down(event.byte_offset, event.extend, event.click_count)
        }
        TextPointerPhase::Drag => state.pointer_drag(event.byte_offset),
        TextPointerPhase::Up => state.pointer_up(),
    }
}
/// 与 `NoteStore::list` 的排序一致：唯一口径见 `crossh_note::{NOTE_ORDER_BY, note_cmp}`。
/// 就地插入新笔记时要靠它找出与库同样的位置，否则下一次刷新列表顺序会跳一下。
fn note_precedes(a: &Note, b: &Note) -> bool {
    crossh_note::note_cmp(a, b).is_lt()
}
// 搜索防抖时长：输入停止约 200ms 后才查库（与 hover/toast 的 timer 惯例一致）。
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(200);
// 自动保存防抖时长：停止输入约 800ms 后才落库。与搜索同一套「代际 + timer」模式，
// 连续敲键只保留最后一次——每个字符都写一次 SQLite 在 WAL 下每次都带一次 fsync。
const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(800);
// 软删行的保留期（秒）。撤销只保留一层且只在本次会话有效，30 天足够兜住「按错了」，
// 又不至于让按错留下的垃圾永久占库。
const SOFT_DELETE_RETENTION_SECS: i64 = 30 * 86400;
/// 编辑器主题与笔记壳静态对齐（深色 graphite/mint），不随帧变化。
/// 唯一写入点为 `new_uncoupled`（构造时一次）；禁止在 `render` 内每帧重写
/// 10+ 个 `Hsla` 字段，既浪费又违反唯一写入点规范。
fn sync_editor_theme(cx: &mut App) {
    let theme = crossh_editor::theme::Theme::global_mut(cx);
    theme.appearance = crossh_editor::theme::ThemeAppearance::Dark;
    let c = &mut theme.tokens.colors;
    c.background = Hsla::from(theme::canvas());
    c.foreground = Hsla::from(theme::text());
    c.surface = Hsla::from(theme::surface());
    c.surface_foreground = Hsla::from(theme::text());
    c.muted = Hsla::from(theme::surface());
    c.muted_foreground = Hsla::from(theme::muted_text());
    c.border = Hsla::from(theme::border());
    c.accent = Hsla::from(theme::accent());
    c.selection = theme::selection();
    c.primary = Hsla::from(theme::accent());
    c.primary_foreground = Hsla::from(theme::canvas());
}

pub struct NoteWindow {
    // 数据源：本地包装 NoteStore，远端经 DataClient；测试可保留底层库引用做断言。
    backend: Option<NoteBackend>,
    target: DataTarget,
    window_handle: AnyWindowHandle,
    #[cfg(test)]
    pub(super) store: Option<std::sync::Arc<NoteStore>>,
    // 打开/挂载/清理在途：防重复点击重试并发打开同一库。
    open_in_flight: bool,
    // 列表读取代际与写操作版本：丢弃迟到回执，避免旧数据覆盖新编辑/新写入。
    list_generation: u64,
    list_in_flight: bool,
    notes_version: u64,
    // 同一时刻只允许一个在途写操作；期间的意图排队，成功重放、失败丢弃。
    write_in_flight: Option<InFlightWrite>,
    pending_action: Option<PendingAction>,
    pending_reload_followup: Option<ReloadFollowup>,
    // 保存意图重试复用 op_id（同目标同内容），内容或目标变化才换新。
    retry_save: Option<RetrySave>,
    op_seq: u64,
    // open_default / 远端 open 失败时的原因，渲染错误行用。
    store_error: Option<String>,
    // 最近一次 list/search 失败的提示；成功后清空，失败时保留旧列表。
    list_error: Option<String>,
    // 列表错误横幅 Retry 对应的动作（重载 / 重试恢复 / 重试置顶）。
    list_error_retry: ListErrorRetry,
    // 列表顶部的中性提示（成功语气，如"已恢复，可在清空搜索后查看"）。与
    // `list_error` 同机制、不同语气：撤销恢复的笔记可能被搜索过滤掉而不在列表里，
    // 静默读起来就是"撤销没反应"。下次查询成功（`refresh_list`）时清掉。
    list_notice: Option<String>,
    notes: Vec<Note>,
    selected_id: Option<i64>,
    // 编辑器当前载入内容的快照：`(笔记 id, 载入时的正文)`。
    // 判脏的基准不能取自 `notes`：那是**搜索过滤后**的列表，当前笔记被过滤掉后按 id
    // 找不到它，`is_dirty` 就退化成「正文非空即脏」——状态栏误显「未保存」，每敲一个
    // 搜索词防抖到期都白 `update` 一遍同一行。快照与列表无关；`Rope` 的 clone 是 O(1)
    // （共享树节点），留一份基准不复制正文。
    loaded: Option<(i64, Rope)>,
    preview: bool,
    // 删除二次确认：第一次点击只记录目标，第二次才真删。
    pending_delete_id: Option<i64>,
    // 软删后的撤销目标：存储层的 `delete` 只打 `deleted_at`，没有这个入口的话
    // 软删行既不可达也永远不会被回收。只保留一层（新的删除覆盖上一个目标）。
    pending_restore_id: Option<i64>,
    // 搜索防抖代际计数：每次输入变更加一，只有最新一代到期后才 reload。
    search_generation: u64,
    // 自动保存代际计数：与 `search_generation` 同一套防抖写法。
    autosave_generation: u64,
    // 列表字数旁路缓存。渲染时每帧都要显示「N 字」，早前每行都 `chars().count()`
    // 扫一遍正文（单条上限 1 MiB）；改成刷新列表时算一次、渲染只读。
    // 不变量：只有 `refresh_list`（全量）与 `upsert_note_in_place`（单条）写它。
    char_counts: HashMap<i64, usize>,
    // 洗库（损坏库备份重建）后的提示：必须告诉用户旧数据被搬去了哪里，
    // 否则重建后的空列表读起来就是「笔记全没了」。
    recovery_notice: Option<String>,
    // 搜索状态；与侧栏/Git 筛选条同一编辑语义（`TextEditingState` + 共享分发）。
    search_query: TextEditingState,
    search_focus: FocusHandle,
    pub(super) content_state: Entity<TextareaState>,
    list_scroll: UniformListScrollHandle,
    // 列表栏宽度与拖拽态：拖拽期间由 SplitResizer 直接写这两处，渲染时读取。
    list_width: Rc<Cell<f32>>,
    list_dragging: Rc<Cell<bool>>,
    // 紧凑布局（窄于断点）：列表与编辑器二选一全宽，`compact_list_open` 只在
    // 紧凑态有意义；宽布局恒显示列表（见 `render` 里由视口宽刷新）。
    compact_layout: bool,
    compact_list_open: bool,
    window_focus: FocusHandle,
    _content_sub: Subscription,
    pub(super) context_menu: Option<ContextMenuState<NoteMenuAction>>,
    // 最近一次落库失败的原因。落库失败此前只写日志，用户看到的是"保存按钮点了没反应"，
    // 且 is_dirty 永远为真、状态栏永远挂"未保存"。改为记录并渲染在编辑区上方。
    persist_error: Option<String>,
    // 最近一次落库失败的**错误码**（`persist_error` 是给人看的文案）。
    // 关窗时只有 `not_found` 需要特殊处置：目标笔记已在别处被删，草稿无处可存，
    // 拦下关窗只会让用户永远关不掉窗口。
    persist_error_code: Option<String>,
    // 笔记内查找面板。匹配引擎在 `TextareaState.search_session` 里（crossh-editor
    // 提供），行为见 `find_panel.rs`。
    pub(super) find_query: TextEditingState,
    pub(super) find_focus: FocusHandle,
    pub(super) find_open: bool,
}

impl NoteWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 打开失败不再吞掉：后台打开，记下原因由渲染层给出错误行 + 状态栏标题。
        let mut this = Self::new_uncoupled(window, cx);
        this.start_local_open(cx);
        this
    }

    /// 以指定目标与数据后端构造窗口（远端 Note Viewer 或测试传输层）。
    pub fn new_with_backend(
        window: &mut Window,
        backend: NoteBackend,
        target: DataTarget,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new_uncoupled(window, cx);
        this.target = target;
        this.backend = Some(backend);
        this.start_attach_backend(cx);
        this
    }

    /// 关掉洗库提示。备份路径是旧数据唯一的线索：提示从界面上消失后，
    /// 仍要能在日志里找到它，否则用户点掉提示就彻底失了线索。
    fn dismiss_recovery_notice(&mut self, cx: &mut Context<Self>) {
        if let Some(msg) = self.recovery_notice.take() {
            log::warn!("note recovery notice dismissed: {msg}");
        }
        cx.notify();
    }

    /// 测试专用构造：不碰用户真实笔记库。
    ///
    /// [`NoteWindow::new`] 走 `NoteStore::open_default()`，会打开并写入
    /// `~/Library/Application Support/crossh/note.db`。测试并行跑时，多个窗口
    /// 同时读写同一个文件，既有断言就会随机失败（例如手动塞进 `notes` 的 id=1
    /// 被真实库返回的条目顶掉），而且测试本身会污染用户数据。
    ///
    /// 这里返回不带 store 的窗口，由各测试自行填 `notes`。
    #[cfg(test)]
    pub(super) fn new_for_test(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_uncoupled(window, cx)
    }

    /// 测试专用：直接挂一个已打开的临时库（不碰用户真实笔记库）。
    ///
    /// 走与 [`NoteWindow::new`] 相同的打开/清理/列表加载路径，所以洗库提示、
    /// 过期软删清理、列表加载这些真实路径都能被断言到。
    #[cfg(test)]
    pub(super) fn with_store_for_test(
        window: &mut Window,
        cx: &mut Context<Self>,
        store: NoteStore,
    ) -> Self {
        let store = std::sync::Arc::new(store);
        let mut this = Self::new_uncoupled(window, cx);
        this.store = Some(store.clone());
        this.backend = Some(NoteBackend::local_shared(store));
        this.start_attach_backend(cx);
        this
    }

    /// 构造窗口但**不打开笔记库**，各构造入口共用。
    fn new_uncoupled(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 主题静态不变，构造时同步一次即可；本文件无外观切换监听，无需第二写入点。
        sync_editor_theme(cx);
        let search_focus = cx.focus_handle();
        let content_state = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .placeholder(text("note.editor.placeholder"))
                .soft_wrap(true)
                // 行号栏：笔记普遍是多行文本，缺行号时数行号/定位段落很费劲。
                .line_number(true)
                // 笔记内查找（Ctrl/Cmd+F）。匹配引擎与命中高亮由 crossh-editor 提供，
                // 这里只负责浮层面板。
                .searchable(true)
                .replaceable(true);
            // 呼吸空间走编辑器内边距而不是外壳 padding：行号栏会被推到左边距之外，
            // 与分隔线之间不再留空档。右侧留白给滚动条，底部留白让最后一行能滚上来。
            state.set_editor_paddings(Edges {
                left: px(EDITOR_PADDING_X),
                right: px(EDITOR_PADDING_X + 10.),
                top: px(EDITOR_PADDING_Y),
                bottom: px(EDITOR_PADDING_Y),
            });
            state
        });
        let note_entity = cx.entity().downgrade();
        let content_handler = {
            let note_entity = note_entity.clone();
            Rc::new(
                move |_menu: crossh_editor::input::NativeMenu,
                      cap: crossh_editor::input::InputContextMenuCapabilities,
                      pos: Point<Pixels>,
                      _window: &mut Window,
                      cx: &mut App| {
                    if let Some(note) = note_entity.upgrade() {
                        note.update(cx, |this, cx| {
                            this.open_context_menu(pos, cap, cx);
                        });
                    }
                },
            )
        };
        content_state.update(cx, |s, _| s.on_context_menu(content_handler));

        let content_clone = content_state.clone();
        let _content_sub = cx.subscribe(&content_clone, |this: &mut Self, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                // 内容一变就排一次防抖落库：崩溃/断电最多丢 800ms 输入，
                // 而不是整篇草稿等下一个切笔记/⌘S/关窗才落库。
                this.schedule_autosave(cx);
                cx.notify();
            }
        });

        let this = Self {
            backend: None,
            target: DataTarget::Local,
            window_handle: window.window_handle(),
            #[cfg(test)]
            store: None,
            open_in_flight: false,
            list_generation: 0,
            list_in_flight: false,
            notes_version: 0,
            write_in_flight: None,
            pending_action: None,
            pending_reload_followup: None,
            retry_save: None,
            op_seq: 0,
            store_error: None,
            list_error: None,
            list_error_retry: ListErrorRetry::Reload,
            list_notice: None,
            notes: Vec::new(),
            selected_id: None,
            loaded: None,
            preview: false,
            pending_delete_id: None,
            pending_restore_id: None,
            search_generation: 0,
            autosave_generation: 0,
            char_counts: HashMap::new(),
            recovery_notice: None,
            search_query: TextEditingState::new(String::new()),
            search_focus,
            content_state,
            list_scroll: UniformListScrollHandle::default(),
            list_width: Rc::new(Cell::new(LIST_PANE_DEFAULT_WIDTH)),
            list_dragging: Rc::new(Cell::new(false)),
            compact_layout: false,
            compact_list_open: false,
            window_focus: cx.focus_handle(),
            _content_sub,
            context_menu: None,
            persist_error: None,
            persist_error_code: None,
            find_query: TextEditingState::new(String::new()),
            find_focus: cx.focus_handle(),
            find_open: false,
        };
        let content_focus = this.content_state.read(cx).focus_handle(cx).clone();
        cx.defer_in(window, move |_, window, cx| {
            window.focus(&content_focus, cx);
        });
        window.focus(&this.content_state.read(cx).focus_handle(cx), cx);
        this
    }

    /// 记录编辑器当前载入的正文快照（判脏基准），归属当前选中项；无选中则作废。
    /// 取编辑器自己的 `Rope` 而不是把刚传入的字符串再解析一遍：`set_value_simple`
    /// 会做输入归一化，只有编辑器里那份才是用户看到、也是将要落库的内容。
    ///
    /// 正文在这里被整体替换，`empty_content` 横幅解释的是**替换前**那份空白状态，
    /// 必须一并清掉（`apply_persist_result` 只在成功时清）。否则：删空 A → ⌘S 出横幅
    /// → 点 B，`select_note` 的 `persist_if_dirty` 在 A 的空白现场早退（`is_clearing`
    /// 真 → 不清），横幅就挂在了 B 上方。其它错误码不动：它们是真实的写库失败。
    fn snapshot_loaded(&mut self, cx: &App) {
        if self.persist_error_code.as_deref() == Some("empty_content") {
            self.persist_error = None;
            self.persist_error_code = None;
        }
        self.loaded = self
            .selected_id
            .map(|id| (id, self.content_state.read(cx).text().clone()));
    }

    fn is_dirty(&self, cx: &App) -> bool {
        // 借用 `&Rope` 比较：`value()` 每次调用都把整篇正文（单条上限 1 MiB）
        // 物化成新的 `SharedString`，而状态栏每帧要问好几次。`chars()` 逐字符比较
        // 在第一个不同处短路，不需要双方先算长度。
        // 比较用**原文**，trim 只用于判「是否算空」：旧实现 trim 后比较，库里原文
        // 带首尾空白时每次都判脏（恒脏），还会把 Markdown 缩进代码块的首行缩进
        // 当成"没改动"。
        let state = self.content_state.read(cx);
        let text = state.text();
        if let Some(id) = self.selected_id {
            // 主路：与「载入时的正文」比。`notes` 是搜索过滤后的列表，当前笔记被
            // 过滤掉时按 id 找不到它——旧实现就退化成「正文非空即脏」，于是状态栏
            // 误显「未保存」，每敲一个搜索词防抖到期都白 `update` 一遍同一行
            // （`updated_at` 被推高、FTS 重跑、清空搜索后笔记跳到列表顶部）。
            if let Some((loaded_id, loaded)) = &self.loaded
                && *loaded_id == id
            {
                return !text.chars().eq(loaded.chars());
            }
            // 兜底：`loaded` 与 `selected_id` 只成对同步，走到这里就是那条不变量
            // 被破坏了（测试会直接手填 `notes` / `selected_id`，生产路径不该发生）。
            // 这不是合法路径，只是总比把正文当“未保存”或直接 panic 好。
            if let Some(note) = self.notes.iter().find(|n| n.id == id) {
                return !text.chars().eq(note.content.chars());
            }
        }
        !text.chars().all(char::is_whitespace)
    }

    /// 「把一篇已有笔记的正文删空了」：有选中笔记、编辑器全空白、而载入时的正文非空白。
    ///
    /// 这不是「草稿还没写」而是「你正在弄丢一篇已存在的正文」：自动保存会静默跳过
    /// （不写库也不删库），用户却只看到永久的「未保存」+ 灰保存按钮。
    fn is_clearing_existing_note(&self, cx: &App) -> bool {
        let Some(id) = self.selected_id else {
            return false;
        };
        let Some((loaded_id, loaded)) = &self.loaded else {
            return false;
        };
        if *loaded_id != id || loaded.chars().all(char::is_whitespace) {
            return false;
        }
        self.content_state
            .read(cx)
            .text()
            .chars()
            .all(char::is_whitespace)
    }

    fn is_save_disabled(&self, cx: &App) -> bool {
        // 判空也借用 `&Rope`：与 `is_dirty` 同一理由，别为判空物化整篇正文。
        let blank = {
            let state = self.content_state.read(cx);
            state.text().chars().all(char::is_whitespace)
        };
        blank || !self.is_dirty(cx)
    }

    fn status_title(&self, cx: &App) -> String {
        // 笔记库打不开时 notes 为空，在标题处直接给出简化原因。
        if self.store_error.is_some() {
            return text("note.status.no_store");
        }
        if !self.target.is_local() {
            if self.open_in_flight {
                return text("note.remote.connecting");
            }
            if self.list_in_flight && self.notes.is_empty() {
                return text("note.remote.loading");
            }
        }
        if let Some(id) = self.selected_id
            && let Some(note) = self.notes.iter().find(|n| n.id == id)
        {
            return note_title(&note.content, 30);
        }
        if self.is_dirty(cx) {
            return text("note.status.new_note");
        }
        if self.notes.is_empty() {
            return text("note.status.no_notes");
        }
        text("note.status.no_selection")
    }

    /// 第二行：搜索命中片段优先（命中段着色），无片段回落到时间·字数。
    fn note_second_line(snippet: Option<SearchSnippet>, meta: String) -> AnyElement {
        match snippet {
            Some(snippet) => {
                let (before, matched, after) = (
                    snippet.text[..snippet.match_range.start].to_string(),
                    snippet.text[snippet.match_range.clone()].to_string(),
                    snippet.text[snippet.match_range.end..].to_string(),
                );
                let part = |text: String, color: gpui::Rgba, weight: FontWeight| {
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .font_weight(weight)
                        .text_color(color)
                        .child(text)
                };
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .text_xs()
                    .font_family("Lilex")
                    .text_color(theme::faint_text())
                    .when(!before.is_empty(), |row| {
                        row.child(part(before, theme::faint_text(), FontWeight::NORMAL))
                    })
                    .child(part(matched, theme::accent(), FontWeight::SEMIBOLD))
                    .when(!after.is_empty(), |row| {
                        row.child(part(after, theme::faint_text(), FontWeight::NORMAL))
                    })
                    .into_any_element()
            }
            None => div()
                .w_full()
                .truncate()
                .text_xs()
                // 时间/字数用 Lilex 等宽数字对齐，弱化为 faint 与标题的 text 拉开层级。
                .font_family("Lilex")
                .text_color(theme::faint_text())
                .child(meta)
                .into_any_element(),
        }
    }

    /// 置顶按钮：图标着色与 tooltip 随置顶态切换。
    fn pin_button(note_id: i64, pinned: bool, cx: &mut Context<Self>) -> AnyElement {
        Button::new(("pin", note_id as usize))
            .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
            .variant(ButtonVariant::Ghost)
            .icon(
                icons::icon(icons::IconName::Pin, 13.).text_color(if pinned {
                    theme::accent()
                } else {
                    theme::faint_text()
                }),
            )
            .tooltip(if pinned {
                text("note.action.unpin")
            } else {
                text("note.action.pin")
            })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_pin(note_id, cx)))
            .into_any_element()
    }

    /// 列表单行：标题（首行，超长加省略号）+ 第二行小字 + 置顶按钮。
    /// 搜索时第二行换成命中片段（命中 span 着色），否则是更新时间 · 字数——
    /// 只显示标题的话，深正文命中与标题命中长得一样，无法区分。
    /// `uniform_list` 只对可视区调用本方法，故行内必须自带完整 padding/border。
    fn render_note_row(&mut self, note: &Note, cx: &mut Context<Self>) -> AnyElement {
        let is_selected = Some(note.id) == self.selected_id;
        let id = note.id;
        // 置顶态由右侧 Pin 图标（着色+tooltip）表达，标题不再叠 emoji 前缀。
        let title = note_title(&note.content, 30);
        let meta = rust_i18n::t!(
            "note.list.meta",
            time = format_note_time(note.updated_at),
            count = self
                .char_counts
                .get(&note.id)
                .copied()
                .unwrap_or_else(|| note.content.chars().count())
        )
        .to_string();
        let query = self.search_query.value.trim().to_string();
        let snippet = (!query.is_empty())
            .then(|| search_snippet(&note.content, &query))
            .flatten();
        let second_line = Self::note_second_line(snippet, meta);
        let transparent = gpui::Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 0.,
        };

        // 选中态只留左侧 2px accent bar + accent_soft 底（与共享 selectable_row 同构），
        // 不再描一圈完整边框；hover 用 raised，已选行不覆盖 accent_soft。
        let mut row = div()
            .id(("note-item", id as usize))
            .w_full()
            .px(px(theme::SPACE_2))
            .py(px(theme::SPACE_1))
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .rounded(px(theme::RADIUS_SM))
            .bg(if is_selected {
                theme::accent_soft()
            } else {
                transparent
            })
            .border_l_2()
            .border_color(if is_selected {
                theme::accent()
            } else {
                transparent
            })
            .cursor_pointer();
        if !is_selected {
            row = row.hover(|style| style.bg(theme::raised()));
        }
        row.on_click(
            cx.listener(move |this, _, window, cx| this.select_note_focused(id, window, cx)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(theme::SPACE_1))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(title),
                )
                .child(Self::pin_button(id, note.pinned, cx)),
        )
        .child(second_line)
        .into_any_element()
    }

    /// 关闭按钮（横幅共用）：小图标按钮，tooltip 为标签。`debug` 非空时外包一层
    /// div 供测试按选择器点击（Button 本身不带 `debug_selector`）。
    fn banner_dismiss_button(
        id: &'static str,
        debug: Option<&'static str>,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let button = Button::new(id)
            .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
            .variant(ButtonVariant::Ghost)
            .icon(icons::icon(icons::IconName::X, 13.).text_color(theme::muted_text()))
            .tooltip(text("note.action.dismiss"))
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)));
        match debug {
            Some(selector) => div()
                .debug_selector(move || selector.into())
                .flex_shrink_0()
                .child(button)
                .into_any_element(),
            None => button.into_any_element(),
        }
    }

    /// 列表顶部横幅：库错误 / 查询失败 / 中性提示 / 洗库提示，按此顺序堆叠。
    /// 统一走共享 `Banner`：错误用 Danger 带重试，中性/洗库用 Warning 可关闭；
    /// 此前四处近乎复制的 tinted div 只有关闭入口不一致（仅洗库可关）。
    fn render_list_banners(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut banners: Vec<AnyElement> = Vec::new();
        if let Some(e) = self.store_error.clone() {
            banners.push(
                Banner::new("note-store-error")
                    .tone(BannerTone::Danger)
                    .icon(icons::icon(icons::IconName::CircleX, 14.).text_color(theme::danger()))
                    .title(e)
                    .action(
                        Button::new("note-store-retry")
                            .size(ButtonSize::Small)
                            .variant(ButtonVariant::Secondary)
                            .label(text("note.action.retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.retry_open_store(cx))),
                    )
                    .into_any_element(),
            );
        }
        if let Some(e) = self.list_error.clone() {
            banners.push(
                Banner::new("note-list-error")
                    .tone(BannerTone::Danger)
                    .icon(icons::icon(icons::IconName::CircleX, 14.).text_color(theme::danger()))
                    .title(e)
                    .action(
                        Button::new("note-list-retry")
                            .size(ButtonSize::Small)
                            .variant(ButtonVariant::Secondary)
                            .label(text("note.action.retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.retry_list_error(cx))),
                    )
                    .action(Self::banner_dismiss_button(
                        "note-list-error-dismiss",
                        None,
                        cx,
                        |this, cx| {
                            this.list_error = None;
                            this.list_error_retry = ListErrorRetry::Reload;
                            cx.notify();
                        },
                    ))
                    .into_any_element(),
            );
        }
        // 中性提示（如撤销恢复被搜索挡住）：操作已生效，只是当前视图看不到，给关闭即可。
        if let Some(msg) = self.list_notice.clone() {
            banners.push(
                div()
                    .debug_selector(|| "note-list-notice".into())
                    .w_full()
                    .flex_shrink_0()
                    .child(
                        Banner::new("note-list-notice")
                            .tone(BannerTone::Warning)
                            .icon(
                                icons::icon(icons::IconName::ShieldAlert, 14.)
                                    .text_color(theme::warning()),
                            )
                            .title(msg)
                            .action(Self::banner_dismiss_button(
                                "note-list-notice-dismiss",
                                None,
                                cx,
                                |this, cx| {
                                    this.list_notice = None;
                                    cx.notify();
                                },
                            ))
                            .into_any_element(),
                    )
                    .into_any_element(),
            );
        }
        // 洗库提示：旧数据已搬去备份文件，可关闭；关掉后备份路径已写进日志。
        if let Some(msg) = self.recovery_notice.clone() {
            banners.push(
                div()
                    .debug_selector(|| "note-recovery-notice".into())
                    .w_full()
                    .flex_shrink_0()
                    .child(
                        Banner::new("note-recovery-notice")
                            .tone(BannerTone::Warning)
                            .icon(
                                icons::icon(icons::IconName::ShieldAlert, 14.)
                                    .text_color(theme::warning()),
                            )
                            .title(msg)
                            .action(Self::banner_dismiss_button(
                                "note-recovery-dismiss",
                                Some("note-recovery-dismiss"),
                                cx,
                                |this, cx| this.dismiss_recovery_notice(cx),
                            ))
                            .into_any_element(),
                    )
                    .into_any_element(),
            );
        }
        banners
    }

    /// 列表主体：空态占位或虚拟列表。
    fn render_list_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // 空列表占位：区分“无笔记”与“搜索无匹配”，保持 260px 列宽不溢出。
        let is_searching = !self.search_query.value.trim().is_empty();
        let empty_hint = if is_searching {
            text("note.list.no_matches")
        } else {
            text("note.list.empty")
        };
        if self.notes.is_empty() {
            div()
                .id("note-list-empty")
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(theme::SPACE_2))
                .p(px(theme::SPACE_4))
                .child(
                    icons::icon(
                        if is_searching {
                            icons::IconName::Search
                        } else {
                            icons::IconName::FileText
                        },
                        20.,
                    )
                    .text_color(theme::muted_text()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(theme::faint_text())
                        .child(empty_hint),
                )
                .into_any_element()
        } else {
            // 虚拟列表：只渲染可视区的行。旧实现 `.children(notes.iter().map(..))`
            // 全量渲染，几百条笔记就是几百个 div，每次按键都重绘。
            // processor 内按索引取单行：早前在 render 与闭包外各 clone 一份 `notes`，
            // 也就是**每帧把全部笔记正文拷两遍**（单条上限 1 MiB），现在只拷可视行。
            let count = self.notes.len();
            uniform_list(
                "note-list",
                count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    range
                        .filter_map(|ix| {
                            // 用 `get`：列表长度与本帧传入的 count 理应一致，
                            // 但两者之间若有一帧错位，宁可少画一行也不能 panic。
                            let note = this.notes.get(ix)?.clone();
                            Some(this.render_note_row(&note, cx))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.list_scroll)
            .flex_1()
            .min_h_0()
            .with_sizing_behavior(ListSizingBehavior::Auto)
            .into_any_element()
        }
    }

    /// 左侧列表栏：搜索条 + 顶部横幅 + 列表本体 + 可拖拽分隔条。
    /// 宽度按当前视口钳制（`viewport − 编辑器最小宽`），窄窗拖宽也不会挤裁编辑器。
    fn render_note_list_pane(&mut self, viewport_width: f32, cx: &mut Context<Self>) -> AnyElement {
        let banners = self.render_list_banners(cx);
        let body = self.render_list_body(cx);
        // 搜索条收敛到 40px 工具栏（pane_toolbar 与标签条同高、hairline 下边）：
        // 输入框本身仍走共享 filter_text_input（聚焦 accent 边 + elevation_low 已内置）。
        let search = pane_toolbar().child(
            filter_text_input(
                "note-search",
                self.search_focus.clone(),
                self.search_query.value.clone(),
                text("note.list.search_placeholder"),
                self.search_query.ime_marked_text.clone(),
                self.search_query.selection(),
                self.search_query.cursor,
            )
            .entity(cx.entity())
            .on_key_down(cx.listener(Self::handle_search_key))
            .on_pointer_select(cx.listener(Self::handle_search_pointer)),
        );
        // 列表栏宽度可拖拽（SplitResizer 直接写 list_width，拖拽中每次鼠标移动重绘）。
        let list_width = clamped_list_width_for_viewport(self.list_width.get(), viewport_width);
        let resizer = SplitResizer::new(
            "note-list-resize",
            self.list_dragging.clone(),
            self.list_width.clone(),
        )
        .min_width(LIST_PANE_MIN_WIDTH)
        .max_width(max_list_width_for_viewport(viewport_width));
        div()
            .relative()
            .w(px(list_width))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::surface())
            .child(search)
            .children(banners)
            .child(body)
            .child(resizer)
            .into_any_element()
    }

    /// 右侧栏：Markdown 预览或编辑区（含落库失败横幅）。
    fn render_note_right_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.preview {
            // 预览渲染需要 owned String（渲染器拿 &str）：从 Rope 直接物化一次，
            // 不经 `value()` 中间再拷一遍。
            let md = self.content_state.read(cx).text().to_string();
            div()
                .id("note-preview")
                .flex_1()
                .min_h_0()
                .h_full()
                .min_w(px(320.))
                .bg(theme::canvas())
                .text_color(theme::text())
                .overflow_y_scroll()
                // 正文按阅读宽度收窄并居中：满宽长行在 900px 窗口里难以阅读，
                // 代码块也不再撑破容器。外层滚动，TextView 自身不滚动。
                // 左右留白与编辑模式（`EDITOR_PADDING_X`）保持一致，
                // 免得切换预览/编辑时正文左右跳动。
                .child(
                    div()
                        .w_full()
                        .max_w(px(PREVIEW_MAX_WIDTH))
                        .mx_auto()
                        .px(px(EDITOR_PADDING_X))
                        .py(px(theme::SPACE_4))
                        .child(render_markdown(&md)),
                )
                .into_any_element()
        } else {
            // 落库失败横幅：贴在编辑区上方。用户此前只能看到"保存没反应"+ 永久亮着的
            // "未保存"，无从判断是磁盘满、库损坏还是别的。
            let persist_banner: Option<AnyElement> = self.persist_error.clone().map(|e| {
                Banner::new("note-persist-error")
                    .tone(BannerTone::Danger)
                    .icon(icons::icon(icons::IconName::CircleX, 14.).text_color(theme::danger()))
                    .title(e)
                    .action(
                        Button::new("note-persist-retry")
                            .size(ButtonSize::Small)
                            .variant(ButtonVariant::Secondary)
                            .label(text("note.action.retry"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_current(window, cx)),
                            ),
                    )
                    .action(Self::banner_dismiss_button(
                        "note-persist-dismiss",
                        None,
                        cx,
                        |this, cx| {
                            this.persist_error = None;
                            this.persist_error_code = None;
                            cx.notify();
                        },
                    ))
                    .into_any_element()
            });
            // 编辑区铺满整个右栏：原先在外面套 `p_2` + 边框 + 圆角做成"卡片"，
            // 于是分隔线与列表之间空出 8px，还多出一圈与左侧列表冲突的圆角框。
            // 呼吸空间改由 `TextareaState::set_editor_paddings` 提供（见 `new`），
            // 它会把 padding 计入滚动条几何，滚动到底不会切掉最后一行。
            div()
                .flex_1()
                .min_h_0()
                .h_full()
                .min_w(px(320.))
                .flex()
                .flex_col()
                .overflow_hidden()
                .bg(theme::canvas())
                .text_color(theme::text())
                .children(persist_banner)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .h_full()
                        .w_full()
                        .overflow_hidden()
                        .bg(theme::canvas())
                        .text_color(theme::text())
                        .child(Textarea::new(&self.content_state)),
                )
                .into_any_element()
        }
    }

    /// 根节点上的窗口级 action 绑定；顺序即分发顺序，勿随意调整。
    fn configure_note_root(root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        root.on_action(
            cx.listener(|this, _: &CloseNoteWindow, window, cx| this.request_close(window, cx)),
        )
        .on_action(cx.listener(|this, _: &NewNote, window, cx| this.new_note(window, cx)))
        .on_action(cx.listener(|this, _: &SaveNote, window, cx| this.save_current(window, cx)))
        .on_action(
            cx.listener(|this, _: &TogglePreview, window, cx| this.toggle_preview(window, cx)),
        )
        // Escape：先关右键菜单，再退预览，最后兜底走脏检查关窗（见 `on_escape`）。
        .on_action(cx.listener(|this, _: &EscapePreview, window, cx| this.on_escape(window, cx)))
        .on_action(cx.listener(|this, _: &DeleteNote, window, cx| this.delete_current(window, cx)))
        // 列表键盘导航：Up/ctrl-p 上一条，Down/ctrl-n 下一条（复用脏保护）。
        .on_action(
            cx.listener(|this, _: &SelectNextNote, window, cx| this.move_selection(1, window, cx)),
        )
        .on_action(
            cx.listener(|this, _: &SelectPrevNote, window, cx| this.move_selection(-1, window, cx)),
        )
        .on_action(cx.listener(|this, _: &SelectPageNextNote, window, cx| {
            this.move_selection_by(NoteNavMove::PageDown, window, cx)
        }))
        .on_action(cx.listener(|this, _: &SelectPagePrevNote, window, cx| {
            this.move_selection_by(NoteNavMove::PageUp, window, cx)
        }))
        .on_action(cx.listener(|this, _: &SelectFirstNote, window, cx| {
            this.move_selection_by(NoteNavMove::Home, window, cx)
        }))
        .on_action(cx.listener(|this, _: &SelectLastNote, window, cx| {
            this.move_selection_by(NoteNavMove::End, window, cx)
        }))
        .key_context(NOTE_WINDOW_CONTEXT)
        .on_action(cx.listener(|this, _: &ToggleFind, window, cx| this.toggle_find(window, cx)))
        .on_action(cx.listener(|this, _: &FindNext, _, cx| this.find_next(cx)))
        .on_action(cx.listener(|this, _: &FindPrev, _, cx| this.find_prev(cx)))
        .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
    }
}

impl EntityInputHandler for NoteWindow {
    // 搜索框与查找框共用窗口级 IME 入口：按焦点分发到各自的 TextEditingState。
    // 搜索聚焦走 search_query，查找聚焦走 find_query；两者都没聚焦才返回 None。
    // 顺序固定为搜索优先：两框不会同时聚焦，搜索在前只是保持旧行为不变。
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.search_focus.is_focused(window) {
            return Some(utf16_slice(&self.search_query.value, range));
        }
        if self.find_focus.is_focused(window) {
            return Some(utf16_slice(&self.find_query.value, range));
        }
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.search_focus.is_focused(window) {
            let selection = editing_selected_range(&self.search_query);
            return Some(UTF16Selection {
                range: selection.range,
                reversed: selection.reversed,
            });
        }
        if self.find_focus.is_focused(window) {
            let selection = editing_selected_range(&self.find_query);
            return Some(UTF16Selection {
                range: selection.range,
                reversed: selection.reversed,
            });
        }
        None
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        if self.search_focus.is_focused(window) {
            return editing_marked_range(&self.search_query);
        }
        if self.find_focus.is_focused(window) {
            return editing_marked_range(&self.find_query);
        }
        None
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_focus.is_focused(window) {
            editing_unmark(&mut self.search_query);
            self.on_search_changed(cx);
        } else if self.find_focus.is_focused(window) {
            // 查找分支只重跑匹配，不走搜索防抖查库，两边不混写。
            editing_unmark(&mut self.find_query);
            self.apply_find_query(cx);
        }
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_focus.is_focused(window) {
            editing_replace(&mut self.search_query, replacement_range, text);
            self.on_search_changed(cx);
        } else if self.find_focus.is_focused(window) {
            editing_replace(&mut self.find_query, replacement_range, text);
            self.apply_find_query(cx);
        } else {
            return;
        }
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_focus.is_focused(window) {
            editing_mark_text(&mut self.search_query, new_text);
            self.on_search_changed(cx);
        } else if self.find_focus.is_focused(window) {
            editing_mark_text(&mut self.find_query, new_text);
            self.apply_find_query(cx);
        } else {
            return;
        }
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // 候选窗跟随各自输入框的光标：取对应 query 的前缀算 caret 位置。
        let prefix: &str = if self.search_focus.is_focused(window) {
            let cursor = byte_index_for_utf16(&self.search_query.value, range.start);
            &self.search_query.value[..cursor]
        } else if self.find_focus.is_focused(window) {
            let cursor = byte_index_for_utf16(&self.find_query.value, range.start);
            &self.find_query.value[..cursor]
        } else {
            return None;
        };
        Some(ime_caret_bounds(
            window,
            element_bounds,
            prefix,
            px(12.),
            px(30.),
            px(0.),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn text_length_utf16(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        if self.search_focus.is_focused(window) {
            return Some(utf16_len(&self.search_query.value));
        }
        if self.find_focus.is_focused(window) {
            return Some(utf16_len(&self.find_query.value));
        }
        None
    }
}

impl Focusable for NoteWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.window_focus.clone()
    }
}

impl gpui::Render for NoteWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 主题已在 new_uncoupled 同步（静态深色固定），render 内不再每帧重写全局主题。
        // 紧凑断点按实际视口宽刷新（与 Git 视图同法）：窄于断点时列表与编辑器
        // 二选一全宽——列表收起时编辑器占整宽，展开时只显示列表、选中即收起。
        let viewport_width: f32 = window.viewport_size().width.into();
        self.compact_layout = uses_compact_note_layout(viewport_width);
        let editor_visible = !self.compact_layout || !self.compact_list_open;

        let mut body = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_row()
            .overflow_hidden();
        // 只构建实际显示的一侧：隐藏侧的列表/编辑区渲染纯属浪费。
        if self.compact_layout {
            body = if editor_visible {
                body.child(self.render_note_right_pane(cx))
            } else {
                body.child(self.render_note_list_pane(viewport_width, cx))
            };
        } else {
            body = body
                .child(self.render_note_list_pane(viewport_width, cx))
                .child(self.render_note_right_pane(cx));
        }

        let linux_titlebar =
            crossh_ui::linux_titlebar::render_linux_titlebar(window, cx, text("note.title").into());

        // 查找面板浮在编辑区之上（预览模式下无意义、编辑器不可见时也不挂）。
        let find_panel: Option<AnyElement> = (self.find_open && !self.preview && editor_visible)
            .then(|| self.render_find_panel(window, cx));

        let context_menu = self.context_menu.clone();
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::canvas())
            .text_color(theme::text())
            .track_focus(&self.window_focus);
        let mut root = Self::configure_note_root(root, cx)
            .children(linux_titlebar)
            .child(body)
            .children(find_panel)
            .child(self.render_status_bar(window, cx));

        if let Some(menu) = context_menu {
            root = root.child(render_context_menu(
                &menu,
                point(px(0.), px(0.)),
                window,
                cx,
                |this: &mut Self, action: NoteMenuAction, window, cx| {
                    this.handle_context_menu_action(action, window, cx)
                },
                |this: &mut Self, cx| this.close_context_menu(cx),
            ));
        }

        crossh_ui::client_decorations::client_side_decorations(root, window, cx)
    }
}

pub fn open_note_window(cx: &mut App) {
    let title = text("note.title");
    if let Some(window) = find_note_window(cx, &DataTarget::Local) {
        let _ = window.update(cx, |note, window, cx| {
            window.set_window_title(title.as_ref());
            window.activate_window();
            window.focus(&note.content_state.read(cx).focus_handle(cx), cx);
        });
        return;
    }
    if cx.windows().is_empty() {
        create_note_window(cx, None, title);
    } else {
        cx.defer(move |cx| create_note_window(cx, None, title));
    }
}

/// 打开或聚焦指定目标的 Note 窗口：目标身份（绑定名 + 指纹）不同绝不复用已有窗口。
pub fn open_note_window_with_backend(
    cx: &mut App,
    backend: NoteBackend,
    target: DataTarget,
    title: String,
) {
    if let Some(window) = find_note_window(cx, &target) {
        let _ = window.update(cx, |note, window, cx| {
            window.set_window_title(&title);
            window.activate_window();
            window.focus(&note.content_state.read(cx).focus_handle(cx), cx);
        });
        return;
    }
    let creation = Some((backend, target));
    if cx.windows().is_empty() {
        create_note_window_with_backend(cx, creation, title);
    } else {
        cx.defer(move |cx| create_note_window_with_backend(cx, creation, title));
    }
}

fn find_note_window(cx: &mut App, target: &DataTarget) -> Option<gpui::WindowHandle<NoteWindow>> {
    for handle in cx.windows() {
        if let Some(window) = handle.downcast::<NoteWindow>() {
            let matches = window
                .read_with(cx, |note, _| &note.target == target)
                .unwrap_or(false);
            if matches {
                return Some(window);
            }
        }
    }
    None
}

fn create_note_window(cx: &mut App, creation: Option<(NoteBackend, DataTarget)>, title: String) {
    create_note_window_with_backend(cx, creation, title);
}

fn create_note_window_with_backend(
    cx: &mut App,
    creation: Option<(NoteBackend, DataTarget)>,
    title: String,
) {
    let bounds = Bounds::centered(
        None,
        Size {
            width: px(900.),
            height: px(600.),
        },
        cx,
    );
    let opening = cx.open_window(
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(Size {
                width: px(640.),
                height: px(400.),
            }),
            ..Default::default()
        },
        move |window, cx| {
            let note = cx.new(|cx| match creation {
                Some((backend, target)) => {
                    NoteWindow::new_with_backend(window, backend, target, cx)
                }
                None => NoteWindow::new(window, cx),
            });
            // 系统标题栏关闭按钮也走脏草稿/在途写检查，不能绕过 `request_close`。
            let weak = note.downgrade();
            window.on_window_should_close(cx, move |_window, cx| {
                weak.update(cx, |this, cx| this.should_close_window(cx))
                    .unwrap_or(true)
            });
            note
        },
    );
    cx.spawn(async move |cx| {
        let handle = match opening.await {
            Ok(handle) => handle,
            // 无显示或系统资源不足时 open_window 会失败：不应 panic。
            Err(error) => {
                log::error!("打开 Note 窗口失败: {error}");
                return;
            }
        };
        let _ = handle.update(cx, |note, window, cx| {
            window.focus(&note.content_state.read(cx).focus_handle(cx), cx);
        });
        cx.update(|cx| cx.activate(true));
    })
    .detach();
}

mod actions;
mod status_bar;

#[cfg(test)]
mod tests;
