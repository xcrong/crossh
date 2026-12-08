//! 各二进制入口的公共装配：控制台挂载、日志、语言、字体回退。
//!
//! `crossh` / `crossh-git` / `crossh-note` 三个入口的前几行原来各抄一份，收敛到这里。
//! 单实例投递桥不收：三个载荷类型不同（`Option<PathBuf>` / `PathBuf` / `()`），
//! 且通道是 tokio 的（本 crate 无 tokio 依赖），硬统一反而多一层泛型。

use crate::{locale, logging, process};

/// 独立二进制公共前缀：挂回父控制台 + 初始化日志（含 panic hook），必须早于 `parse_cli`
/// （任何 warn 都要有 sink）。
/// 主二进制不用它：`--help` 等秒退路径不该初始化日志，日志在 `run_gui` 里经 `bootstrap::init` 装配。
pub fn early_init() {
    process::attach_parent_console();
    logging::init();
}

/// 跟随主应用的语言设置：只读 settings.toml 顶层 language 键
/// （缺失/非法时跟随系统，见 [`locale::persisted_locale_code`]）。
pub fn apply_persisted_locale() {
    rust_i18n::set_locale(locale::persisted_locale_code());
}

/// 字体加载失败只记日志回退系统字体，不阻断启动。
/// 取已求值的 `Result` 以保持本 crate 零 gpui（`load_fonts` 要 `&mut App`，调用方传进来）。
pub fn load_fonts_or_warn(result: Result<(), impl std::fmt::Display>) {
    if let Err(error) = result {
        log::warn!("Crossh fonts unavailable, falling back to system fonts: {error:#}");
    }
}
