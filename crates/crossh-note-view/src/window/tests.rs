//! `NoteWindow` 的行为测试。
//!
//! 从 `window.rs` 移出：`scripts/check-architecture.sh` 限制单文件 2000 行，
//! 窗口逻辑本身已接近上限，测试不再占正文预算。`use super::*` 仍能拿到
//! `window` 模块的私有项（`NoteWindow` 的字段、`clamp_list_pane_width` 等）。

use super::*;
use crate::test_support::expected;
use crossh_note::Note;
use crossh_ui::widgets::text_width;
use gpui::{
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, TestAppContext,
    VisualTestContext, point, px,
};

/// 查找动作会走到编辑器的命中/高亮渲染，那条路径读 `GlobalState`。
/// `NoteWindow::new` 不初始化它（生产路径由 `crossh_editor::init` 负责），
/// 所以凡是触发查找面板的测试都要先补上，否则 panic。
fn init_editor_state(cx: &mut TestAppContext) {
    cx.update(crossh_editor::init);
}

#[gpui::test]
fn note_window_historic_note_loads_in_edit_state(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            let historic = Note {
                id: 1,
                content: "hello 历史笔记".to_string(),
                pinned: false,
                created_at: 0,
                updated_at: 0,
            };
            note_window.notes = vec![historic.clone()];
            note_window.select_note_focused(historic.id, window, cx);
            assert_eq!(note_window.notes.len(), 1);
            assert_eq!(note_window.selected_id, Some(historic.id));
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "hello 历史笔记"
            );
            assert!(!note_window.preview);
            assert!(
                note_window
                    .content_state
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            note_window.content_state.update(cx, |state, cx| {
                state.set_value_simple("hello 历史笔记 modified", cx);
            });
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "hello 历史笔记 modified"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_window_select_via_list_focuses_content(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            let n1 = Note {
                id: 1,
                content: "first".to_string(),
                pinned: false,
                created_at: 0,
                updated_at: 0,
            };
            let n2 = Note {
                id: 2,
                content: "second".to_string(),
                pinned: false,
                created_at: 0,
                updated_at: 1,
            };
            note_window.notes = vec![n2.clone(), n1.clone()];
            note_window.selected_id = Some(n2.id);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple(n2.content.clone(), cx));
            note_window.select_note_focused(n1.id, window, cx);
            assert_eq!(note_window.selected_id, Some(n1.id));
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "first"
            );
            assert!(
                note_window
                    .content_state
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert!(!note_window.preview);
        })
        .unwrap();
}

#[gpui::test]
fn note_status_dirty_and_save_disabled(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            note_window.notes = Vec::new();
            note_window.selected_id = None;
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("", cx));
            assert!(!note_window.is_dirty(cx));
            assert!(note_window.is_save_disabled(cx));
            assert_eq!(
                note_window.status_title(cx),
                expected("note.status.no_notes")
            );
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("hello", cx));
            assert!(note_window.is_dirty(cx));
            assert!(!note_window.is_save_disabled(cx));
            assert_eq!(
                note_window.status_title(cx),
                expected("note.status.new_note")
            );
            let note = Note {
                id: 1,
                content: "hello".to_string(),
                pinned: false,
                created_at: 0,
                updated_at: 0,
            };
            note_window.notes = vec![note.clone()];
            note_window.selected_id = Some(note.id);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple(note.content.clone(), cx));
            assert!(!note_window.is_dirty(cx));
            assert!(note_window.is_save_disabled(cx));
            assert_eq!(note_window.status_title(cx), "hello");
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("hello world", cx));
            assert!(note_window.is_dirty(cx));
            assert!(!note_window.is_save_disabled(cx));
        })
        .unwrap();
}

#[gpui::test]
fn note_status_title_fallbacks(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            note_window.notes = vec![Note {
                id: 1,
                content: "".to_string(),
                pinned: false,
                created_at: 0,
                updated_at: 0,
            }];
            note_window.selected_id = None;
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("", cx));
            assert_eq!(
                note_window.status_title(cx),
                expected("note.status.no_selection")
            );
        })
        .unwrap();
}

fn sample_note(id: i64, content: &str) -> Note {
    Note {
        id,
        content: content.to_string(),
        pinned: false,
        created_at: 0,
        updated_at: 0,
    }
}

#[gpui::test]
fn note_dirty_switch_without_store_keeps_moving(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            // 无库时无法落库但不阻塞切换（确定性路径，不碰真实笔记库）。
            let n1 = sample_note(1, "first");
            let n2 = sample_note(2, "second");
            note_window.notes = vec![n1.clone(), n2.clone()];
            note_window.selected_id = Some(n1.id);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple(n1.content.clone(), cx));
            // 脏编辑后切换：直接切到 n2，不丢 dirty（无库则放行）。
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("first 草稿", cx));
            assert!(note_window.is_dirty(cx));
            note_window.select_note(n2.id, cx);
            assert_eq!(note_window.selected_id, Some(n2.id));
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "second"
            );
            // 同一条重复点击不折腾编辑器。
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("second 草稿", cx));
            note_window.select_note(n2.id, cx);
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "second 草稿"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_delete_requires_second_confirm(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            let n1 = sample_note(1, "first");
            let n2 = sample_note(2, "second");
            note_window.notes = vec![n1.clone(), n2.clone()];
            note_window.selected_id = Some(n1.id);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple(n1.content.clone(), cx));
            // 第一次：只标记，不删除。
            note_window.delete_current(window, cx);
            assert_eq!(note_window.selected_id, Some(n1.id));
            assert_eq!(note_window.pending_delete_id, Some(n1.id));
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "first"
            );
            // 第二次：真删。库中 n1 已不在（此处手动模拟库侧删除），
            // reload 后自动选中剩余第一条 n2。
            note_window.notes = vec![n2.clone()];
            note_window.delete_current(window, cx);
            assert_eq!(note_window.pending_delete_id, None);
            assert_eq!(note_window.selected_id, Some(n2.id));
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "second"
            );
            // 空库时真删：选中清空、编辑器清空。
            note_window.delete_current(window, cx);
            assert_eq!(note_window.pending_delete_id, Some(n2.id));
            note_window.notes = Vec::new();
            note_window.delete_current(window, cx);
            assert_eq!(note_window.selected_id, None);
            assert_eq!(note_window.pending_delete_id, None);
            assert_eq!(note_window.content_state.read(cx).value().to_string(), "");
        })
        .unwrap();
}

