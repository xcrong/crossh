//! 单行模态输入框：容器骨架 + 横向滚动缺口，内容 children 与 `TextInput` 同源。
//!
//! 复用 `TextEditingState`（value / cursor / anchor / IME）作为单一状态源，
//! 把 `view.rs` 中 2 个 `render_*_editor` 里 90% 逐行相同的
//! `div().id(...).min_h(38).px_3.py_2.flex.items_center...` 骨架收敛到一处。
//! 空值 / 选中 / 光标三态 children 直接复用 `text_input` 的同名分支，
//! 修 IME 选中只需改 `text_input` 一处。
//! 与 `TextInput` 的差异仅剩容器层：固定 `min_h(38)` 边框骨架 +
//! 可选横向滚动（`ScrollHandle`），专门服务模态单行编辑。

use std::rc::Rc;

use crossh_ui::widgets::ime_input_canvas;
use gpui::{
    App, ElementId, Entity, EntityInputHandler, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px,
};

use crate::text_input::{
    TextRun, cursor_text_children, empty_text_children, selection_text_children,
};
use crate::theme;

type KeyHandler = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

/// 单行模态输入框：选中高亮 + placeholder + IME + 可选横向滚动。
///
/// 泛型 `V` 为 IME 输入目标实体，同 `TextInput` 通过 `entity()` 注册。
pub struct ModalField<V> {
    id: ElementId,
    focus: FocusHandle,
    state: SharedTextState,
    placeholder: Option<SharedString>,
    scroll: Option<gpui::ScrollHandle>,
    caret_height: gpui::Pixels,
    text_size: gpui::Pixels,
    entity: Option<Entity<V>>,
    on_key_down: Option<KeyHandler>,
}

/// 供 `ModalField` 内部使用的 `TextEditingState` 快照。
///
/// 为避免 `crossh-ui-component` 依赖上层 `shared::text_editing`，此处复用
/// 地基层的同名字段快照；调用方通过 `new` / `with_*` 传入即可，无需手写转换。
pub use crossh_ui_base::SharedTextState;

impl<V> ModalField<V> {
    pub fn new(id: impl Into<ElementId>, focus: FocusHandle, state: &SharedTextState) -> Self {
        Self {
            id: id.into(),
            focus,
            state: state.clone(),
            placeholder: None,
            scroll: None,
            caret_height: px(20.),
            text_size: px(14.),
            entity: None,
            on_key_down: None,
        }
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// 需要横向滚动的模态使用；无滚动的 rename/default 保持无 scroll。
    pub fn scrollable(mut self, handle: gpui::ScrollHandle) -> Self {
        self.scroll = Some(handle);
        self
    }

    pub fn entity(mut self, entity: Entity<V>) -> Self {
        self.entity = Some(entity);
        self
    }

    pub fn on_key_down(
        mut self,
        handler: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key_down = Some(Rc::new(handler));
        self
    }
}

impl<V: EntityInputHandler + 'static> IntoElement for ModalField<V> {
    type Element = gpui::ViewElement<Self>;

    #[track_caller]
    fn into_element(self) -> Self::Element {
        gpui::ViewElement::new(self)
    }
}

/// 空值态 children：与 `TextInput` 空分支同源，抽出以保持 `render` 不超 100 行。
fn push_empty_text<E: ParentElement>(
    input: E,
    focused: bool,
    caret_height: Pixels,
    ime_marked_text: &str,
    placeholder: &Option<SharedString>,
) -> E {
    let run = TextRun::new(
        focused,
        caret_height,
        SharedString::from(ime_marked_text.to_owned()),
    );
    let mut input = input;
    for child in empty_text_children(run, placeholder.clone()) {
        input = input.child(child);
    }
    input
}

/// 选中态 children：与 `TextInput` 选中分支同源。
fn push_selected_text<E: ParentElement>(
    input: E,
    focused: bool,
    caret_height: Pixels,
    value: &str,
    ime_marked_text: &str,
    selection_start: usize,
    selection_end: usize,
) -> E {
    let run = TextRun::new(
        focused,
        caret_height,
        SharedString::from(ime_marked_text.to_owned()),
    );
    let shared_value = SharedString::from(value.to_owned());
    let mut input = input;
    for child in selection_text_children(
        &shared_value,
        shared_value.clone(),
        selection_start,
        selection_end,
        run,
    ) {
        input = input.child(child);
    }
    input
}

