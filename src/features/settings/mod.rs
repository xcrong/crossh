//! User settings feature.

pub(crate) mod persistence;
pub(crate) mod remote;
pub(crate) mod window;

pub(crate) use persistence::{SettingsSnapshot, load, save};
pub(crate) use window::{
    SettingsSection, is_settings_window_open, open_settings_section, toggle_settings,
};

/// Load persisted feature settings and initialize the locale during boot.
/// 返回快照供 boot 同步 GPUI 级标志（如 reduce_motion），避免二次读盘。
pub(crate) fn init() -> SettingsSnapshot {
    let snapshot = load();
    crossh_core::i18n::set_locale(snapshot.language);
    snapshot
}
