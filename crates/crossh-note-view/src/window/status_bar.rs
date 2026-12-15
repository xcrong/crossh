//! 状态栏渲染：标题/计数徽标与新建/保存/撤销/删除/预览动作。
//!
//! 从 `window.rs` 拆出——状态栏只读窗口状态、只调用既有动作方法，
//! 与窗口的列表/编辑器逻辑无关，单独成文件后 `window.rs` 仍保持在
//! `scripts/check-architecture.sh` 的 2000 行上限内。

use crossh_core::i18n::text;
use crossh_ui::{icons, theme};
use crossh_ui_component::{
    BadgeTone, Button, ButtonSize, ButtonVariant, StatusBar, StatusMetric, status_divider,
};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};

use super::NoteWindow;

/// 状态栏一帧所需的派生状态；集中算好，左右两段渲染只读它。
struct NoteStatusState {
    total: usize,
    pinned: usize,
    char_count: usize,
    dirty: bool,
    save_disabled: bool,
    title: String,
    delete_armed: bool,
    undo_armed: bool,
}

impl NoteWindow {
    pub(super) fn render_status_bar(&self, _window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let state = NoteStatusState {
            total: self.notes.len(),
            pinned: self.notes.iter().filter(|n| n.pinned).count(),
            // `len_chars()` 是 O(1) 的树长度，不扫全文（早前是 `value().chars().count()`，
            // 每帧把整篇正文物化再数一遍）。
            char_count: self.content_state.read(cx).text().len_chars(),
            dirty: self.is_dirty(cx),
            save_disabled: self.is_save_disabled(cx),
            title: self.status_title(cx),
            // 删除二次确认进行中：在状态栏明示“再按一次确认删除”。
            delete_armed: self.selected_id.is_some() && self.pending_delete_id == self.selected_id,
            // 软删后可撤销：与“再按一次确认删除”同一处表达状态，不引入 Toast/弹窗。
            undo_armed: self.pending_restore_id.is_some(),
        };
        let left = self.render_note_status_left(&state, cx);
        let actions = self.render_note_status_actions(&state, cx);

        StatusBar::new("note-status-bar")
            .child(left)
            .child(actions)
            .into_any_element()
    }

