//! 笔记内查找：面板渲染与快捷键处理。
//!
//! 匹配引擎（`TextareaState::search_session`，含 AhoCorasick 匹配与命中高亮）
//! 由 `crossh-editor` 提供；本文件只负责浮层 UI、查询输入和上下一个匹配的分发。

use crossh_core::i18n::text;
use crossh_core::text_editing::{EditingKeystroke, TextEditingState, handle_text_editing_key};
use crossh_ui::{icons, motion, theme};
use crossh_ui_component::{Button, ButtonSize, ButtonVariant, TextPointerEvent, filter_text_input};
use gpui::{
    AnimationExt, AnyElement, ClipboardItem, Context, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Styled, Window, div, px,
};

use super::FIND_CONTEXT;
use super::window::{EDITOR_PADDING_X, EDITOR_PADDING_Y, NoteWindow, apply_pointer_selection};

impl NoteWindow {
    /// 替换编辑器内容前必须重置查找。
    ///
    /// 匹配是针对旧文本算的，文本一变，旧匹配区间就会落在错误的位置上。
    /// 只清 UI 状态不够——编辑器里的 `search_session.open` 也得关掉，
    /// 否则残留的高亮会被画到新笔记的任意位置上。
    pub(super) fn reset_find(&mut self, cx: &mut Context<Self>) {
        self.find_open = false;
        self.find_query = TextEditingState::new(String::new());
        self.content_state
            .update(cx, |state, cx| state.close_search(cx));
    }

