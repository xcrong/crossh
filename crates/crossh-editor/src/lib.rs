//! Behavior and infrastructure foundations for GPUI applications.
//!
//! Primitives deliberately avoid presentation styles. Layout, positioning,
//! colors, sizing, and motion belong to applications or the
//! `gpui-component` façade.

pub mod actions;
// 导出面按 README 仅 `Textarea` / `TextView`（文本必需）：`animation` 是滚动条内部曲线，
// 不对外；`number_input` 仅测试保留（`state.rs` 步进单测），生产代码不用。
mod animation;
#[doc(hidden)]
pub mod async_util;
mod auto_scroll;
mod element_ext;
mod geometry;
mod global_state;
mod history;
pub mod input;
#[cfg(test)]
mod number_input;
mod scrollable_mask;
mod scrollbar;
mod state_style;
mod styled;
pub mod text;
mod text_boundary;
mod text_selection;
pub mod theme;
pub mod theme_tokens;

pub use auto_scroll::AutoScroll;
pub use element_ext::ElementExt;
pub use geometry::*;
pub use global_state::{DeferredPopover, GlobalState};
pub use history::HistoryItem;
pub use input::{InputBase, InputStyles, Textarea};
#[cfg(test)]
pub use number_input::{NumberStep, StepAction, step_value};
pub use scrollbar::{
    Scrollbar, ScrollbarAxis, ScrollbarEntrance, ScrollbarHandle, ScrollbarMode, ScrollbarMotion,
    ScrollbarStyles, ScrollbarThumbStyle, ScrollbarTrackStyle,
};
pub use state_style::StateStyle;
#[cfg(any(feature = "inspector", debug_assertions))]
pub use styled::styled_ext_reflection_methods;
pub use styled::{RoleOverride, StyledExt, h_flex, v_flex};
pub use text::{
    MarkdownExtensions, MarkdownNode, MarkdownPlugin, SelectionFormat, TableData, Text, TextView,
    TextViewState, TextViewStyle, markdown,
};
pub use text_selection::{
    TextSelection, TextSelectionContentKey, TextSelectionCoverage, TextSelectionEndpoint,
    TextSelectionEvent, TextSelectionHandle, TextSelectionLayer, TextSelectionProjection,
    TextSelectionRegistration, TextSelectionRun, TextSelectionScopeId, TextSelectionSnapshot,
    TextSelectionWindowPoints,
};
pub use theme::{ScrollbarTheme, Theme, ThemeAppearance};
pub use theme_tokens::{
    ColorTokens, RadiusTokens, SemanticThemeTokens, ShadowTokens, SpacingTokens, TextStyleToken,
    TypographyTokens,
};

use gpui::App;

/// Initializes global infrastructure owned by the base layer.
pub fn init(cx: &mut App) {
    let _ = Theme::global_mut(cx);
    GlobalState::init(cx);
    input::init(cx);
    text::init(cx);
}
