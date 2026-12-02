// 普通文本与自适应增长两种布局：代码编辑器变体已删。
use crate::input::TabSize;

use super::DisplayMap;

/// 文本输入的布局方式：行数与增长策略。
#[derive(Clone)]
pub(crate) enum LayoutMode {
    /// 普通文本输入。
    PlainText {
        tab: TabSize,
        rows: usize,
        /// 是否显示行号栏。
        line_number: bool,
    },
    /// 按内容自适应增长的输入。
    AutoGrow {
        rows: usize,
        min_rows: usize,
        max_rows: usize,
    },
}

impl Default for LayoutMode {
    fn default() -> Self {
        LayoutMode::plain_text()
    }
}

#[allow(unused)]
impl LayoutMode {
    /// 创建默认单行纯文本布局。
    pub(super) fn plain_text() -> Self {
        LayoutMode::PlainText {
            tab: TabSize::default(),
            rows: 1,
            line_number: false,
        }
    }

    /// 按最小/最大行创建自适应增长布局。
    pub(super) fn auto_grow(min_rows: usize, max_rows: usize) -> Self {
        LayoutMode::AutoGrow {
            rows: min_rows,
            min_rows,
            max_rows,
        }
    }

    #[inline]
    pub(super) fn is_auto_grow(&self) -> bool {
        matches!(self, LayoutMode::AutoGrow { .. })
    }

    pub(super) fn set_rows(&mut self, new_rows: usize) {
        match self {
            LayoutMode::PlainText { rows, .. } => {
                *rows = new_rows;
            }
            LayoutMode::AutoGrow {
                rows,
                min_rows,
                max_rows,
            } => {
                *rows = new_rows.clamp(*min_rows, *max_rows);
            }
        }
    }

    /// 按内容行数更新自适应增长的行数。
    pub(super) fn update_auto_grow(&mut self, display_map: &DisplayMap) {
        let wrapped_lines = display_map.wrap_row_count();
        self.set_rows(wrapped_lines);
    }

    /// 至少返回 1 行。
    pub(super) fn rows(&self) -> usize {
        match self {
            LayoutMode::PlainText { rows, .. } => *rows,
            LayoutMode::AutoGrow { rows, .. } => *rows,
        }
        .max(1)
    }

    /// 至少返回 1 行。
    #[allow(unused)]
    pub(super) fn min_rows(&self) -> usize {
        match self {
            LayoutMode::AutoGrow { min_rows, .. } => *min_rows,
            _ => 1,
        }
        .max(1)
    }

    #[allow(unused)]
    pub(super) fn max_rows(&self) -> usize {
        match self {
            LayoutMode::AutoGrow { max_rows, .. } => *max_rows,
            _ => usize::MAX,
        }
    }

    /// 是否渲染行号栏。
    #[inline]
    pub(super) fn line_number(&self) -> bool {
        match self {
            LayoutMode::PlainText { line_number, .. } => *line_number,
            LayoutMode::AutoGrow { .. } => false,
        }
    }

    pub(super) fn set_line_number(&mut self, on: bool) {
        match self {
            LayoutMode::PlainText { line_number, .. } => *line_number = on,
            LayoutMode::AutoGrow { .. } => {}
        }
    }

    /// 当前布局的制表符宽度。
    pub(super) fn tab_size(&self) -> TabSize {
        match self {
            LayoutMode::PlainText { tab, .. } => *tab,
            LayoutMode::AutoGrow { .. } => TabSize::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::input::{TabSize, mode::LayoutMode};

    #[test]
    fn test_plain() {
        let mode = LayoutMode::PlainText {
            tab: TabSize::default(),
            rows: 5,
            line_number: false,
        };
        assert!(!mode.line_number());
        assert_eq!(mode.rows(), 5);
        assert_eq!(mode.max_rows(), usize::MAX);
        assert_eq!(mode.min_rows(), 1);

        let mode = LayoutMode::plain_text();
        assert!(!mode.line_number());
        assert_eq!(mode.rows(), 1);
        assert_eq!(mode.min_rows(), 1);
    }

    /// 回归：行号栏此前只在 `CodeEditor` 模式下生效，`TextareaState`（笔记编辑器）
    /// 因此画不出行号。`PlainText` 现在同样可开关。
    #[test]
    fn test_plain_text_line_number_toggles() {
        let mut mode = LayoutMode::plain_text();
        assert!(!mode.line_number());
        mode.set_line_number(true);
        assert!(mode.line_number());
        mode.set_line_number(false);
        assert!(!mode.line_number());

        // AutoGrow 没有行号栏，set_line_number 不得 panic。
        let mut mode = LayoutMode::auto_grow(2, 5);
        mode.set_line_number(true);
        assert!(!mode.line_number());
    }

    #[test]
    fn test_auto_grow() {
        let mut mode = LayoutMode::auto_grow(2, 5);
        assert!(!mode.line_number());
        assert_eq!(mode.rows(), 2);
        assert_eq!(mode.max_rows(), 5);
        assert_eq!(mode.min_rows(), 2);

        mode.set_rows(4);
        assert_eq!(mode.rows(), 4);

        mode.set_rows(1);
        assert_eq!(mode.rows(), 2);

        mode.set_rows(10);
        assert_eq!(mode.rows(), 5);
    }
}
