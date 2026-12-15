use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, IntoElement, ParentElement, RenderOnce, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use crossh_ui_base::{BaseButton, next_state};

use crate::theme;

/// Handler invoked when the switch is clicked, carrying the new on/off state.
type ToggleHandler = Rc<dyn Fn(bool, &ClickEvent, &mut Window, &mut App)>;

/// A stateless on/off switch with an animatable-looking pill track and knob.
///
/// The component only renders the visual state given by [`ToggleSwitch::on`];
/// the owning feature decides the new state and persists it in its handler.
#[derive(IntoElement)]
pub struct ToggleSwitch {
    id: ElementId,
    on: bool,
    on_toggle: Option<ToggleHandler>,
}

impl ToggleSwitch {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            on: false,
            on_toggle: None,
        }
    }

    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    pub fn on_toggle(
        mut self,
        on_toggle: impl Fn(bool, &ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(on_toggle));
        self
    }
}

impl RenderOnce for ToggleSwitch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let new_state = next_state(self.on);
        // 行为归地基：keyed 焦点 + tab_stop + Enter/Space 原生合成 click，
        // 与 Button 共用同一条键盘通路（见 Button 的 apply_to 用法）。
        let mut behavior = BaseButton::new(self.id.clone());
        if let Some(on_toggle) = self.on_toggle {
            behavior =
                behavior.on_click(move |event, window, cx| on_toggle(new_state, event, window, cx));
        }
        let focus = behavior.focus_handle(window, cx);
        let focused = focus.is_focused(window);
        let mut track = behavior
            .apply_to(
                div()
                    .w(px(40.))
                    .h(px(22.))
                    .p(px(3.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .border_1()
                    .border_color(if self.on {
                        theme::accent()
                    } else {
                        theme::border_strong()
                    })
                    .bg(if self.on {
                        theme::accent()
                    } else {
                        theme::raised()
                    }),
                &focus,
            )
            // 焦点环与 Button 一致：聚焦时描边换 focus_ring。
            .when(focused, |track| track.border_color(theme::focus_ring()));
        track = if self.on {
            track.justify_end()
        } else {
            track.justify_start()
        };
        track.child(div().w(px(16.)).h(px(16.)).rounded_full().bg(if self.on {
            theme::canvas()
        } else {
            theme::muted_text()
        }))
    }
}
