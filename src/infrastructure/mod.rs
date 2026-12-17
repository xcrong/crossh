//! Platform and external-system integrations.

pub(crate) mod app_menu;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) mod tray;
