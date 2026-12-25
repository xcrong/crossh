//! 共享单行可编辑输入实体：选区、IME、剪贴板与指针选择逻辑集中在此，
//! 避免设置页与链接预览各自维护一份 `EntityInputHandler` 样板。

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    Bounds, ClipboardEntry, ClipboardItem, Context, EntityInputHandler, FocusHandle, IntoElement,
    KeyDownEvent, ParentElement as _, Pixels, Render, Styled as _, UTF16Selection, Window, div,
    point, px,
};

use crossh_core::input_handler::{
    editing_mark_text, editing_marked_range, editing_replace, editing_selected_range,
    editing_unmark,
};
use crossh_core::text_editing::{
    EditingKeystroke, TextEditingState, byte_index_for_utf16, handle_text_editing_key, utf16_len,
    utf16_offset_for_byte, utf16_slice,
};
use crossh_ui::theme;
use crossh_ui::widgets::ime_caret_bounds;

use crate::text_input::{TextInput, TextPointerEvent, TextPointerPhase, text_offset_for_point};

pub type LineInputSubmitHandler = Rc<dyn Fn(&mut LineInput, &mut Window, &mut Context<LineInput>)>;
pub type LineInputSanitizer = Rc<dyn Fn(&str) -> String>;

pub struct LineInput {
    id: &'static str,
    state: TextEditingState,
    focus: FocusHandle,
    last_text_bounds: Option<Bounds<Pixels>>,
    placeholder: gpui::SharedString,
    text_size: Pixels,
    padding_x: Pixels,
    fixed_width: Option<Pixels>,
    flex_1: bool,
    sanitizer: Option<LineInputSanitizer>,
    on_submit: Option<LineInputSubmitHandler>,
}

impl LineInput {
    pub fn new(id: &'static str, initial: &str, cx: &mut Context<Self>) -> Self {
        Self {
            id,
            state: TextEditingState::new(initial),
            focus: cx.focus_handle(),
            last_text_bounds: None,
            placeholder: gpui::SharedString::default(),
            text_size: px(12.),
            padding_x: px(10.),
            fixed_width: None,
            flex_1: false,
            sanitizer: None,
            on_submit: None,
        }
    }

