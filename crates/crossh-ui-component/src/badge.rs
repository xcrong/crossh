use gpui::{App, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled, px};

use crate::layout::h_flex;
use crate::theme;

/// Semantic color for a compact status badge.
///
/// `Success` is an alias of `Accent` (same visual); `canonical()` is the single
/// place that states the equivalence so `Badge` and `StatusMetric` stay in sync.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeTone {
    #[default]
    Neutral,
    Accent,
    Info,
    Warning,
    Danger,
    Success,
}

impl BadgeTone {
    pub(crate) fn canonical(self) -> Self {
        match self {
            Self::Success => Self::Accent,
            tone => tone,
        }
    }
}

/// A compact, non-interactive status badge.
#[derive(IntoElement)]
pub struct Badge {
    label: SharedString,
    tone: BadgeTone,
}

impl Badge {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            tone: BadgeTone::default(),
        }
    }

    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for Badge {
    fn render(self, _window: &mut gpui::Window, _cx: &mut App) -> impl IntoElement {
        // 语义徽标用同色系低透明度底 + 亮色文字，比实心色块更克制、不抢相邻内容。
        let (background, foreground): (Hsla, gpui::Rgba) = match self.tone.canonical() {
            BadgeTone::Neutral => (Hsla::from(theme::raised()), theme::muted_text()),
            BadgeTone::Accent => (Hsla::from(theme::accent()).opacity(0.16), theme::accent()),
            BadgeTone::Info => (Hsla::from(theme::info()).opacity(0.16), theme::info()),
            BadgeTone::Warning => (Hsla::from(theme::warning()).opacity(0.16), theme::warning()),
            BadgeTone::Danger => (Hsla::from(theme::danger()).opacity(0.16), theme::danger()),
            BadgeTone::Success => unreachable!("canonical() maps Success to Accent"),
        };
        h_flex()
            .flex_shrink_0()
            .justify_center()
            .px(px(6.))
            .py(px(2.))
            .rounded(px(theme::RADIUS_XS))
            .bg(background)
            .text_xs()
            .text_color(foreground)
            .child(self.label)
    }
}
