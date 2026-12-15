//! Overlay entrance motion shared by dialogs, popovers and toasts.
//!
//! GPUI's [`AnimationExt`](gpui::AnimationExt) automatically renders the end
//! state when `App::reduce_motion` is set, so callers never need to branch on
//! the accessibility preference themselves. Durations stay short (120–200 ms)
//! because these animate every time a transient surface appears.

use std::time::Duration;

use gpui::{Animation, ease_out_quint};

/// Menus, dropdowns, tooltips: fast enough to feel instant.
pub const POPOVER_MS: u64 = 120;
/// Modal dialogs, command palette, scratch/link overlays.
pub const OVERLAY_MS: u64 = 180;
/// Toasts slide in slightly slower so the eye can catch them.
pub const TOAST_MS: u64 = 200;

fn ease_out(duration_ms: u64) -> Animation {
    Animation::new(Duration::from_millis(duration_ms)).with_easing(ease_out_quint())
}

/// Entrance for popovers (context menus, dropdown panels).
pub fn enter_popover() -> Animation {
    ease_out(POPOVER_MS)
}

/// Entrance for centered overlays (modal cards, command palette, scratch).
pub fn enter_overlay() -> Animation {
    ease_out(OVERLAY_MS)
}

/// Entrance for transient toasts.
pub fn enter_toast() -> Animation {
    ease_out(TOAST_MS)
}