    /// 开/关查找面板。开启时把编辑器里选中的文本预填进查询框（编辑器惯例）。
    pub(super) fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = !self.find_open;
        if self.find_open {
            let selected = self.content_state.read(cx).selected_value().to_string();
            if !selected.is_empty() {
                self.find_query = TextEditingState::new(selected);
            }
            // 通知编辑器打开匹配会话（高亮由它绘制）。
            self.content_state
                .update(cx, |state, cx| state.open_search(false, cx));
            self.apply_find_query(cx);
            window.focus(&self.find_focus, cx);
        } else {
            self.reset_find(cx);
            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find_open {
            return;
        }
        self.reset_find(cx);
        window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// 把查询文本推给编辑器匹配引擎。每次输入都重算匹配并高亮。
    pub(super) fn apply_find_query(&mut self, cx: &mut Context<Self>) {
        let query = self.find_query.value.clone();
        self.content_state.update(cx, |state, cx| {
            state.set_search_query(query, /* case_insensitive */ true, cx)
        });
    }

    /// 跳到下一个匹配，并把命中处选中。无匹配时不动编辑器。
    pub(super) fn find_next(&mut self, cx: &mut Context<Self>) {
        let range = self
            .content_state
            .update(cx, |state, cx| state.next_search_match(cx));
        if let Some(range) = range {
            self.content_state.update(cx, |state, cx| {
                state.set_selected_range(range, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn find_prev(&mut self, cx: &mut Context<Self>) {
        let range = self
            .content_state
            .update(cx, |state, cx| state.previous_search_match(cx));
        if let Some(range) = range {
            self.content_state.update(cx, |state, cx| {
                state.set_selected_range(range, cx);
            });
        }
        cx.notify();
    }

    /// 查找框的键盘处理：Enter/Shift+Enter 翻匹配由 FIND_CONTEXT 的键位处理；
    /// 这里只接管文本编辑（输入、删除、Esc 冒泡截断），语义与列表搜索框一致。
    pub(super) fn handle_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        if ks.key == "escape" {
            // Escape 关面板而不是关窗：查找框是 NOTE_WINDOW_CONTEXT/Input 的
            // 兄弟上下文，Esc 冒泡到窗口会被当作关窗请求。
            self.close_find(window, cx);
            cx.stop_propagation();
            return;
        }
        let primary = ks.modifiers.control || ks.modifiers.platform;
        let paste_text = if primary && ks.key == "v" {
            cx.read_from_clipboard()
                .and_then(|item| item.text().map(|s| s.to_string()))
        } else {
            None
        };
        let editing_ks = EditingKeystroke {
            key: ks.key.clone(),
            key_char: ks.key_char.clone(),
            control: ks.modifiers.control,
            platform: ks.modifiers.platform,
            shift: ks.modifiers.shift,
        };
        let result =
            handle_text_editing_key(&mut self.find_query, &editing_ks, paste_text.as_deref());
        if let Some(text) = result.copy_text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if result.handled {
            self.apply_find_query(cx);
            cx.notify();
            cx.stop_propagation();
        }
    }

    /// 查找框鼠标选区：查询文本未变，不重跑匹配，只更新光标/选区。
    pub(super) fn handle_find_pointer(
        &mut self,
        event: &TextPointerEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if apply_pointer_selection(&mut self.find_query, event) {
            cx.notify();
        }
    }

    /// 查找面板浮层：查询框 + 匹配计数 + 上一个/下一个/关闭。
    /// 宽度按当前编辑区可用宽度钳制（视口减列表占宽再减左右边距），
    /// 窄窗下不再以固定 320px 盖住大半个编辑器。
    pub(super) fn render_find_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport_width: f32 = window.viewport_size().width.into();
        let editor_width = (viewport_width - self.visible_list_width(viewport_width)).max(0.);
        let panel_width =
            super::nav::clamped_find_panel_width(editor_width - EDITOR_PADDING_X * 2.);
        let session = self.content_state.read(cx).search_session();
        let total = session.matcher.matched_ranges().len();
        let current = session.matcher.current_match_index() + 1;
        let counter = if total == 0 {
            if self.find_query.value.is_empty() {
                String::new()
            } else {
                text("note.find.no_matches")
            }
        } else {
            rust_i18n::t!("note.find.counter", current = current, total = total).to_string()
        };

        div()
            .id("note-find-panel")
            .absolute()
            .top(px(EDITOR_PADDING_Y))
            .right(px(EDITOR_PADDING_X))
            .w(px(panel_width))
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .p(px(theme::SPACE_2))
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border_strong())
            .shadow(theme::elevation_mid())
            .child(self.render_find_input(counter, cx))
            .child(self.render_find_actions(total, cx))
            .with_animation("note-find-enter", motion::enter_popover(), |el, t| {
                el.opacity(t).mt(px((1.0 - t) * theme::SPACE_1))
            })
            .into_any_element()
    }

    /// 查询输入行：文本框 + 匹配计数。
    fn render_find_input(&self, counter: String, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(
                filter_text_input(
                    "note-find-input",
                    self.find_focus.clone(),
                    self.find_query.value.clone(),
                    text("note.find.placeholder"),
                    self.find_query.ime_marked_text.clone(),
                    self.find_query.selection(),
                    self.find_query.cursor,
                )
                .entity(cx.entity())
                .key_context(FIND_CONTEXT)
                .on_key_down(cx.listener(Self::handle_find_key))
                .on_pointer_select(cx.listener(Self::handle_find_pointer)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme::muted_text())
                    .child(counter),
            )
            .into_any_element()
    }

    /// 操作行：上一个 / 下一个 / 关闭。
    fn render_find_actions(&self, total: usize, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(theme::SPACE_1))
            .child(
                Button::new("note-find-prev")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .icon(
                        icons::icon(icons::IconName::ArrowUp, 13.).text_color(theme::muted_text()),
                    )
                    .tooltip(text("note.find.previous"))
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.find_prev(cx))),
            )
            .child(
                Button::new("note-find-next")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .icon(
                        icons::icon(icons::IconName::ArrowDown, 13.)
                            .text_color(theme::muted_text()),
                    )
                    .tooltip(text("note.find.next"))
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.find_next(cx))),
            )
            .child(
                Button::new("note-find-close")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .icon(icons::icon(icons::IconName::X, 13.).text_color(theme::muted_text()))
                    .tooltip(text("note.find.close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
            )
            .into_any_element()
    }
}
