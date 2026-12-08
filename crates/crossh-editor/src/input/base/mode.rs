use super::DisplayMap;

/// 文本输入的布局方式：行数与增长策略。
#[derive(Clone)]
pub(crate) enum LayoutMode {
    /// 普通文本输入。
    PlainText {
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

impl LayoutMode {
    /// 创建默认单行纯文本布局。
    pub(super) fn plain_text() -> Self {
        LayoutMode::PlainText {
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
    #[cfg(test)]
    pub(super) fn min_rows(&self) -> usize {
        match self {
            LayoutMode::AutoGrow { min_rows, .. } => *min_rows,
            _ => 1,
        }
        .max(1)
    }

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
}

#[cfg(test)]
mod tests {
    use super::LayoutMode;

    #[test]
    fn layout_mode_covers_plain_toggle_and_auto_grow() {
        // 合并 3 个布局单测为 1 表：只留行数/行号/自适应钳制核心回归。
        let mode = LayoutMode::PlainText {
            rows: 5,
            line_number: false,
        };
        assert!(!mode.line_number());
        assert_eq!(mode.rows(), 5);
        assert_eq!(mode.max_rows(), usize::MAX);
        assert_eq!(mode.min_rows(), 1);
        let mut plain = LayoutMode::plain_text();
        assert!(!plain.line_number());
        // 默认单行是信任边界：纯文本默认恰好一行，最小行亦为 1。
        assert_eq!(plain.rows(), 1);
        assert_eq!(plain.min_rows(), 1);
        plain.set_line_number(true);
        assert!(plain.line_number());
        plain.set_line_number(false);
        assert!(!plain.line_number());
        let mut auto = LayoutMode::auto_grow(2, 5);
        auto.set_line_number(true);
        assert!(!auto.line_number());
        assert_eq!(auto.rows(), 2);
        auto.set_rows(4);
        assert_eq!(auto.rows(), 4);
        auto.set_rows(1);
        assert_eq!(auto.rows(), 2);
        auto.set_rows(10);
        assert_eq!(auto.rows(), 5);
    }
}