/// 光标态 children：与 `TextInput` 光标分支同源。
fn push_cursor_text<E: ParentElement>(
    input: E,
    focused: bool,
    caret_height: Pixels,
    value: &str,
    ime_marked_text: &str,
    selection_end: usize,
) -> E {
    let run = TextRun::new(
        focused,
        caret_height,
        SharedString::from(ime_marked_text.to_owned()),
    );
    let shared_value = SharedString::from(value.to_owned());
    let mut input = input;
    for child in cursor_text_children(
        &shared_value,
        shared_value.clone(),
        Some(selection_end),
        false,
        run,
    ) {
        input = input.child(child);
    }
    input
}

impl<V: EntityInputHandler + 'static> RenderOnce for ModalField<V> {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        debug_assert!(
            self.entity.is_some(),
            "ModalField requires an entity() to register IME input"
        );
        let ModalField {
            id,
            focus,
            state,
            placeholder,
            scroll,
            caret_height,
            text_size,
            entity,
            on_key_down,
        } = self;
        let focused = focus.is_focused(window);
        let selection = state.selection();
        let (selection_start, selection_end) = state.selection_or_cursor();
        let value = state.value().to_owned();
        let ime_marked_text = state.ime_marked_text().to_owned();

        // 需要横向滚动的输入在渲染前调用 `scroll.scroll_to_item(1)` 以自动滚动到光标；
        // 此处在 render 阶段复现，保持调用点精简到一行链式调用。
        if let Some(handle) = &scroll {
            handle.scroll_to_item(1);
        }

        let mut input = div()
            .id(id)
            .w_full()
            .min_w_0()
            .min_h(px(38.))
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .bg(theme::canvas())
            .border_1()
            .border_color(theme::border_strong())
            .rounded(px(theme::RADIUS_SM))
            .relative()
            .text_size(text_size)
            .text_color(theme::text())
            .track_focus(&focus)
            .tab_stop(true)
            .focus(|style| style.border_color(theme::accent()).shadow_sm())
            .on_click({
                let focus = focus.clone();
                move |_ev, window, cx| window.focus(&focus, cx)
            });

        if let Some(handle) = scroll.clone() {
            input = input.overflow_x_scroll().track_scroll(&handle);
        }

        if on_key_down.is_some() {
            let handler = on_key_down.clone();
            input = input.on_key_down(move |ev, window, cx| {
                if let Some(h) = &handler {
                    h(ev, window, cx);
                }
            });
        }

        let mut input = if value.is_empty() {
            // 空值态与 TextInput 同源：truncate+flex 防溢出，faint 占位，IME 同源。
            push_empty_text(input, focused, caret_height, &ime_marked_text, &placeholder)
        } else if selection.is_some() {
            // 选中高亮与 TextInput 同源：边界钳制、字符有效性回退、IME 保留都在一处。
            push_selected_text(
                input,
                focused,
                caret_height,
                &value,
                &ime_marked_text,
                selection_start,
                selection_end,
            )
        } else {
            // 无选区光标态与 TextInput 同源：字符边界钳制、空片跳过都在一处。
            push_cursor_text(
                input,
                focused,
                caret_height,
                &value,
                &ime_marked_text,
                selection_end,
            )
        };

        input = input.child(ime_input_canvas(
            focus,
            entity.expect("entity required for IME input"),
        ));

        input
    }
}

#[cfg(test)]
mod tests {
    use super::SharedTextState;

    fn state(value: &str, cursor: usize, anchor: Option<usize>) -> SharedTextState {
        SharedTextState::new(value)
            .with_cursor(cursor)
            .with_anchor(anchor)
    }
    #[test]
    fn shared_state_selection_bounds() {
        let s = state("hello", 2, Some(5));
        assert_eq!(s.selection(), Some((2, 5)));
        let s2 = state("hello", 5, Some(2));
        assert_eq!(s2.selection(), Some((2, 5)));
        let s3 = state("hello", 3, Some(3));
        assert_eq!(s3.selection(), None);
        let s4 = state("hello", 3, None);
        assert_eq!(s4.selection(), None);
    }
}