    pub fn placeholder(mut self, placeholder: impl Into<gpui::SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn text_size(mut self, size: Pixels) -> Self {
        self.text_size = size;
        self
    }

    pub fn padding_x(mut self, padding: Pixels) -> Self {
        self.padding_x = padding;
        self
    }

    pub fn fixed_width(mut self, width: Pixels) -> Self {
        self.fixed_width = Some(width);
        self
    }

    pub fn flex_1(mut self) -> Self {
        self.flex_1 = true;
        self
    }

    pub fn set_sanitizer(&mut self, sanitizer: LineInputSanitizer) {
        self.sanitizer = Some(sanitizer);
    }

    pub fn set_on_submit(&mut self, handler: LineInputSubmitHandler) {
        self.on_submit = Some(handler);
    }

    pub fn text(&self) -> String {
        self.state.value.clone()
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.state = TextEditingState::new(text);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text("", cx);
    }

    fn apply_sanitizer(&mut self) -> bool {
        let Some(sanitize) = self.sanitizer.as_ref() else {
            return false;
        };
        let filtered = sanitize(&self.state.value);
        if filtered == self.state.value {
            return false;
        }
        self.state = TextEditingState::new(filtered);
        true
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key == "enter" || keystroke.key == "return" {
            if let Some(handler) = self.on_submit.clone() {
                handler(self, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        let primary = keystroke.modifiers.control || keystroke.modifiers.platform;
        let paste_text = if primary && keystroke.key == "v" {
            cx.read_from_clipboard().and_then(|item| {
                item.into_entries().find_map(|entry| match entry {
                    ClipboardEntry::String(value) => Some(value.text),
                    _ => None,
                })
            })
        } else {
            None
        };
        let editing = EditingKeystroke {
            key: keystroke.key.clone(),
            key_char: keystroke.key_char.clone(),
            control: keystroke.modifiers.control,
            platform: keystroke.modifiers.platform,
            shift: keystroke.modifiers.shift,
        };
        let result = handle_text_editing_key(&mut self.state, &editing, paste_text.as_deref());
        if let Some(text) = result.copy_text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        let sanitized = self.apply_sanitizer();
        if result.handled || sanitized {
            cx.notify();
            cx.stop_propagation();
        }
    }

    fn handle_pointer(
        &mut self,
        event: &TextPointerEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event.phase, TextPointerPhase::Up) {
            self.last_text_bounds = Some(event.text_bounds);
        }
        let changed = match event.phase {
            TextPointerPhase::Down => {
                self.state
                    .pointer_down(event.byte_offset, event.extend, event.click_count)
            }
            TextPointerPhase::Drag => self.state.pointer_drag(event.byte_offset),
            TextPointerPhase::Up => self.state.pointer_up(),
        };
        if changed {
            cx.notify();
        }
    }
}

impl EntityInputHandler for LineInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        Some(utf16_slice(&self.state.value, range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = editing_selected_range(&self.state);
        Some(UTF16Selection {
            range: selection.range,
            reversed: selection.reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        editing_marked_range(&self.state)
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        editing_unmark(&mut self.state);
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
        editing_replace(&mut self.state, replacement_range, text);
        self.apply_sanitizer();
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
        editing_mark_text(&mut self.state, new_text);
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
        self.last_text_bounds = Some(Bounds {
            origin: point(
                element_bounds.origin.x + self.padding_x,
                element_bounds.origin.y,
            ),
            size: element_bounds.size,
        });
        let cursor = byte_index_for_utf16(&self.state.value, range.start);
        Some(ime_caret_bounds(
            window,
            element_bounds,
            &self.state.value[..cursor],
            self.text_size,
            self.padding_x,
            px(0.),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_text_bounds?;
        let offset = text_offset_for_point(
            window,
            &self.state.value,
            point.x - bounds.origin.x,
            self.text_size,
        );
        Some(utf16_offset_for_byte(&self.state.value, offset))
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(utf16_len(&self.state.value))
    }
}

impl Render for LineInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.state.value.is_empty();
        let input = TextInput::new(self.id, self.focus.clone())
            .value(self.state.value.clone())
            .placeholder(self.placeholder.clone())
            .ime_marked_text(self.state.ime_marked_text.clone())
            .selection(self.state.selection())
            .cursor(self.state.cursor)
            .text_color(if empty {
                theme::faint_text()
            } else {
                theme::text()
            })
            .bg(theme::canvas())
            .height(px(28.))
            .padding_x(self.padding_x)
            .text_size(self.text_size)
            .entity(cx.entity())
            .on_key_down(cx.listener(Self::handle_key))
            .on_pointer_select(cx.listener(Self::handle_pointer));
        if let Some(width) = self.fixed_width {
            div().w(width).child(input.full_width()).into_any_element()
        } else if self.flex_1 {
            input.flex_1().into_any_element()
        } else {
            input.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui::prelude::*;
    use gpui::{
        Context, Entity, EntityInputHandler, InputEvent, KeyDownEvent, Keystroke, Modifiers,
        Render, TestAppContext, Window, WindowHandle, div, px, size,
    };

    use super::LineInput;

    struct InputHost {
        input: Entity<LineInput>,
    }

    impl Render for InputHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.input.clone())
        }
    }

    /// 复刻 gpui_platform_macos 的按键投递：回调未截断（propagate）时，
    /// 同一按键会再经 inputContext → insertText → replace_text_in_range 插入一次。
    fn type_char(
        window: &WindowHandle<InputHost>,
        input: &Entity<LineInput>,
        cx: &mut TestAppContext,
        ch: &str,
    ) -> bool {
        let propagate = cx
            .update_window((*window).into(), |_, window, cx| {
                window
                    .dispatch_event(
                        KeyDownEvent {
                            keystroke: Keystroke {
                                key: ch.into(),
                                key_char: Some(ch.into()),
                                modifiers: Modifiers::default(),
                            },
                            is_held: false,
                            prefer_character_input: false,
                        }
                        .to_platform_input(),
                        cx,
                    )
                    .propagate
            })
            .unwrap();
        if propagate {
            cx.update_window((*window).into(), |_, window, cx| {
                input.update(cx, |input, cx| {
                    input.replace_text_in_range(None, ch, window, cx);
                });
            })
            .unwrap();
        }
        propagate
    }

    #[gpui::test]
    fn handled_key_stops_propagation(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(320.), px(120.)), |window, cx| {
            let input = cx.new(|cx| {
                let mut input = LineInput::new("test-line-input", "", cx);
                input.set_sanitizer(Rc::new(|value| {
                    value
                        .chars()
                        .filter(|ch| ch.is_ascii_digit())
                        .take(4)
                        .collect()
                }));
                input
            });
            let focus = input.read(cx).focus.clone();
            window.focus(&focus, cx);
            InputHost { input }
        });
        cx.run_until_parked();
        let input = window.read_with(cx, |host, _| host.input.clone()).unwrap();

        // 回归：逐键输入 5、0 各一次，旧实现会变成 5500。
        assert!(!type_char(&window, &input, cx, "5"));
        assert!(!type_char(&window, &input, cx, "0"));
        cx.run_until_parked();
        let text = window
            .read_with(cx, |host, cx| host.input.read(cx).text())
            .unwrap();
        assert_eq!(text, "50");

        // 被 sanitizer 过滤掉的字符同样已消费，不得再由平台 IME 插入。
        assert!(!type_char(&window, &input, cx, "a"));
        cx.run_until_parked();
        let text = window
            .read_with(cx, |host, cx| host.input.read(cx).text())
            .unwrap();
        assert_eq!(text, "50");
    }
}