#[gpui::test]
fn note_move_selection_clamps_and_focuses(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            let n1 = sample_note(1, "first");
            let n2 = sample_note(2, "second");
            note_window.notes = vec![n1.clone(), n2.clone()];
            note_window.selected_id = None;
            note_window.move_selection(1, window, cx);
            assert_eq!(note_window.selected_id, Some(n1.id));
            note_window.move_selection(1, window, cx);
            assert_eq!(note_window.selected_id, Some(n2.id));
            // 越界钳制：已在末尾则不动。
            note_window.move_selection(1, window, cx);
            assert_eq!(note_window.selected_id, Some(n2.id));
            note_window.move_selection(-1, window, cx);
            assert_eq!(note_window.selected_id, Some(n1.id));
            // 越界钳制：已在开头则不动。
            note_window.move_selection(-1, window, cx);
            assert_eq!(note_window.selected_id, Some(n1.id));
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "first"
            );
            assert!(
                note_window
                    .content_state
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            // 空列表直接忽略，不 panic。
            note_window.notes = Vec::new();
            note_window.selected_id = None;
            note_window.move_selection(1, window, cx);
            assert_eq!(note_window.selected_id, None);
        })
        .unwrap();
}

#[gpui::test]
fn note_move_selection_by_pages_home_end(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            note_window.notes = (1..=25)
                .map(|id| sample_note(id, &format!("note-{id}")))
                .collect();
            note_window.selected_id = Some(1);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("note-1", cx));
            // PageDown 一步 10 行（nav::PAGE_STEP），End/Home 跳首尾，均钳制在列表内。
            note_window.move_selection_by(NoteNavMove::PageDown, window, cx);
            assert_eq!(note_window.selected_id, Some(11));
            note_window.move_selection_by(NoteNavMove::PageDown, window, cx);
            assert_eq!(note_window.selected_id, Some(21));
            note_window.move_selection_by(NoteNavMove::End, window, cx);
            assert_eq!(note_window.selected_id, Some(25));
            note_window.move_selection_by(NoteNavMove::PageDown, window, cx);
            assert_eq!(note_window.selected_id, Some(25), "末尾翻页应钳制不动");
            note_window.move_selection_by(NoteNavMove::PageUp, window, cx);
            assert_eq!(note_window.selected_id, Some(15));
            note_window.move_selection_by(NoteNavMove::Home, window, cx);
            assert_eq!(note_window.selected_id, Some(1));
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "note-1"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_toggle_pin_updates_row_in_place(cx: &mut TestAppContext) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let first = store.create("first").unwrap();
    let second = store.create("second").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(first.id, window, cx);
            // 焦点停在搜索框（模拟用户正在搜列表时点另一行 pin）：toggle 不许抢焦点、
            // 不许切选中、不许 reload 重排，每个断言都对应旧实现的一处行为。
            window.focus(&note_window.search_focus, cx);
            note_window.toggle_pin(second.id, cx);
            assert!(
                note_window.search_focus.is_focused(window),
                "pin 不得抢焦点"
            );
            assert_eq!(note_window.selected_id, Some(first.id), "pin 不得切选中");
            assert_eq!(
                note_window.content_state.read(cx).value().to_string(),
                "first",
                "pin 未选中行不得改编辑器正文"
            );
            let row = note_window
                .notes
                .iter()
                .find(|n| n.id == second.id)
                .expect("行仍在");
            assert!(row.pinned, "内存行的 pinned 应就地翻转");
            assert!(
                note_window
                    .store
                    .as_ref()
                    .unwrap()
                    .get(second.id)
                    .unwrap()
                    .unwrap()
                    .pinned,
                "库里同步翻转"
            );
            // 再点一次翻回去。
            note_window.toggle_pin(second.id, cx);
            assert!(
                !note_window
                    .notes
                    .iter()
                    .find(|n| n.id == second.id)
                    .unwrap()
                    .pinned
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_escape_closes_context_menu_before_preview(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            note_window.preview = true;
            note_window.context_menu = Some(ContextMenuState {
                position: point(px(0.), px(0.)),
                entries: Vec::new(),
            });
            // 菜单开着时 Escape 只关菜单：不退预览、更不关窗。
            note_window.on_escape(window, cx);
            assert!(note_window.context_menu.is_none());
            assert!(note_window.preview, "关菜单不得顺手退预览");
            // 菜单已关，再按 Escape 才退预览（幂等：重复关菜单无副作用）。
            note_window.on_escape(window, cx);
            assert!(!note_window.preview);
        })
        .unwrap();
}

#[gpui::test]
fn note_store_error_shows_in_title(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            note_window.store_error = Some("store open failed: test".to_string());
            note_window.notes = Vec::new();
            note_window.selected_id = None;
            assert_eq!(
                note_window.status_title(cx),
                expected("note.status.no_store")
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_search_reload_is_debounced(cx: &mut TestAppContext) {
    use std::time::Duration;

    // 用临时库而不是真实笔记库：断言要确定，且不污染用户数据。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    store.create("alpha").unwrap();

    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            note_window.store = Some(store);
            note_window.refresh_list();
            // 塞入哨兵：同步 reload 会立刻把它清掉。
            note_window.notes.push(sample_note(-999, "哨兵"));
            note_window.search_query = TextEditingState::new("zzz-无匹配");
            window.focus(&note_window.search_focus, cx);
            note_window.on_search_changed(cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            // 代际已推进，但防抖期内未查库：哨兵仍在。
            assert_eq!(note_window.search_generation, 1);
            assert_eq!(note_window.search_query.value, "zzz-无匹配");
            assert!(note_window.notes.iter().any(|n| n.id == -999));
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            // 防抖到期后 reload 生效：哨兵被查询结果取代（此处无匹配，故为空）。
            assert!(
                !note_window.notes.iter().any(|n| n.id == -999),
                "防抖到期后应重新查库，哨兵不再留在列表里"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_search_escape_clears_before_close(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            note_window.search_query = TextEditingState::new("abc");
            window.focus(&note_window.search_focus, cx);
            // 有内容：清空并截断（不关窗口）。
            assert!(note_window.clear_search_on_escape(window, cx));
            assert!(note_window.search_query.value.is_empty());
            // 已空：放行冒泡（关窗口逻辑不变）。
            assert!(!note_window.clear_search_on_escape(window, cx));
        })
        .unwrap();
}

#[gpui::test]
fn note_find_toggles_and_matches_content(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("alpha beta alpha", cx));
            assert!(!note_window.find_open);

            // 开面板：查询为空时不产生匹配。
            note_window.toggle_find(window, cx);
            assert!(note_window.find_open);
            assert!(note_window.content_state.read(cx).search_session().open);

            // 敲入查询 -> 引擎算出 2 处匹配。
            note_window.find_query = TextEditingState::new("alpha");
            note_window.apply_find_query(cx);
            assert_eq!(
                note_window
                    .content_state
                    .read(cx)
                    .search_session()
                    .matcher
                    .matched_ranges()
                    .len(),
                2
            );

            // 翻到下一处：选中区间应落在第二个 alpha。
            note_window.find_next(cx);
            let selected = note_window.content_state.read(cx).selected_range();
            assert_eq!(selected, 11..16);

            // 无匹配的查询不产生命中，选区也不应被改动。
            note_window.find_query = TextEditingState::new("zzz");
            note_window.apply_find_query(cx);
            assert!(
                note_window
                    .content_state
                    .read(cx)
                    .search_session()
                    .matcher
                    .matched_ranges()
                    .is_empty()
            );
            note_window.find_next(cx);
            assert_eq!(
                note_window.content_state.read(cx).selected_range(),
                11..16,
                "无匹配时 find_next 不得改写选区"
            );

            // 关面板：匹配会话关闭。
            note_window.close_find(window, cx);
            assert!(!note_window.find_open);
            assert!(!note_window.content_state.read(cx).search_session().open);
        })
        .unwrap();
}

