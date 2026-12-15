//! Shared GPUI primitives used by Crossh feature views.
//!
//! This crate is intentionally downstream of the logic crates. It contains
//! rendering helpers, icons, menus, and the application asset source only.

pub mod assets;
pub mod client_decorations;
pub mod context_menu;
pub mod icons;
pub mod linux_titlebar;
pub mod motion;
pub mod palette;
pub mod theme;
pub mod widgets;
