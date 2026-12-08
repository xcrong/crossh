//! Crossh fork of Zed terminal_settings — decoupled from Zed settings.
//! Bridges to `crossh_terminal::TerminalSettings` for user-facing knobs,
//! keeps terminal-internal knobs locally with `Global` fallback.

use std::sync::LazyLock;

use gpui::{App, FontFallbacks, FontFeatures, FontWeight, Global, Pixels, px};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// Re-exported so `terminal::terminal_settings::{CursorShape, AlternateScroll}` stays import-compatible.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AlternateScroll {
    On,
    Off,
    #[default]
    Auto,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
    Hollow,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerminalBlink {
    #[default]
    Off,
    Terminal,
    List,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TerminalLineHeight {
    #[default]
    Comfortable,
    Standard,
    Custom(f32),
}
impl TerminalLineHeight {
    pub fn value(&self) -> f32 {
        match self {
            TerminalLineHeight::Comfortable => 1.618,
            TerminalLineHeight::Standard => 1.3,
            TerminalLineHeight::Custom(v) => v.max(1.0),
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct FontFamilyName(pub String);

impl From<String> for FontFamilyName {
    fn from(s: String) -> Self {
        Self(s)
    }
}

// 收敛后的形状：只保留有读者的渲染/交互键（`terminal.rs` 读
// `keep_selection_on_copy`/`open_links_in_mouse_mode`/`copy_on_select`，
// 视图侧读字体/行高/光标/滚轮/对比度/链接规则），其余 Zed 全量字段
// （`shell`/`working_directory`/`env`/`dock`/`starts_open` 等）已删。
// Crossh 的用户旋钮来自 `crossh_terminal::TerminalSettings`，经 `from_crossh`
// 桥接后由 `TerminalView` 应用。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct TerminalSettings {
    pub font_size: Option<Pixels>,
    pub font_family: Option<FontFamilyName>,
    pub font_fallbacks: Option<FontFallbacks>,
    pub font_features: Option<FontFeatures>,
    pub font_weight: Option<FontWeight>,
    pub line_height: TerminalLineHeight,
    pub cursor_shape: CursorShape,
    pub blinking: TerminalBlink,
    pub alternate_scroll: AlternateScroll,
    pub option_as_meta: bool,
    pub copy_on_select: bool,
    pub keep_selection_on_copy: bool,
    pub open_links_in_mouse_mode: bool,
    pub max_scroll_history_lines: Option<usize>,
    pub scroll_multiplier: f32,
    pub minimum_contrast: f32,
    pub path_hyperlink_regexes: Vec<String>,
    pub path_hyperlink_timeout_ms: u64,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_size: None,
            font_family: None,
            font_fallbacks: None,
            font_features: None,
            font_weight: None,
            line_height: TerminalLineHeight::Comfortable,
            cursor_shape: CursorShape::Block,
            blinking: TerminalBlink::Off,
            alternate_scroll: AlternateScroll::On,
            option_as_meta: false,
            copy_on_select: false,
            keep_selection_on_copy: false,
            open_links_in_mouse_mode: true,
            max_scroll_history_lines: None,
            scroll_multiplier: 1.0,
            minimum_contrast: 45.0,
            path_hyperlink_regexes: default_path_hyperlink_regexes(),
            path_hyperlink_timeout_ms: 100,
        }
    }
}

/// Default `terminal.path_hyperlink_regexes`, vendored from Zed's
/// `assets/settings/default.json` at the pinned revision. Without these,
/// bare paths (`src/main.rs:12`, `File "...", line 4`) don't linkify —
/// the fork previously left this empty because it has no settings store.
fn default_path_hyperlink_regexes() -> Vec<String> {
    vec![
        // Python-style diagnostics
        r#"File "(?<path>[^"]+)", line (?<line>[0-9]+)"#.to_string(),
        // Common path syntax with optional line, column, description,
        // trailing punctuation, or surrounding symbols or quotes.
        // (Zed stores this as an array of lines joined with newlines;
        // pre-joined here.)
        r##"(?x)
(?<path>
    (
        # multi-char path: first char (not opening delimiter, space, or box drawing char)
        [^({\[<"\u0060'\ \u2500-\u257F]
        # middle chars: non-space, and colon/paren only if not followed by digit/paren/space
        ([^\ :(]|[:(][^0-9()\ ])*
        # last char: not closing delimiter or colon
        [^()}\]>"'`.,;:\ ]
    |
        # single-char path: not delimiter, punctuation, space, or box drawing char
        [^(){}\[\]<>"'`.,;:\ \u2500-\u257F]
    )
    # optional line/column suffix (included in path for PathWithPosition::parse_str)
    (:+[0-9]+(:[0-9]+)?|:?\([0-9]+([,:]?[0-9]+)?\))?
)"##
        .to_string(),
    ]
}

impl Global for TerminalSettings {}

impl TerminalSettings {
    pub fn get_global(cx: &App) -> &Self {
        cx.try_global::<Self>().unwrap_or_else(|| {
            static FALLBACK: LazyLock<TerminalSettings> = LazyLock::new(TerminalSettings::default);
            &*FALLBACK
        })
    }

    /// Bridge from Crossh's own terminal settings (font / scrollback) — kept
    /// separate from Zed's global so `TerminalView::from_daemon_*` can stay
    /// self-contained.
    pub fn from_crossh(crossh: &crossh_terminal::TerminalSettings) -> Self {
        // 显式映射全部字段：新增字段必须在此补齐，否则编译失败（禁止 `..Self::default()` 静默吞掉）。
        let base = Self::default();
        Self {
            font_size: Some(px(crossh.font_size)),
            font_family: base.font_family,
            font_fallbacks: base.font_fallbacks,
            font_features: base.font_features,
            font_weight: base.font_weight,
            line_height: base.line_height,
            cursor_shape: base.cursor_shape,
            blinking: base.blinking,
            alternate_scroll: base.alternate_scroll,
            option_as_meta: base.option_as_meta,
            copy_on_select: base.copy_on_select,
            keep_selection_on_copy: base.keep_selection_on_copy,
            open_links_in_mouse_mode: base.open_links_in_mouse_mode,
            max_scroll_history_lines: Some(crossh.scrollback),
            scroll_multiplier: base.scroll_multiplier,
            minimum_contrast: base.minimum_contrast,
            path_hyperlink_regexes: base.path_hyperlink_regexes,
            path_hyperlink_timeout_ms: base.path_hyperlink_timeout_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_crossh_maps_font_and_scrollback_and_keeps_defaults() {
        let crossh = crossh_terminal::TerminalSettings {
            font_size: 18.0,
            scrollback: 5000,
            ..crossh_terminal::TerminalSettings::default()
        };
        let mapped = TerminalSettings::from_crossh(&crossh);
        let defaults = TerminalSettings::default();
        assert_eq!(mapped.font_size, Some(px(18.0)));
        assert_eq!(mapped.max_scroll_history_lines, Some(5000));
        assert_eq!(mapped.line_height, defaults.line_height);
        assert_eq!(mapped.cursor_shape, defaults.cursor_shape);
        assert_eq!(mapped.blinking, defaults.blinking);
        assert_eq!(mapped.alternate_scroll, defaults.alternate_scroll);
        assert_eq!(mapped.option_as_meta, defaults.option_as_meta);
        assert_eq!(mapped.copy_on_select, defaults.copy_on_select);
        assert_eq!(
            mapped.keep_selection_on_copy,
            defaults.keep_selection_on_copy
        );
        assert_eq!(
            mapped.open_links_in_mouse_mode,
            defaults.open_links_in_mouse_mode
        );
        assert_eq!(mapped.scroll_multiplier, defaults.scroll_multiplier);
        assert_eq!(mapped.minimum_contrast, defaults.minimum_contrast);
        assert_eq!(
            mapped.path_hyperlink_regexes,
            defaults.path_hyperlink_regexes
        );
        assert_eq!(
            mapped.path_hyperlink_timeout_ms,
            defaults.path_hyperlink_timeout_ms
        );
    }
}
