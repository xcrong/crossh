use gpui::{
    AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Styled,
    Window, div, px,
};

use crate::theme;

/// Shared bottom status-bar shell. Features own the content and interactions.
#[derive(IntoElement)]
pub struct StatusBar {
    id: ElementId,
    children: Vec<AnyElement>,
}

impl StatusBar {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            children: Vec::new(),
        }
    }

    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl RenderOnce for StatusBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .h(px(theme::STATUS_BAR_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .border_t_1()
            .border_color(theme::border())
            // 底栏用 sidebar 底，与侧栏/标签条同属 chrome 层，和主 canvas 拉开。
            .bg(theme::sidebar())
            .text_xs()
            .text_color(theme::muted_text())
            .children(self.children)
    }
}

/// 状态栏分组之间的 1px 竖分隔线，高 14px 居中。
pub fn status_divider() -> impl IntoElement {
    div()
        .w(px(1.))
        .h(px(14.))
        .flex_shrink_0()
        .bg(theme::border())
}