#[gpui::test]
fn note_switching_notes_resets_find(cx: &mut TestAppContext) {
    init_editor_state(cx);
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            let n1 = sample_note(1, "first note");
            let n2 = sample_note(2, "second note");
            note_window.notes = vec![n1.clone(), n2.clone()];
            note_window.selected_id = Some(n1.id);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple(n1.content.clone(), cx));
            note_window.toggle_find(window, cx);
            note_window.find_query = TextEditingState::new("note");
            note_window.apply_find_query(cx);

            // 换笔记：查询与匹配必须一并重置，否则高亮落在旧文本的位置上。
            note_window.select_note(n2.id, cx);
            assert!(!note_window.find_open);
            assert!(note_window.find_query.value.is_empty());
            assert!(!note_window.content_state.read(cx).search_session().open);
        })
        .unwrap();
}

#[gpui::test]
fn note_find_closes_when_entering_preview(cx: &mut TestAppContext) {
    init_editor_state(cx);
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            note_window.toggle_find(window, cx);
            assert!(note_window.find_open);
            note_window.toggle_preview(window, cx);
            assert!(note_window.preview);
            assert!(!note_window.find_open, "预览是只读视图，不该留着查找会话");
        })
        .unwrap();
}

#[gpui::test]
fn note_editor_uses_inner_padding_not_outer_card(cx: &mut TestAppContext) {
    // 回归：编辑区原先在 Textarea 外面套 `p_2` + 边框 + 圆角做"卡片"，
    // 于是分隔线与行号之间空出 8px，且多出一圈与左侧列表冲突的圆角框。
    // 现在外壳是齐边的，呼吸空间由 `set_editor_paddings` 提供。
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            let paddings = note_window.content_state.read(cx).editor_paddings();
            assert_eq!(
                paddings.left,
                px(EDITOR_PADDING_X),
                "行号栏左侧应留出与其它编辑器一致的呼吸空间"
            );
            assert_eq!(paddings.top, px(EDITOR_PADDING_Y));
            // 右侧比左侧宽，给滚动条让位，滚动条不会压住文字。
            assert!(
                paddings.right > paddings.left,
                "右侧需额外给滚动条留位，实际 {:?}",
                paddings
            );
        })
        .unwrap();
}

#[test]
fn list_pane_width_clamps_to_bounds() {
    assert_eq!(
        clamp_list_pane_width(LIST_PANE_DEFAULT_WIDTH),
        LIST_PANE_DEFAULT_WIDTH
    );
    assert_eq!(
        clamp_list_pane_width(10.),
        LIST_PANE_MIN_WIDTH,
        "窄窗下不得低于最小宽度，否则搜索框和置顶按钮会被压没"
    );
    assert_eq!(
        clamp_list_pane_width(9999.),
        LIST_PANE_MAX_WIDTH,
        "过宽会挤掉正文区"
    );
}
/// 开一个挂着临时库的窗口，走与生产一致的 `attach_store` 路径。
fn window_with_store(cx: &mut TestAppContext, store: NoteStore) -> gpui::WindowHandle<NoteWindow> {
    let window = cx.add_window(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    window
}

#[gpui::test]
fn note_save_stores_content_verbatim(cx: &mut TestAppContext) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let window = window_with_store(cx, store);
    // 首行两空格缩进（Markdown 缩进代码块）与结尾空行都是正文的一部分。
    // 旧实现三处 `value().trim()` 会在每次保存时把它们吃掉。
    let source = "  ```\n代码块\n```  \n\n";
    window
        .update(cx, |note_window, window, cx| {
            note_window.new_note(window, cx);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple(source, cx));
            note_window.save_current(window, cx);
            let id = note_window.selected_id.expect("保存后应拿到笔记 id");
            let saved = note_window
                .store
                .as_ref()
                .unwrap()
                .get(id)
                .unwrap()
                .unwrap();
            assert_eq!(saved.content, source, "落库必须逐字节保留原文");
            assert!(!note_window.is_dirty(cx), "库里就是原文，保存后不该还判脏");

            // 切走再切回：编辑器读回的仍是同一份原文。
            note_window.new_note(window, cx);
            note_window.select_note_focused(id, window, cx);
            assert_eq!(note_window.content_state.read(cx).value().as_str(), source);
        })
        .unwrap();
}

#[gpui::test]
fn note_dirty_compares_raw_text_not_trimmed(cx: &mut TestAppContext) {
    // 回归（上一轮评审）：库内已是带首尾空白的原文时，编辑器内容与原文字节相同，
    // 不该判脏。旧实现 trim 后比较，这类笔记永远显示“未保存”，按一次保存还吃掉空白。
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            let note = sample_note(1, "  indented first line\n\n");
            note_window.notes = vec![note.clone()];
            note_window.select_note_focused(note.id, window, cx);
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                note.content
            );
            assert!(!note_window.is_dirty(cx), "原文相同不算脏");
            assert!(note_window.is_save_disabled(cx));

            // 真的多了一个字符才算脏。
            note_window.content_state.update(cx, |s, cx| {
                s.set_value_simple("  indented first line\n\nmore", cx)
            });
            assert!(note_window.is_dirty(cx));
            assert!(!note_window.is_save_disabled(cx));
        })
        .unwrap();
}

#[gpui::test]
fn note_autosave_writes_after_debounce(cx: &mut TestAppContext) {
    use std::time::Duration;

    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(note.id, window, cx);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("first 自动保存", cx));
            assert!(note_window.is_dirty(cx));
            // `set_value_simple` 不发 `InputEvent::Change`，这里直接调订阅里调度的那个函数。
            note_window.schedule_autosave(cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert_eq!(
                note_window
                    .store
                    .as_ref()
                    .unwrap()
                    .get(note.id)
                    .unwrap()
                    .unwrap()
                    .content,
                "first",
                "防抖期内不得落库"
            );
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(
                note_window
                    .store
                    .as_ref()
                    .unwrap()
                    .get(note.id)
                    .unwrap()
                    .unwrap()
                    .content,
                "first 自动保存"
            );
            assert!(!note_window.is_dirty(cx), "落库成功后不该还脏");
            // 不重排列表：就地更新，条目数与选中项保持不变。
            assert_eq!(note_window.selected_id, Some(note.id));
            assert_eq!(note_window.notes.len(), 1);
        })
        .unwrap();
}

