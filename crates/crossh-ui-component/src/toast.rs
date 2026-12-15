use std::rc::Rc;

use gpui::{
    AnimationExt, App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use crossh_ui::icons::{self, IconName};
use crossh_ui::motion;
use crossh_ui_base::toaster_bottom_offset;

use crate::layout::h_flex;
use crate::theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastTone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

impl ToastTone {
    fn color(self) -> gpui::Rgba {
        match self {
            Self::Info => theme::info(),
            Self::Success => theme::accent(),
            Self::Warning => theme::warning(),
            Self::Error => theme::danger(),
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Info => IconName::Info,
            Self::Success => IconName::Check,
            Self::Warning => IconName::ShieldAlert,
            Self::Error => IconName::CircleX,
        }
    }
}

type DismissHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Small feedback label. Lifetime stays with the caller; by default it is
/// non-interactive, and setting `on_dismiss` makes the whole toast clickable.
#[derive(IntoElement)]
pub struct Toast {
    label: SharedString,
    tone: ToastTone,
    id: Option<ElementId>,
    on_dismiss: Option<DismissHandler>,
}

impl Toast {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            tone: ToastTone::default(),
            id: None,
            on_dismiss: None,
        }
    }

    pub fn tone(mut self, tone: ToastTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn on_dismiss(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Toast {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let color = self.tone.color();
        let base = h_flex()
            .min_w_0()
            .max_w(px(440.))
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(theme::RADIUS_MD))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::surface())
            .shadow(theme::elevation_mid())
            .text_xs()
            .text_color(theme::text())
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(icons::icon(self.tone.icon(), 14.).text_color(color)),
            )
            .child(div().min_w_0().flex_1().child(self.label));
        // 无 dismiss 时保持纯展示，与既有非交互样式一致。
        match (self.id, self.on_dismiss) {
            (Some(id), Some(handler)) => base
                .id(id)
                .cursor_pointer()
                .on_click(move |event, window, cx| handler(event, window, cx))
                .into_any_element(),
            _ => base.into_any_element(),
        }
    }
}

/// Positions stacked Toasts above the application's bottom status bar.
#[derive(IntoElement)]
pub struct Toaster {
    toasts: Vec<Toast>,
}

impl Toaster {
    pub fn new(toasts: Vec<Toast>) -> Self {
        Self { toasts }
    }
}

impl RenderOnce for Toaster {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        // 每条新提示按唯一 id（缺省时退回序号+文本）挂载动画，连续相同文案也不会吞掉入场。
        let children = self
            .toasts
            .into_iter()
            .enumerate()
            .map(|(index, toast)| {
                let anim_id = match &toast.id {
                    Some(id) => SharedString::from(format!("toast-{id}")),
                    None => SharedString::from(format!("toast-{index}-{}", toast.label)),
                };
                div()
                    .child(toast)
                    .with_animation(anim_id, motion::enter_toast(), |el, t| {
                        el.opacity(t).mt(px((1.0 - t) * 8.0))
                    })
            })
            .collect::<Vec<_>>();
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(toaster_bottom_offset(theme::STATUS_BAR_HEIGHT, 8.)))
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .px_3()
            .children(children)
    }
}