    /// 状态栏左段：图标、标题，以及按状态顺序追加的度量徽标。
    fn render_note_status_left(
        &self,
        state: &NoteStatusState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut left = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(icons::icon(icons::IconName::FileText, 13.).text_color(theme::accent()))
            .child(
                div()
                    .min_w_0()
                    .max_w(px(240.))
                    .truncate()
                    .text_color(theme::text())
                    .child(SharedString::from(state.title.clone())),
            );
        if state.total > 0 {
            // 标题与计数之间用共享竖线分隔：28px 底栏内标题是身份、其余是状态。
            left = left.child(status_divider()).child(
                StatusMetric::new(
                    rust_i18n::t!("note.status.note_count", count = state.total).to_string(),
                )
                .tone(BadgeTone::Neutral),
            );
        }
        if state.pinned > 0 {
            // 置顶计数用 Pin 图标 + 纯数字，不用 emoji（渲染随字体漂移、与图标语言不一致）。
            left = left.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .text_xs()
                    .text_color(theme::accent())
                    .child(icons::icon(icons::IconName::Pin, 11.).text_color(theme::accent()))
                    .child(state.pinned.to_string()),
            );
        }
        if state.dirty {
            left =
                left.child(StatusMetric::new(text("note.status.unsaved")).tone(BadgeTone::Warning));
        }
        // 把一篇已有笔记的正文删空了：自动保存静默（不写库、也不删库），只留下永久的
        // 「未保存」+ 灰保存按钮，用户读不出原因。用 muted 而非红色：这还不是错误，
        // 而是「当前不会被写库」的解释（主动保存的解释走 `persist_error`）。
        // 按 ⌘S 后横幅说的是同一句文案，这条就让位——两份并排出现只是重复。
        if self.is_clearing_existing_note(cx)
            && self.persist_error_code.as_deref() != Some("empty_content")
        {
            left = left.child(
                div()
                    .id("note-empty-hint")
                    .debug_selector(|| "note-empty-hint".into())
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme::muted_text())
                    .child(text("note.error.empty_content")),
            );
        }
        if state.delete_armed {
            left = left.child(
                StatusMetric::new(text("note.status.confirm_delete")).tone(BadgeTone::Danger),
            );
        }
        if state.undo_armed {
            left = left.child(
                StatusMetric::new(text("note.status.deleted_undoable")).tone(BadgeTone::Warning),
            );
        }
        if self.preview {
            left = left.child(StatusMetric::new(text("note.action.preview")).tone(BadgeTone::Info));
        } else if state.char_count > 0 {
            left = left.child(
                StatusMetric::new(
                    rust_i18n::t!("note.status.char_count", count = state.char_count).to_string(),
                )
                .tone(BadgeTone::Neutral),
            );
        }
        left
    }

    /// 状态栏右段：新建 / 保存 /（可撤销时）撤销 / 删除 / 预览。
    fn render_note_status_actions(
        &self,
        state: &NoteStatusState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut actions = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1));
        // 紧凑布局里列表默认藏着：状态栏给一个展开/收起按钮，否则搜索与切换笔记无入口。
        if self.compact_layout {
            actions = actions.child(
                Button::new("note-status-toggle-list")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .selected(self.compact_list_open)
                    .icon(icons::icon(icons::IconName::PanelLeft, 13.).text_color(
                        if self.compact_list_open {
                            theme::accent()
                        } else {
                            theme::muted_text()
                        },
                    ))
                    .tooltip(text("note.action.toggle_list"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_compact_list(cx))),
            );
        }
        let mut actions = actions
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1))
            .child(
                Button::new("note-status-new")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .icon(icons::icon(icons::IconName::Plus, 13.).text_color(theme::muted_text()))
                    .tooltip(text("note.action.new_note"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_note(window, cx))),
            )
            .child(
                Button::new("note-status-save")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .icon(icons::icon(icons::IconName::Save, 13.).text_color(
                        if state.dirty && !state.save_disabled {
                            theme::accent()
                        } else {
                            theme::muted_text()
                        },
                    ))
                    .tooltip(text("note.action.save"))
                    .disabled(state.save_disabled)
                    .on_click(cx.listener(|this, _, window, cx| this.save_current(window, cx))),
            );
        // 软删后**额外**多一个撤销位，而不是用它替换删除按钮：`pending_restore_id`
        // 会一直留到下次删除、切换选中笔记或撤销为止，替换的话鼠标用户在整个会话里
        // 都点不到删除（⌘D 只绑在编辑器的 Input context，列表侧没有入口）。
        // 代价只是多一个 22px 图标位。
        if state.undo_armed
            && let Some(id) = self.pending_restore_id
        {
            actions = actions.child(
                // Button 本身不带 `debug_selector`（那是 gpui 的 Element 能力），包一层
                // div 只为让测试能断言「撤销按钮在/不在」。
                div()
                    .debug_selector(|| "note-status-undo".into())
                    .flex_shrink_0()
                    .child(
                        Button::new("note-status-undo")
                            .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                            .variant(ButtonVariant::Ghost)
                            .icon(
                                icons::icon(icons::IconName::RefreshCw, 13.)
                                    .text_color(theme::accent()),
                            )
                            .tooltip(text("note.action.undo_delete"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.undo_delete(id, window, cx)
                            })),
                    ),
            );
        }
        actions
            .child(self.render_note_status_delete_button(state, cx))
            .child(self.render_note_status_preview_button(cx))
    }

    fn render_note_status_delete_button(
        &self,
        state: &NoteStatusState,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new("note-status-delete")
            .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
            // 二次确认进行中变红，松手即 UI 级确认（无弹窗）。
            .variant(if state.delete_armed {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Ghost
            })
            .icon(
                icons::icon(icons::IconName::Trash, 13.).text_color(if state.delete_armed {
                    theme::canvas()
                } else {
                    theme::muted_text()
                }),
            )
            .tooltip(if state.delete_armed {
                text("note.action.confirm_delete")
            } else {
                text("note.action.delete")
            })
            .disabled(self.selected_id.is_none())
            .on_click(cx.listener(|this, _, window, cx| this.delete_current(window, cx)))
    }

    fn render_note_status_preview_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("note-status-preview")
            .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
            .variant(ButtonVariant::Ghost)
            .selected(self.preview)
            .icon(if self.preview {
                icons::icon(icons::IconName::Pencil, 13.).text_color(theme::accent())
            } else {
                icons::icon(icons::IconName::FileText, 13.).text_color(theme::muted_text())
            })
            .tooltip(if self.preview {
                text("note.action.edit")
            } else {
                text("note.action.preview")
            })
            .on_click(cx.listener(|this, _, window, cx| this.toggle_preview(window, cx)))
    }
}