#[gpui::test]
fn note_autosave_keeps_only_last_change(cx: &mut TestAppContext) {
    use std::time::Duration;

    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(note.id, window, cx);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("v1", cx));
            note_window.schedule_autosave(cx);
        })
        .unwrap();
    // 第一次防抖还没到期就继续敲字：上一代作废，只落最后一次。
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("v2", cx));
            note_window.schedule_autosave(cx);
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert_eq!(
                note_window
                    .store
                    .as_ref()
                    .unwrap()
                    .get(note.id)
                    .unwrap()
                    .unwrap()
                    .content,
                "first",
                "上一代作废后不得落库，也不能落中间值"
            );
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert_eq!(
                note_window
                    .store
                    .as_ref()
                    .unwrap()
                    .get(note.id)
                    .unwrap()
                    .unwrap()
                    .content,
                "v2"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_autosave_does_not_write_when_not_dirty(cx: &mut TestAppContext) {
    use std::time::Duration;

    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(note.id, window, cx);
            assert!(!note_window.is_dirty(cx));
            // 探针：把库里的行软删掉。任何一次写库都会拿到 `not_found` 并挂上错误码，
            // 所以“没碰库”这件事可以被观察到。
            note_window.store.as_ref().unwrap().delete(note.id).unwrap();
            note_window.schedule_autosave(cx);
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert_eq!(note_window.persist_error_code, None, "不脏时不该尝试落库");
        })
        .unwrap();
}

#[gpui::test]
fn note_delete_can_be_undone(cx: &mut TestAppContext) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let a = store.create("first").unwrap();
    let _b = store.create("second").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(a.id, window, cx);
            // 两次点击：第一次只标记，第二次真删。
            note_window.delete_current(window, cx);
            assert_eq!(note_window.pending_delete_id, Some(a.id));
            note_window.delete_current(window, cx);
            assert_eq!(
                note_window.pending_restore_id,
                Some(a.id),
                "软删后应留下撤销目标"
            );
            {
                let store = note_window.store.as_ref().unwrap();
                assert!(store.get(a.id).unwrap().is_some(), "软删只打时间戳，行还在");
                assert!(!store.list().unwrap().iter().any(|n| n.id == a.id));
            }

            note_window.undo_delete(a.id, window, cx);
            assert_eq!(note_window.pending_restore_id, None);
            {
                let store = note_window.store.as_ref().unwrap();
                assert!(
                    store.list().unwrap().iter().any(|n| n.id == a.id),
                    "撤销后应回到列表"
                );
            }
            assert_eq!(note_window.selected_id, Some(a.id));
            assert_eq!(note_window.content_state.read(cx).value().as_str(), "first");
        })
        .unwrap();
}

#[gpui::test]
fn note_open_keeps_recent_soft_deletes_for_undo(cx: &mut TestAppContext) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    store.delete(note.id).unwrap();
    // 打开库时会清理超过保留期的软删行：刚删的必须留着，否则撤销必然失败。
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, _window, _cx| {
            let store = note_window.store.as_ref().unwrap();
            assert!(
                store.get(note.id).unwrap().is_some(),
                "保留期内的软删行不能被清理"
            );
            assert!(note_window.notes.is_empty(), "软删行不出现在列表里");
        })
        .unwrap();
}

#[gpui::test]
fn note_close_releases_when_target_deleted_elsewhere(cx: &mut TestAppContext) {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("note.db");
    let store = NoteStore::open(&path).unwrap();
    let note = store.create("first").unwrap();
    // 旁观连接：窗口关掉后拿不到它的 store，靠这条连接读同一份库文件断言草稿落了地。
    let observer = NoteStore::open(&path).unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(note.id, window, cx);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("draft nowhere to go", cx));
            // 另一个窗口/实例把这篇文章删了：update 从此恒返回 `not_found`。
            note_window.store.as_ref().unwrap().delete(note.id).unwrap();
            note_window.request_close(window, cx);
            // `not_found` 现在回退成 create，草稿有了去处，不再挂错误。
            assert_eq!(note_window.persist_error_code, None);
        })
        .unwrap();
    assert!(
        window.update(cx, |_, _, _| ()).is_err(),
        "笔记已被删除时关窗必须放行，不能把窗口锁成关不掉"
    );
    assert!(
        observer
            .list()
            .unwrap()
            .iter()
            .any(|n| n.content == "draft nowhere to go"),
        "关窗时草稿必须落成新笔记，而不是随窗口一起丢掉"
    );
}

#[gpui::test]
fn note_draft_becomes_new_note_when_target_deleted_elsewhere(cx: &mut TestAppContext) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(note.id, window, cx);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("draft kept", cx));
            // 目标行被外部删掉：update 恒返回 not_found。若就此失败，
            // select_note / new_note / reload_notes 的脏保护会全部早退，窗口变只读死局。
            note_window.store.as_ref().unwrap().delete(note.id).unwrap();
            note_window.save_current(window, cx);
            assert_eq!(
                note_window.persist_error_code, None,
                "not_found 应回退为 create，而不是挂错误横幅"
            );
            assert!(!note_window.is_dirty(cx), "落库成功后不该还脏");
            let saved: Vec<Note> = note_window
                .store
                .as_ref()
                .unwrap()
                .list()
                .unwrap()
                .into_iter()
                .filter(|n| n.content == "draft kept")
                .collect();
            assert_eq!(saved.len(), 1, "草稿应成为一条新笔记");
            assert_eq!(
                note_window.selected_id,
                Some(saved[0].id),
                "选中应指向新 id，窗口不再卡在原 id 上"
            );
            assert_ne!(note_window.selected_id, Some(note.id));
        })
        .unwrap();
}

#[gpui::test]
fn note_select_unknown_id_keeps_editor_untouched(cx: &mut TestAppContext) {
    let window = cx.add_window(NoteWindow::new_for_test);
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            let n1 = sample_note(1, "first");
            note_window.notes = vec![n1.clone()];
            note_window.selected_id = Some(n1.id);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple(n1.content.clone(), cx));
            // id 不在列表里（例如刚被外部删掉的行被点中）：不许把选中挂到一个没有
            // 对应正文的 id 上，否则 is_dirty 退化为“非空即脏”，
            // autosave 会把上一条笔记的正文写进它。
            note_window.select_note(999, cx);
            assert_eq!(note_window.selected_id, None, "找不到就不该选中");
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "first",
                "编辑器正文不得被改动"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_undo_restore_keeps_selection_when_filtered_out(cx: &mut TestAppContext) {
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let a = store.create("alpha matchable").unwrap();
    let _b = store.create("beta matchable").unwrap();
    // 上一次删除留下的撤销目标：内容不匹配待输入的搜索词。
    let hidden = store.create("gamma hidden").unwrap();
    store.delete(hidden.id).unwrap();

    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.search_query = TextEditingState::new("matchable");
        note_window.reload_notes(cx);
        note_window.select_note_focused(a.id, window, cx);
        assert_eq!(note_window.selected_id, Some(a.id));

        note_window.undo_delete(hidden.id, window, cx);
        // 恢复的笔记被搜索挡在列表外：选中与正文都不得被抢走。
        assert_eq!(
            note_window.selected_id,
            Some(a.id),
            "撤销不得把用户从正在编辑的笔记上拉走"
        );
        assert_eq!(
            note_window.content_state.read(cx).value().as_str(),
            "alpha matchable"
        );
        // 也不能静默：给一条中性提示说明怎么看回它。
        let notice = note_window
            .list_notice
            .clone()
            .expect("撤销成功但当前视图看不到时必须给提示");
        assert_eq!(notice, expected("note.error.restored_hidden"));
        // 撤销按钮与“可撤销”标识已经消失，提示是用户唯一的反馈。
        assert_eq!(note_window.pending_restore_id, None);
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-list-notice").is_some(),
        "提示行必须真的渲染在列表顶部"
    );
}

