use gpui::{App, BoxShadow, Hsla, Rgba, hsla, px, rgb};
use terminal::theme::CrosshTheme;

use crate::palette::Rgb;

/// Crossh's visual language: a graphite command deck with a mint signal.
///
/// Color values live in `crate::palette`; this module adapts them to GPUI and
/// keeps GPUI-specific selection, focus, elevation and motion-adjacent tokens
/// next to the renderer.
pub const SIDEBAR_WIDTH: f32 = 252.0;
pub const SIDEBAR_MIN_WIDTH: f32 = 216.0;
pub const SIDEBAR_MAX_WIDTH: f32 = 360.0;
pub const SIDEBAR_RAIL_WIDTH: f32 = 44.0;
pub const TITLEBAR_HEIGHT: f32 = 42.0;
pub const TAB_HEIGHT: f32 = 40.0;
pub const STATUS_BAR_HEIGHT: f32 = 28.0;
// 侧栏单行 30px：搜索/切换同高，保留 24px 行内命中区。
pub const ROW_HEIGHT: f32 = 30.0;

// 圆角阶梯 4/8/12/16：小徽标与按键 4、控件 8、卡片 12、浮层与英雄容器 16。
pub const RADIUS_XS: f32 = 4.0;
pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 12.0;
pub const RADIUS_LG: f32 = 16.0;

// 控件高度阶梯：与 Button 的 Small/Medium/Large 一一对应，输入框与分段控件同高。
pub const CONTROL_SM: f32 = 28.0;
pub const CONTROL_MD: f32 = 32.0;
pub const CONTROL_LG: f32 = 36.0;
/// 状态栏 / 工具栏图标按钮的统一命中区（28px 状态栏内上下各留 2px）。
pub const ICON_BUTTON: f32 = 24.0;

// 间距阶梯（4 的倍数），新代码优先引用，避免散落魔法数字。
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_5: f32 = 20.0;
pub const SPACE_6: f32 = 24.0;

fn color(value: Rgb) -> Rgba {
    rgb(value.hex())
}

pub fn canvas() -> Rgba {
    color(crate::palette::canvas())
}

pub fn sidebar() -> Rgba {
    color(crate::palette::sidebar())
}

pub fn surface() -> Rgba {
    color(crate::palette::surface())
}

pub fn raised() -> Rgba {
    color(crate::palette::raised())
}

pub fn border() -> Rgba {
    color(crate::palette::border())
}

pub fn border_strong() -> Rgba {
    color(crate::palette::border_strong())
}

pub fn overlay() -> Rgba {
    color(crate::palette::overlay())
}

pub fn text() -> Rgba {
    color(crate::palette::text())
}

pub fn muted_text() -> Rgba {
    color(crate::palette::muted_text())
}

pub fn faint_text() -> Rgba {
    color(crate::palette::faint_text())
}

pub fn accent() -> Rgba {
    color(crate::palette::accent())
}

pub fn accent_hover() -> Rgba {
    color(crate::palette::accent_hover())
}

/// Background tint of an active text selection. The translucent accent keeps
/// the underlying glyphs readable while staying clearly visible on dark
/// terminal backgrounds.
pub fn selection() -> Hsla {
    Hsla::from(accent()).opacity(0.45)
}

pub fn accent_soft() -> Rgba {
    color(crate::palette::accent_soft())
}

pub fn info() -> Rgba {
    color(crate::palette::info())
}

pub fn warning() -> Rgba {
    color(crate::palette::warning())
}

pub fn danger() -> Rgba {
    color(crate::palette::danger())
}

pub fn danger_hover() -> Rgba {
    color(crate::palette::danger_hover())
}

pub fn diff_add_bg() -> Rgba {
    color(crate::palette::diff_add_bg())
}

pub fn diff_add_fg() -> Rgba {
    color(crate::palette::diff_add_fg())
}

pub fn diff_del_bg() -> Rgba {
    color(crate::palette::diff_del_bg())
}

pub fn diff_del_fg() -> Rgba {
    color(crate::palette::diff_del_fg())
}

pub fn scrim() -> Hsla {
    hsla(0.0, 0.0, 0.0, 0.62)
}

pub fn focus_ring() -> Hsla {
    Hsla::from(accent()).opacity(0.9)
}

/// Translucent white state layer for hover on any surface (does not depend on
/// the underlying elevation step the way opaque fills do).
pub fn hover_layer() -> Hsla {
    hsla(0.0, 0.0, 1.0, 0.06)
}

/// Pressed / dragged state layer; slightly stronger than [`hover_layer`].
pub fn active_layer() -> Hsla {
    hsla(0.0, 0.0, 1.0, 0.1)
}

/// 1px inner highlight used on the top edge of raised cards and overlays.
pub fn highlight_line() -> Hsla {
    hsla(0.0, 0.0, 1.0, 0.08)
}

/// Elevation level 1: inputs on focus, inline cards, tooltips.
pub fn elevation_low() -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(1.), hsla(0.0, 0.0, 0.0, 0.32)).blur_radius(px(3.))]
}

/// Elevation level 2: context menus, dropdown panels, toasts.
pub fn elevation_mid() -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(4.), hsla(0.0, 0.0, 0.0, 0.38))
            .blur_radius(px(14.))
            .spread_radius(px(-3.)),
        BoxShadow::new(px(0.), px(1.), hsla(0.0, 0.0, 0.0, 0.3)).blur_radius(px(3.)),
    ]
}

/// Elevation level 3: modal dialogs, command palette, scratch and preview overlays.
pub fn elevation_high() -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(16.), hsla(0.0, 0.0, 0.0, 0.48))
            .blur_radius(px(40.))
            .spread_radius(px(-8.)),
        BoxShadow::new(px(0.), px(4.), hsla(0.0, 0.0, 0.0, 0.32)).blur_radius(px(10.)),
    ]
}

/// Make the terminal surfaces match the Crossh workbench surrounding them.
/// ANSI families and cursor stay on the pinned One Dark values in
/// `terminal::theme::CrosshTheme::dark`; link hover follows the accent like
/// the previous `install_crossh_theme` override did.
///
/// ANSI 色相不动：新底 canvas(0x0f1216) 比旧底更深，最暗的 dim 色对比只增不减，
/// 正文可读；如需逐通道对齐上游，以实测采样为准。
pub fn install_crossh_theme(cx: &mut App) {
    CrosshTheme::set(
        cx,
        CrosshTheme {
            terminal_background: to_hsla(canvas()),
            terminal_ansi_background: to_hsla(canvas()),
            terminal_foreground: to_hsla(text()),
            terminal_bright_foreground: to_hsla(text()),
            terminal_dim_foreground: to_hsla(muted_text()),
            link_text_hover: to_hsla(accent()),
            ..CrosshTheme::dark()
        },
    );
}

fn to_hsla(value: Rgba) -> Hsla {
    Hsla::from(value)
}
