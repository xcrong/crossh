use gpui::{Div, Refineable as _, Role, StyleRefinement, Styled, div};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RoleOverride {
    #[default]
    Implicit,
    Presentational,
    Role(Role),
}

impl RoleOverride {
    pub fn resolve(self, default: impl FnOnce() -> Role) -> Option<Role> {
        match self {
            Self::Implicit => Some(default()),
            Self::Presentational => None,
            Self::Role(role) => Some(role),
        }
    }
}
impl From<Role> for RoleOverride {
    fn from(role: Role) -> Self {
        Self::Role(role)
    }
}
impl From<Option<Role>> for RoleOverride {
    fn from(role: Option<Role>) -> Self {
        role.map_or(Self::Presentational, Self::Role)
    }
}

/// A row that centers its children on the cross axis.
///
/// See [`StyledExt::h_flex`] for the cross-axis rule, which is not symmetric
/// with [`v_flex`].
pub fn h_flex() -> Div {
    div().h_flex()
}

/// A column whose children stretch across the cross axis.
///
/// See [`StyledExt::v_flex`] for the cross-axis rule, which is not symmetric
/// with [`h_flex`].
pub fn v_flex() -> Div {
    div().v_flex()
}

#[cfg_attr(
    any(feature = "inspector", debug_assertions),
    gpui_macros::derive_inspector_reflection
)]
pub trait StyledExt: Styled + Sized {
    fn refine_style(mut self, style: &StyleRefinement) -> Self {
        self.style().refine(style);
        self
    }

    /// Lays children out in a row, centered on the cross axis.
    ///
    /// The centering is the desktop default for a row of controls — an icon
    /// beside its label lines up without either side asking for it — but it is
    /// **not** the mirror image of [`Self::v_flex`], which leaves the cross axis
    /// stretching. A column placed in a row therefore does not take the row's
    /// height: it takes its content's height and is centered inside the row.
    /// When its content is taller than the row, it overflows equally above and
    /// below, so the column's header is pushed off the top edge and clipped.
    ///
    /// Give a full-height column `h_full()` (or the row `items_start()` /
    /// `items_stretch()`) whenever the child owns a header, a footer, or a
    /// scroll region that has to resolve against the row's height.
    ///
    /// ```
    /// use gpui_base::StyledExt as _;
    /// use gpui::{ParentElement as _, Styled as _, div};
    ///
    /// // A sidebar beside a detail pane, both spanning the full height.
    /// div().h_flex().size_full().child(div().w_64().h_full());
    /// ```
    fn h_flex(self) -> Self {
        self.flex().flex_row().items_center()
    }

    /// Lays children out in a column, stretching them across the cross axis.
    ///
    /// Unlike [`Self::h_flex`] this installs no cross-axis alignment, so a child
    /// without a width fills the column. See `h_flex` for the asymmetry.
    fn v_flex(self) -> Self {
        self.flex().flex_col()
    }
}

impl<E: Styled> StyledExt for E {}

#[cfg(any(feature = "inspector", debug_assertions))]
pub fn styled_ext_reflection_methods<T: Styled + 'static>()
-> Vec<gpui::inspector_reflection::FunctionReflection<T>> {
    styled_ext_reflection::methods::<T>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, TestAppContext,
        Window, px,
    };

    fn column(selector: &'static str, height: f32) -> Div {
        div()
            .w(px(20.))
            .h(px(height))
            .flex_shrink_0()
            .debug_selector(move || selector.to_string())
    }

    struct CrossAxisTest;

    impl Render for CrossAxisTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(200.))
                .h(px(100.))
                .child(
                    h_flex()
                        .size_full()
                        .child(column("row-child", 40.))
                        .child(column("row-overflowing-child", 140.))
                        .child(
                            div()
                                .w(px(20.))
                                .debug_selector(|| "row-stretch".to_string()),
                        ),
                )
                .child(
                    v_flex().size_full().child(
                        div()
                            .h(px(20.))
                            .debug_selector(|| "col-stretch".to_string()),
                    ),
                )
        }
    }

    /// `h_flex` centers on the cross axis while `v_flex` leaves the default
    /// stretch. The asymmetry is deliberate but easy to trip over, so lock it.
    #[gpui::test]
    fn h_flex_centers_and_v_flex_stretches_on_the_cross_axis(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| CrossAxisTest);
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });

        // A shorter child of a 100px row sits at (100 - 40) / 2, not at the top,
        // and a height-less child keeps its content height instead of filling.
        let child = cx.debug_bounds("row-child").unwrap();
        assert_eq!(child.top(), px(30.));
        assert_eq!(cx.debug_bounds("row-stretch").unwrap().size.height, px(0.));

        // And a child taller than the row is centered too, so its top — a
        // column's header, in a real layout — is pushed off the top edge.
        let overflowing = cx.debug_bounds("row-overflowing-child").unwrap();
        assert_eq!(overflowing.top(), px(-20.));

        // A width-less child of a column does fill the cross axis.
        assert_eq!(cx.debug_bounds("col-stretch").unwrap().size.width, px(200.));
    }
}
