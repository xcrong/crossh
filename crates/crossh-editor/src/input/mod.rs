//! Text input: the shared editing engine and the three states built on it.
//!
//! 分工（不合并引擎）：`Textarea`/`TextareaState` 是唯一可编辑入口（Note 编辑器、
//! 搜索框经 `TextEditingState` 薄转发）；`TextView`/`TextViewState` 只做 Markdown
//! 预览渲染（只读、可选中复制，不接受输入）。导出面按 README 仅此两者，
//! 其余（`animation`/`number_input` 等）不对外，残留写路径经 `rg` 确认零调用后删除。
//!
//! Nothing here should be `pub` unless it is reachable from outside the crate.
//! A `pub` on an item behind a private module says something the module path
//! contradicts, and it hides the real API surface from anyone reading it.
#![warn(unreachable_pub)]
// `mod input` 与父模块同名是刻意的 `#[path]` 重映射布局（input/mod.rs 聚合
// input/*.rs），改名会破坏既有路径；仅豁免本文件的模块同名 lint。
#![allow(clippy::module_inception)]

use gpui::App;

/// Character used by masked editor modes.
pub(crate) const MASK_CHAR: char = '•';

mod base;
#[path = "base/blink_cursor.rs"]
pub(crate) mod blink_cursor;
#[path = "base/change.rs"]
mod change;
#[path = "base/cursor.rs"]
mod cursor;
#[path = "editor/display_map/mod.rs"]
mod display_map;
#[path = "base/element.rs"]
mod element;
#[path = "editor/indent.rs"]
mod indent;
#[path = "base/kind.rs"]
mod kind;
#[path = "base/layout.rs"]
mod layout;
#[path = "base/mask_pattern.rs"]
mod mask_pattern;
#[path = "base/mode.rs"]
mod mode;
#[path = "base/movement.rs"]
mod movement;
#[path = "base/native.rs"]
mod native;
#[path = "base/rope_ext.rs"]
mod rope_ext;
#[path = "editor/search.rs"]
mod search;
#[path = "base/selection.rs"]
mod selection;
#[path = "base/state.rs"]
mod state;
mod textarea;
#[path = "base/undo_manager.rs"]
mod undo_manager;

pub(crate) fn init(cx: &mut App) {
    state::init(cx);
}

#[cfg(test)]
pub use crate::number_input::NumberStep;
pub use base::{InputBase, InputContextMenuCapabilities, InputStyles};
pub use cursor::Selection;
pub use display_map::{BufferPoint, DisplayMap, DisplayPoint, WrappingIndent};
pub use indent::TabSize;
pub use kind::{InputMode, InputModeKind, MultiLineMode, TextareaMode};
pub use mask_pattern::MaskPattern;
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub use native::set_text_content_type;
pub use native::{NativeMenu, NativeMenuItem};
pub use rope_ext::{InputEdit, Point, RopeExt, RopeLines};
pub use ropey::Rope;
pub use search::{SearchMatcher, SearchSession};
pub use state::*;
pub use textarea::{Textarea, TextareaState};
