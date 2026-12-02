// DisplayMap：纯换行映射门面（折叠已删，wrap 即 display）。
use std::ops::Range;

use gpui::{App, Font, Pixels};
use ropey::Rope;

pub use super::text_wrapper::WrappingIndent;
use super::text_wrapper::{LineItem, WrapDisplayPoint};
use super::wrap_map::WrapMap;
use super::{BufferPoint, DisplayPoint};
use crate::input::Point as TreeSitterPoint;
use crate::input::display_map::WrapPoint;

/// 文本坐标映射：Buffer 与 Display 之间经软换行直通（无折叠）。
pub struct DisplayMap {
    wrap_map: WrapMap,
}

impl DisplayMap {
    pub fn new(font: Font, font_size: Pixels, wrap_width: Option<Pixels>) -> Self {
        Self {
            wrap_map: WrapMap::new(font, font_size, wrap_width),
        }
    }

    /// 缓冲区坐标转显示坐标（无折叠，直通）。
    pub fn buffer_pos_to_display_pos(&self, pos: BufferPoint) -> DisplayPoint {
        let wrap_pos = self.wrap_map.buffer_pos_to_wrap_pos(pos);
        DisplayPoint::new(wrap_pos.row, wrap_pos.col)
    }

    /// 显示坐标转缓冲区坐标。
    pub fn display_pos_to_buffer_pos(&self, pos: DisplayPoint) -> BufferPoint {
        let wrap_pos = WrapPoint::new(pos.row, pos.col);
        self.wrap_map.wrap_pos_to_buffer_pos(wrap_pos)
    }

    /// 可见显示行总数（即换行总数）。
    #[inline]
    pub fn display_row_count(&self) -> usize {
        self.wrap_map.wrap_row_count()
    }

    /// 显示行对应的缓冲行。
    pub fn display_row_to_buffer_line(&self, display_row: usize) -> usize {
        self.wrap_map.wrap_row_to_buffer_line(display_row)
    }

    /// 缓冲行对应的显示行区间（无折叠，必有值）。
    pub fn buffer_line_to_display_row_range(&self, line: usize) -> Option<Range<usize>> {
        let wrap_range = self.wrap_map.buffer_line_to_wrap_row_range(line);
        if wrap_range.is_empty() {
            return None;
        }
        Some(wrap_range.start..wrap_range.end)
    }

    /// 缓冲行是否完全隐藏（无折叠，恒为 false）。
    #[inline]
    pub fn is_buffer_line_hidden(&self, _line: usize) -> bool {
        false
    }

    /// 缓冲行的首个显示行。
    pub fn buffer_line_to_display_row(&self, line: usize) -> usize {
        self.wrap_map.buffer_line_to_first_wrap_row(line)
    }

    /// 更新文本（增量或全量）。
    pub fn on_text_changed(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        new_text: &Rope,
        cx: &mut App,
    ) {
        self.wrap_map
            .on_text_changed(changed_text, range, new_text, cx);
    }

    /// 更新布局参数（换行宽或字体）。
    pub fn on_layout_changed(&mut self, wrap_width: Option<Pixels>, cx: &mut App) {
        self.wrap_map.on_layout_changed(wrap_width, cx);
    }

    /// 设置换行缩进。
    pub fn set_wrapping_indent(&mut self, wrapping_indent: WrappingIndent, cx: &mut App) {
        self.wrap_map.set_wrapping_indent(wrapping_indent, cx);
    }

    /// 设置字体。
    pub fn set_font(&mut self, font: Font, font_size: Pixels, cx: &mut App) {
        self.wrap_map.set_font(font, font_size, cx);
    }

    /// 确保文本已准备好。
    pub fn ensure_text_prepared(&mut self, text: &Rope, cx: &mut App) {
        self.wrap_map.ensure_text_prepared(text, cx);
    }

    /// 全量设置文本。
    pub fn set_text(&mut self, text: &Rope, cx: &mut App) {
        self.wrap_map.set_text(text, cx);
    }

    /// 字节偏移转换行显示点。
    #[inline]
    pub(crate) fn offset_to_wrap_display_point(&self, offset: usize) -> WrapDisplayPoint {
        self.wrap_map.wrapper().offset_to_display_point(offset)
    }

    /// 带行尾亲和的偏移转显示点。
    #[inline]
    pub(crate) fn offset_to_wrap_display_point_with_affinity(
        &self,
        offset: usize,
        line_end_affinity: bool,
    ) -> WrapDisplayPoint {
        self.wrap_map
            .wrapper()
            .offset_to_display_point_with_affinity(offset, line_end_affinity)
    }

    /// 换行显示点转字节偏移。
    #[inline]
    pub(crate) fn wrap_display_point_to_offset(&self, point: WrapDisplayPoint) -> usize {
        self.wrap_map.wrapper().display_point_to_offset(point)
    }

    /// 换行显示点转 TreeSitter 坐标。
    #[inline]
    pub(crate) fn wrap_display_point_to_point(&self, point: WrapDisplayPoint) -> TreeSitterPoint {
        self.wrap_map.wrapper().display_point_to_point(point)
    }

    /// 换行转显示行（无折叠，直通）。
    #[inline]
    pub fn wrap_row_to_display_row(&self, wrap_row: usize) -> Option<usize> {
        Some(wrap_row)
    }

    /// 最近可见显示行（无折叠，直通）。
    #[inline]
    pub fn nearest_visible_display_row(&self, wrap_row: usize) -> usize {
        wrap_row
    }

    /// 显示行转换行（无折叠，直通）。
    #[inline]
    pub fn display_row_to_wrap_row(&self, display_row: usize) -> Option<usize> {
        Some(display_row)
    }

    /// 最长行索引。
    #[inline]
    pub(crate) fn longest_row(&self) -> usize {
        self.wrap_map.wrapper().longest_row()
    }

    /// 按缓冲行取行条目。
    #[inline]
    pub(crate) fn line(&self, row: usize) -> Option<&LineItem> {
        self.wrap_map.line(row)
    }

    /// 取文本。
    #[inline]
    pub fn text(&self) -> &Rope {
        self.wrap_map.text()
    }

    /// 缓冲行的可见换行数（无折叠，即全部）。
    #[inline]
    pub fn visible_wrap_row_count_for_buffer_line(&self, line: usize) -> usize {
        self.wrap_map.visible_wrap_row_count_for_line(line)
    }

    /// 换行总数。
    #[inline]
    pub fn wrap_row_count(&self) -> usize {
        self.wrap_map.wrap_row_count()
    }

    /// 缓冲行总数。
    #[inline]
    pub fn buffer_line_count(&self) -> usize {
        self.wrap_map.buffer_line_count()
    }
}