#[gpui::test]
fn note_autosave_create_keeps_filtered_list_clean(cx: &mut TestAppContext) {
    use std::time::Duration;

    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    store.create("alpha matchable").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.search_query = TextEditingState::new("matchable");
            note_window.reload_notes(cx);
            note_window.new_note(window, cx);
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("gamma hidden", cx));
            // autosave 不会 refresh_list，插入分支就是唯一的自救机会。
            note_window.schedule_autosave(cx);
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert!(
                note_window
                    .store
                    .as_ref()
                    .unwrap()
                    .list()
                    .unwrap()
                    .iter()
                    .any(|n| n.content == "gamma hidden"),
                "首次自动保存必须真的落库"
            );
            assert!(
                note_window
                    .notes
                    .iter()
                    .all(|n| n.content != "gamma hidden"),
                "不匹配搜索词的新笔记不得插进过滤后的列表"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_recovery_notice_renders_above_list(cx: &mut TestAppContext) {
    cx.update(crossh_editor::init);
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("note.db");
    // 不是可用 SQLite：打开时会备份重建，`recovered_from` 指向备份文件。
    std::fs::write(&path, b"this is definitely not a sqlite database").unwrap();
    let store = NoteStore::open(&path).unwrap();
    let backup = store
        .recovered_from
        .clone()
        .expect("损坏库应被备份重建并给出备份路径");

    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    view.update(cx, |note_window, _cx| {
        let notice = note_window
            .recovery_notice
            .clone()
            .expect("洗库后必须提示旧库去了哪");
        // 提示要带上备份路径，否则用户找不到旧数据。
        assert_eq!(
            notice,
            rust_i18n::t!(
                "note.error.recovered_backup",
                path = backup.display().to_string()
            )
            .to_string()
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-recovery-notice").is_some(),
        "提示行必须真的渲染在列表顶部"
    );
}

#[gpui::test]
fn note_typing_triggers_autosave(cx: &mut TestAppContext) {
    use std::time::Duration;

    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update(cx, |note_window, cx| note_window.select_note(note.id, cx));
    // 真敲键：`TextareaState` 的输入处理会发 `InputEvent::Change`，
    // 订阅里据此调度防抖落库（不经过任何测试专用的调度入口）。
    cx.simulate_input("abc");
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    view.update(cx, |note_window, _cx| {
        let content = note_window
            .store
            .as_ref()
            .unwrap()
            .get(note.id)
            .unwrap()
            .unwrap()
            .content;
        assert_ne!(content, "first", "敲键后防抖到期必须落库");
        assert!(content.contains("abc"), "落库内容应含刚敲的字符：{content}");
    });
}

#[gpui::test]
fn note_reload_after_search_does_not_duplicate_filtered_note(cx: &mut TestAppContext) {
    use std::time::Duration;

    // 回归（终审 P0）：搜索把当前选中的笔记过滤掉后，`reload_notes` 的自动选中
    // 若复用 `select_note`，它的脏保护会看到「`selected_id` 已被清成 None +
    // 编辑器里还留着上一篇正文」而判脏，把上一篇 `create` 成一条重复笔记。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let milk = store.create("买牛奶").unwrap();
    let meeting = store.create("meeting notes").unwrap();

    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(milk.id, window, cx);
            assert_eq!(note_window.selected_id, Some(milk.id));
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "买牛奶"
            );
            // 与 `note_search_reload_is_debounced` 同一入口：防抖到期后才 reload。
            note_window.search_query = TextEditingState::new("meeting");
            note_window.on_search_changed(cx);
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            let listed = note_window.store.as_ref().unwrap().list().unwrap();
            assert_eq!(listed.len(), 2, "库里不得多出副本：{listed:?}");
            assert_eq!(
                listed.iter().filter(|n| n.content == "买牛奶").count(),
                1,
                "被搜索过滤掉的笔记不得被 create 成第二条"
            );
            // 列表只剩匹配项，选中跟着落到它身上。
            assert_eq!(note_window.notes.len(), 1);
            assert_eq!(note_window.selected_id, Some(meeting.id));
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "meeting notes"
            );
        })
        .unwrap();
}

#[test]
fn note_precedes_matches_store_list_order() {
    // 唯一口径见 `crossh_note::{NOTE_ORDER_BY, note_cmp}`（`note_order_single_source_list_cmp_rank_tiebreak`
    // 锁 SQL 与 rank tiebreak）：本单测只锁 view 侧 `note_precedes` 委托不断。
    // 就地插入的新笔记靠它找位置，排序规则一漂移，列表顺序就会跳。
    let pinned = Note {
        pinned: true,
        ..sample_note(1, "pinned")
    };
    let plain = Note {
        updated_at: 9_999,
        ..sample_note(2, "plain")
    };
    // 1) 置顶优先，与时间、id 都无关。
    assert!(note_precedes(&pinned, &plain));
    assert!(!note_precedes(&plain, &pinned));

    // 2) 同为未置顶：updated_at 大的在前。
    let newer = Note {
        updated_at: 200,
        ..sample_note(3, "newer")
    };
    let older = Note {
        updated_at: 100,
        ..sample_note(4, "older")
    };
    assert!(note_precedes(&newer, &older));
    assert!(!note_precedes(&older, &newer));

    // 3) 时间相同时：id 大的在前。
    let high_id = Note {
        updated_at: 100,
        ..sample_note(7, "high id")
    };
    let low_id = Note {
        updated_at: 100,
        ..sample_note(6, "low id")
    };
    assert!(note_precedes(&high_id, &low_id));
    assert!(!note_precedes(&low_id, &high_id));

    // 同一行不比它自己优先：否则就地插入找位置时会把新行插到自己后面。
    assert!(!note_precedes(&older, &older));
}

