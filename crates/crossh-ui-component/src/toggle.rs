use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crossh_ui_base::next_state;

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
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let new_state = next_state(self.on);
        let mut track = div()
            .id(self.id)
            .w(px(40.))
            .h(px(22.))
            .p(px(3.))
            .flex()
            .items_center()
            .rounded_full()
            .cursor_pointer()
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
            });
        track = if self.on {
            track.justify_end()
        } else {
            track.justify_start()
        };
        track = track.child(div().w(px(16.)).h(px(16.)).rounded_full().bg(if self.on {
            theme::canvas()
        } else {
            theme::muted_text()
        }));
        if let Some(on_toggle) = self.on_toggle {
            track = track.on_click(move |event, window, cx| {
                on_toggle(new_state, event, window, cx);
            });
        }
        track
    }
}
