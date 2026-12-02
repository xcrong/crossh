// 轴向辅助：scrollbar 方向判断所需的最小扩展。
use gpui::Axis;

/// 轴向便捷判断。
// `Axis` 是 `Copy`，但 `is_*` 按命名惯例取 `&self`，避免 `wrong_self_convention`。
pub trait AxisExt {
    fn is_horizontal(&self) -> bool;
    fn is_vertical(&self) -> bool;
}

impl AxisExt for Axis {
    #[inline]
    fn is_horizontal(&self) -> bool {
        *self == Axis::Horizontal
    }

    #[inline]
    fn is_vertical(&self) -> bool {
        *self == Axis::Vertical
    }
}