#[gpui::test]
fn note_search_filtering_selected_note_does_not_rewrite_it(cx: &mut TestAppContext) {
    use std::time::Duration;

    // 回归（终审 P2）：判脏原先按 id 去 `notes` 里找当前笔记，而 `notes` 是搜索
    // **过滤后**的列表。当前笔记被过滤掉后在那里找不到它，判脏退化成「正文非空即脏」，
    // 于是每敲一个搜索词、防抖到期就白 `update` 一遍同一行（updated_at 被推高、
    // FTS 重跑，清空搜索后笔记还会跳到列表顶部）。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let milk = store.create("买牛奶").unwrap();

    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(milk.id, window, cx);
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "买牛奶"
            );
            // 探针：把这一行软删。多出来的任何一次 update 都会拿到 `not_found` 并回退成
            // create，于是库里会多出一条「买牛奶」——比 `updated_at`（秒级精度）更确定。
            note_window.store.as_ref().unwrap().delete(milk.id).unwrap();
            note_window.search_query = TextEditingState::new("meeting");
            note_window.on_search_changed(cx);
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            let store = note_window.store.as_ref().unwrap();
            let row = store.get(milk.id).unwrap().expect("软删行仍在库里");
            assert!(
                note_window.notes.is_empty(),
                "防抖到期确实重查过库（否则下面的断言就只是空过）"
            );
            // 行已软删：多出来的 `update` 只会拿到 `not_found` 并回退成 create，所以
            // 这条断言实际只说「行仍在库里且未被改写」，真正抓「白 update」回归的是
            // 后面的 `store.list()` ——多出任一副本就红。
            assert_eq!(row.updated_at, milk.updated_at, "行仍在库里且未被改写");
            assert!(
                store.list().unwrap().is_empty(),
                "不得多出 create 出来的副本：{:?}",
                store.list().unwrap()
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_clearing_existing_content_explains_itself(cx: &mut TestAppContext) {
    // 回归（终审 P2）：把整篇删空后 `persist_if_dirty` 提前返回、保存按钮变灰，
    // 用户只看到永久「未保存」+ 灰按钮，老正文还在库里，却没有任何解释。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.select_note_focused(note.id, window, cx);
        note_window
            .content_state
            .update(cx, |s, cx| s.set_value_simple("   \n", cx));
        assert!(note_window.is_dirty(cx), "删空也是改动，仍待保存");
        assert!(
            note_window.is_save_disabled(cx),
            "空白内容的自动保存保持静默"
        );
        assert!(note_window.is_clearing_existing_note(cx));
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-empty-hint").is_some(),
        "状态栏必须解释为什么没保存"
    );
    view.update_in(cx, |note_window, window, cx| {
        // 主动保存（⌘S 走的就是这一支）必须给解释，而且不写库、不删库。
        note_window.save_current(window, cx);
        assert_eq!(
            note_window.persist_error,
            Some(expected("note.error.empty_content"))
        );
        assert_eq!(
            note_window
                .store
                .as_ref()
                .unwrap()
                .get(note.id)
                .unwrap()
                .unwrap()
                .content,
            "first",
            "清空不得写库，也不得删库"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-empty-hint").is_none(),
        "横幅在就不该再重复一句"
    );
    view.update_in(cx, |note_window, _window, cx| {
        // ⌘Z 撤销回原文：不再判脏，也就再不会走到落库那几行——横幅必须自己消失，
        // 否则会永久贴在编辑区上方（自动保存的防抖到期会经过 `persist_if_dirty`）。
        note_window
            .content_state
            .update(cx, |s, cx| s.set_value_simple("first", cx));
        assert!(!note_window.is_dirty(cx));
        note_window.autosave(cx);
        assert_eq!(note_window.persist_error, None, "撤销回原文后横幅必须消失");
        assert_eq!(note_window.persist_error_code, None);
        assert!(!note_window.is_clearing_existing_note(cx));
    });
}

#[gpui::test]
fn note_switching_notes_clears_empty_content_banner(cx: &mut TestAppContext) {
    // 回归（终审 P2）：删空 A → ⌘S 出红横幅 → 点 B。`select_note` 的 `persist_if_dirty`
    // 在 A 的空白现场早退（不清错），横幅就挂在了 B 上方——说的却是 A 的事。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let a = store.create("first").unwrap();
    let b = store.create("second").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.select_note_focused(a.id, window, cx);
        note_window
            .content_state
            .update(cx, |s, cx| s.set_value_simple("   \n", cx));
        note_window.save_current(window, cx);
        assert_eq!(
            note_window.persist_error_code.as_deref(),
            Some("empty_content")
        );
        note_window.select_note_focused(b.id, window, cx);
        assert_eq!(note_window.selected_id, Some(b.id));
        assert_eq!(
            note_window.persist_error, None,
            "横幅属于 A 的空白现场，不能挂在 B 上方"
        );
        assert_eq!(note_window.persist_error_code, None);
    });
}

#[gpui::test]
fn note_switching_notes_keeps_real_persist_error_banner(cx: &mut TestAppContext) {
    // 反向回归（终审 P2）：`snapshot_loaded` 只清 `empty_content`，其它错误码是真实的
    // 写库失败（正文仍是那份存不进去的草稿，清掉就等于把失败信号吞了）。把条件放宽成
    // 「清所有 `persist_error`」时，上面几条正向断言仍然全绿——只有这条会红。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let a = store.create("first").unwrap();
    let b = store.create("second").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.select_note_focused(a.id, window, cx);
        // 直接写私有字段：模拟一次失败的落库（真实路径要造库层故障，这里只验证
        // 「切换笔记不清非 empty_content 的横幅」这一条不变量）。
        note_window.persist_error = Some("boom".into());
        note_window.persist_error_code = Some("database is locked".into());
        note_window.select_note_focused(b.id, window, cx);
        assert_eq!(note_window.selected_id, Some(b.id));
        assert_eq!(
            note_window.persist_error,
            Some("boom".into()),
            "真实的写库失败横幅说的是草稿本身，切换笔记不该把它吞掉"
        );
        assert_eq!(
            note_window.persist_error_code.as_deref(),
            Some("database is locked")
        );
    });
}

#[gpui::test]
fn note_new_note_clears_empty_content_banner(cx: &mut TestAppContext) {
    // 回归（第 12 轮）：删空 A → ⌘S 出红横幅 → 新建笔记。`new_note` 原先直接写
    // `loaded = None`，绕过 `snapshot_loaded`，于是「正文被整体替换就清空内容横幅」
    // 在新建这条路径上不生效——横幅挂在了新草稿上方，说的却是 A 的事。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let a = store.create("first").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.select_note_focused(a.id, window, cx);
        note_window
            .content_state
            .update(cx, |s, cx| s.set_value_simple("   \n", cx));
        note_window.save_current(window, cx);
        assert_eq!(
            note_window.persist_error_code.as_deref(),
            Some("empty_content"),
            "先有 A 的「空内容无法保存」横幅"
        );
        note_window.new_note(window, cx);
        assert_eq!(note_window.selected_id, None);
        assert_eq!(
            note_window.persist_error, None,
            "横幅属于 A 的空白现场，不能挂在新草稿上方"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-empty-hint").is_none(),
        "新草稿不是「删空已有正文」，不该有解释"
    );
}

#[gpui::test]
fn note_switching_notes_clears_pending_undo(cx: &mut TestAppContext) {
    // 回归（终审 P2）：`pending_restore_id` 原先只在删除/撤销/查询成功时清。切到别的
    // 笔记后状态栏仍挂着「已删除 · 可撤销」和一个撤销按钮，跨几十分钟一直亮着。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let a = store.create("first").unwrap();
    let b = store.create("second").unwrap();
    let _c = store.create("third").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.select_note_focused(a.id, window, cx);
        note_window.delete_current(window, cx); // 第一次：只标记
        note_window.delete_current(window, cx); // 第二次：真删
        assert_eq!(note_window.pending_restore_id, Some(a.id));
        assert_ne!(
            note_window.selected_id,
            Some(b.id),
            "删除后应自动选中另一篇，下面才是真正的切换"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-status-undo").is_some(),
        "刚删完撤销按钮必须在"
    );
    view.update_in(cx, |note_window, window, cx| {
        note_window.select_note_focused(b.id, window, cx);
        assert_eq!(note_window.selected_id, Some(b.id));
        assert!(
            note_window.pending_restore_id.is_none(),
            "切到别的笔记后撤销目标必须失效"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-status-undo").is_none(),
        "撤销按钮不该再渲染"
    );
}

#[test]
fn note_too_large_message_says_mib() {
    // 存储层卡的是 1024*1024 字节（`MAX_CONTENT_BYTES`），文案写 MB 会让
    // 「1,100,000 字节被拒」读不通：1.1 MB 还没到 1 MB 上限。
    let msg = rust_i18n::t!("note.error.too_large", mb = 1).to_string();
    assert!(msg.contains("MiB"), "超限文案必须按 MiB 说，实际：{msg}");
    assert_ne!(msg, "note.error.too_large", "locales/ 缺少键");
}

#[gpui::test]
fn note_recovery_notice_can_be_dismissed(cx: &mut TestAppContext) {
    // 回归（终审 P2）：洗库提示永久占一条列表顶部。它必须可关闭，但备份路径是旧数据
    // 唯一的线索，所以关掉时要把原文（含路径）写进日志。
    cx.update(crossh_editor::init);
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("note.db");
    std::fs::write(&path, b"this is definitely not a sqlite database").unwrap();
    let store = NoteStore::open(&path).unwrap();
    assert!(store.recovered_from.is_some(), "损坏库应被备份重建");

    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let dismiss = cx
        .debug_bounds("note-recovery-dismiss")
        .expect("洗库提示必须有关闭按钮");
    // 图标按钮没有可见文字，tooltip 就是它的标签：键必须真实存在于 locales/。
    assert!(!expected("note.action.dismiss").is_empty());
    view.update(cx, |note_window, _cx| {
        assert!(note_window.recovery_notice.is_some());
    });
    cx.simulate_click(dismiss.center(), gpui::Modifiers::default());
    view.update(cx, |note_window, _cx| {
        assert!(
            note_window.recovery_notice.is_none(),
            "点关闭后提示必须消失（备份路径已转写进日志）"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-recovery-notice").is_none(),
        "提示行随之消失"
    );
}

#[gpui::test]
fn note_autosave_syncs_snapshot_for_filtered_note(cx: &mut TestAppContext) {
    use std::time::Duration;

    // 钉子：`apply_persist_result` 落库成功后必须 `snapshot_loaded`。当前笔记被搜索
    // 过滤掉时 `notes` 里查不到它，判脏只剩 `loaded` 这一条基准；不同步的话它永远
    // 显示「未保存」，每一轮防抖到期都再写一遍库。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let milk = store.create("买牛奶").unwrap();
    let window = window_with_store(cx, store);
    window
        .update(cx, |note_window, window, cx| {
            note_window.select_note_focused(milk.id, window, cx);
            // 搜索词把选中笔记挡在列表外：`notes` 里再没有它。
            note_window.search_query = TextEditingState::new("meeting");
            note_window.refresh_list();
            assert!(note_window.notes.is_empty(), "选中笔记应被搜索过滤掉");
            note_window
                .content_state
                .update(cx, |s, cx| s.set_value_simple("买牛奶和面包", cx));
            assert!(note_window.is_dirty(cx));
            note_window.schedule_autosave(cx);
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(
                note_window
                    .store
                    .as_ref()
                    .unwrap()
                    .get(milk.id)
                    .unwrap()
                    .unwrap()
                    .content,
                "买牛奶和面包",
                "自动保存必须落库"
            );
            assert!(
                !note_window.is_dirty(cx),
                "落库后基准必须同步过去，否则被过滤掉的笔记永远显示「未保存」"
            );
            // 探针：把这一行软删。若还判脏，下一次自动保存的 `update` 会拿到
            // `not_found` 并回退成 create，库里就多出一条副本——比 `updated_at`
            // （秒级精度）更能确定「没有再写库」。
            note_window.store.as_ref().unwrap().delete(milk.id).unwrap();
        })
        .unwrap();
    window
        .update(cx, |note_window, _window, cx| {
            note_window.schedule_autosave(cx)
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            let store = note_window.store.as_ref().unwrap();
            assert_eq!(
                store.get(milk.id).unwrap().expect("软删行仍在库里").content,
                "买牛奶和面包",
                "再次触发自动保存不得改写库里的内容"
            );
            assert!(
                store.list().unwrap().is_empty(),
                "不脏就不该再写库（否则会多出一条 create 出来的副本）：{:?}",
                store.list().unwrap()
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_empty_hint_absent_for_blank_new_note(cx: &mut TestAppContext) {
    // `is_clearing_existing_note` 的否定面之一：新建空笔记只是「还没写」，
    // 不是「正在弄丢一篇已有正文」，状态栏不该挂那条解释。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    store.create("first").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.new_note(window, cx);
        assert_eq!(note_window.selected_id, None);
        assert!(!note_window.is_clearing_existing_note(cx));
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-empty-hint").is_none(),
        "新建空笔记不是「删空已有正文」，不该有解释"
    );
}

#[gpui::test]
fn note_empty_hint_clears_when_typing_resumes(cx: &mut TestAppContext) {
    // 否定面之二：删空后接着输入正文，就不再是「删空已有正文」，提示必须随之消失。
    let dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(dir.path().join("note.db")).unwrap();
    let note = store.create("first").unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    view.update_in(cx, |note_window, window, cx| {
        note_window.select_note_focused(note.id, window, cx);
        note_window
            .content_state
            .update(cx, |s, cx| s.set_value_simple("   \n", cx));
        assert!(note_window.is_clearing_existing_note(cx));
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-empty-hint").is_some(),
        "删空后先有解释（见 note_clearing_existing_content_explains_itself）"
    );
    view.update_in(cx, |note_window, _window, cx| {
        note_window
            .content_state
            .update(cx, |s, cx| s.set_value_simple("续写", cx));
        assert!(
            !note_window.is_clearing_existing_note(cx),
            "又写回正文了，就不是删空"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("note-empty-hint").is_none(),
        "提示必须随输入消失"
    );
}

// 回归（评审轮）：`TextInput` 的鼠标选区必须真的接在 GPUI 事件链上——
// 按下、拖动、双击、三击、Shift+点击都要落成 `search_query` 的光标 / 选区。
// 下面按阶段拆成 5 个测试，共用同一组坐标与鼠标事件 helper。

/// 每一步先写状态、再画一帧：命中测试读的是上一帧的 hitbox / bounds。
fn reset_search(view: &Entity<NoteWindow>, cx: &mut VisualTestContext, value: &str) {
    view.update_in(cx, |note_window, _window, _cx| {
        note_window.search_query = TextEditingState::new(value);
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
}

/// 文本起点 + 前缀宽度 → 屏幕坐标（前缀为空即内容区左边界）。
///
/// 坐标取搜索框内容区：`debug_bounds` 给的是边框盒，原点右移 `padding_x`
/// （`filter_text_input` 用 `TextInput` 默认 8px），纵向取中线。落点一律对齐到
/// `text_width` 量出的前缀宽度（字符边界），只在确定性位置断言。
/// 注意：聚焦后 caret 自占 2px，会把它之后的文本整体右移；但坐标换算只用前缀宽度
/// （不含 caret），所以断言仍是确定的字符边界，只是那一下的视觉落点可能偏 2px。
fn search_point(cx: &mut VisualTestContext, prefix: &str) -> Point<Pixels> {
    let input = cx
        .debug_bounds("note-search")
        .expect("note-search 输入框应已渲染");
    let width = cx.update(|window, _cx| text_width(window, prefix, px(12.)));
    point(input.origin.x + px(8.) + width, input.center().y)
}

fn mouse_down(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    cx.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        modifiers,
        click_count,
        first_mouse: false,
    });
}

fn mouse_up(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    cx.simulate_event(MouseUpEvent {
        position,
        button: MouseButton::Left,
        modifiers,
        click_count,
    });
}

/// 前提：字体给出单调递增的前缀宽度，下面的边界断言都建立在这上面。
/// 量宽异常（没有可用字体）时先在这里失败，别让人误以为是鼠标链路坏了。
fn assert_search_font_metrics(cx: &mut VisualTestContext) {
    let (w_ab, w_abc) = cx.update(|window, _cx| {
        (
            text_width(window, "ab", px(12.)),
            text_width(window, "abc", px(12.)),
        )
    });
    assert!(
        w_abc > w_ab,
        "测试字体量宽异常：ab = {w_ab:?}，abc = {w_abc:?}"
    );
}

#[gpui::test]
fn note_search_mouse_click_places_caret(cx: &mut TestAppContext) {
    let _dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(_dir.path().join("note.db")).unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    assert_search_font_metrics(cx);

    // 1. 单击：caret 落在 "abc" 之后，松开清掉空锚点。
    reset_search(&view, cx, "abcdef");
    let after_abc = search_point(cx, "abc");
    mouse_down(cx, after_abc, 1, Modifiers::default());
    mouse_up(cx, after_abc, 1, Modifiers::default());
    view.update_in(cx, |note_window, _window, _cx| {
        assert_eq!(
            note_window.search_query.cursor, 3,
            "单击位置决定了 caret 必须落在 abc 之后"
        );
        assert_eq!(note_window.search_query.anchor, None, "松开后不留空锚点");
        assert_eq!(note_window.search_query.selection(), None);
    });
}

#[gpui::test]
fn note_search_mouse_drag_selects_range(cx: &mut TestAppContext) {
    let _dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(_dir.path().join("note.db")).unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    assert_search_font_metrics(cx);

    // 2. 拖动：从文本起点拖到末尾，须选出整段。
    reset_search(&view, cx, "abcdef");
    let start = search_point(cx, "");
    let end = search_point(cx, "abcdef");
    mouse_down(cx, start, 1, Modifiers::default());
    cx.simulate_event(MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    mouse_up(cx, end, 1, Modifiers::default());
    view.update_in(cx, |note_window, _window, _cx| {
        assert_eq!(
            note_window.search_query.selection(),
            Some((0, 6)),
            "拖动应选出整段文本"
        );
        assert_eq!(
            note_window.search_query.selected_text().as_deref(),
            Some("abcdef")
        );
    });
}

#[gpui::test]
fn note_search_mouse_double_click_selects_word(cx: &mut TestAppContext) {
    let _dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(_dir.path().join("note.db")).unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    assert_search_font_metrics(cx);

    // 3. 双击词内：选中整个词。
    reset_search(&view, cx, "foo bar");
    let inside_foo = search_point(cx, "fo");
    mouse_down(cx, inside_foo, 2, Modifiers::default());
    mouse_up(cx, inside_foo, 2, Modifiers::default());
    view.update_in(cx, |note_window, _window, _cx| {
        assert_eq!(
            note_window.search_query.selected_text().as_deref(),
            Some("foo"),
            "双击应选中落点所在的词"
        );
        assert_eq!(note_window.search_query.selection(), Some((0, 3)));
    });
}

#[gpui::test]
fn note_search_mouse_triple_click_selects_all(cx: &mut TestAppContext) {
    let _dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(_dir.path().join("note.db")).unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    assert_search_font_metrics(cx);

    // 4. 三击：全选。
    reset_search(&view, cx, "foo bar");
    let inside_foo = search_point(cx, "fo");
    mouse_down(cx, inside_foo, 3, Modifiers::default());
    mouse_up(cx, inside_foo, 3, Modifiers::default());
    view.update_in(cx, |note_window, _window, _cx| {
        assert_eq!(
            note_window.search_query.selection(),
            Some((0, 7)),
            "三击应全选"
        );
    });
}

#[gpui::test]
fn note_search_mouse_shift_click_extends_selection(cx: &mut TestAppContext) {
    let _dir = tempfile::TempDir::new().unwrap();
    let store = NoteStore::open(_dir.path().join("note.db")).unwrap();
    let (view, cx) =
        cx.add_window_view(|window, cx| NoteWindow::with_store_for_test(window, cx, store));
    cx.run_until_parked();
    assert_search_font_metrics(cx);

    // 5. Shift+点击：从已有 caret 扩展选区。
    reset_search(&view, cx, "abcdef");
    let after_ab = search_point(cx, "ab");
    mouse_down(cx, after_ab, 1, Modifiers::default());
    mouse_up(cx, after_ab, 1, Modifiers::default());
    let after_abcd = search_point(cx, "abcd");
    mouse_down(
        cx,
        after_abcd,
        1,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    mouse_up(
        cx,
        after_abcd,
        1,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    view.update_in(cx, |note_window, _window, _cx| {
        assert_eq!(
            note_window.search_query.selection(),
            Some((2, 4)),
            "Shift+点击应从上一个 caret 扩展到点击位置"
        );
        assert_eq!(
            note_window.search_query.selected_text().as_deref(),
            Some("cd")
        );
    });
}
