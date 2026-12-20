//! 分屏控件的纯状态模型：不依赖 GPUI，按钮禁用、原因与几何判断集中于此。
//!
//! 视图、快捷键与命令面板共享这里的常量与判定，避免渲染层内联
//! `leaves().count()` 或按整个窗口宽高猜测能否拆分。

use crossh_session::workspace::layout::{Rect, pane_count, pane_rect};
use crossh_session::workspace::{Axis, PaneId, PaneNodeSnapshot};

/// 分屏分隔手柄宽度：渲染、拖拽与矩形计算共用一个值。
pub(crate) const SPLIT_HANDLE_WIDTH: f32 = 12.0;
pub(crate) const MIN_PANE_WIDTH: f32 = 160.0;
pub(crate) const MIN_PANE_HEIGHT: f32 = 80.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitCapability {
    Ready,
    NoActivePane,
    PaneLimit,
    PaneTooSmall,
    ScratchActive,
}

/// 当前布局、活跃 pane、视口与 scratch 状态下能否沿指定轴继续拆分。
pub(crate) fn split_capability(
    layout: &PaneNodeSnapshot,
    active: Option<PaneId>,
    axis: Axis,
    available_width: f32,
    available_height: f32,
    scratch_visible: bool,
) -> SplitCapability {
    if scratch_visible {
        return SplitCapability::ScratchActive;
    }
    let count = pane_count(layout);
    if count == 0 {
        return SplitCapability::NoActivePane;
    }
    if count >= crossh_session::workspace::layout::MAX_PANES_PER_TAB {
        return SplitCapability::PaneLimit;
    }
    let target = active.filter(|pane_id| layout.find_pane(*pane_id).is_some());
    let Some(target) = target.or_else(|| layout.leaves().next().map(|pane| pane.id)) else {
        return SplitCapability::NoActivePane;
    };
    let container = Rect::new(0., 0., available_width.max(0.), available_height.max(0.));
    let Some(rect) = pane_rect(layout, target, container, SPLIT_HANDLE_WIDTH) else {
        return SplitCapability::NoActivePane;
    };
    let too_small = match axis {
        Axis::Row => rect.w < MIN_PANE_WIDTH * 2.0 + SPLIT_HANDLE_WIDTH,
        Axis::Column => rect.h < MIN_PANE_HEIGHT * 2.0 + SPLIT_HANDLE_WIDTH,
    };
    if too_small {
        SplitCapability::PaneTooSmall
    } else {
        SplitCapability::Ready
    }
}

/// 拆分按钮的 tooltip key：可用时显示动作名，否则显示禁用原因。
pub(crate) fn split_tooltip_key(axis: Axis, capability: SplitCapability) -> &'static str {
    match (capability, axis) {
        (SplitCapability::Ready, Axis::Row) => "tooltip.split_right",
        (SplitCapability::Ready, Axis::Column) => "tooltip.split_down",
        (SplitCapability::PaneLimit, _) => "tooltip.split_tab_full",
        (SplitCapability::PaneTooSmall, _) => "tooltip.split_pane_too_small",
        (SplitCapability::ScratchActive, _) => "tooltip.split_blocked_by_scratch",
        (SplitCapability::NoActivePane, _) => "tooltip.split_no_pane",
    }
}

/// 多 pane 时才展示“关闭当前窗格”按钮。
pub(crate) fn show_close_pane_button(layout: &PaneNodeSnapshot) -> bool {
    pane_count(layout) > 1
}

/// 关闭当前窗格按钮的禁用原因：scratch 打开时与拆分控件一致禁用。
pub(crate) fn close_pane_disabled(scratch_visible: bool) -> bool {
    scratch_visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossh_session::workspace::{
        PaneId, PaneNodeSnapshot, PaneSnapshot, PaneStatus, PaneStatusReason, SplitId, TermSize,
    };

    fn leaf(id: u64) -> PaneNodeSnapshot {
        PaneNodeSnapshot::Leaf(PaneSnapshot {
            id: PaneId(id),
            cwd: "/tmp".into(),
            size: TermSize::default(),
            session: None,
            cwd_available: true,
            status: PaneStatus::Dormant {
                reason: PaneStatusReason::NotStarted,
            },
            program_status: None,
            has_unread: false,
        })
    }

    fn split(
        id: u64,
        axis: Axis,
        ratio: f32,
        first: PaneNodeSnapshot,
        second: PaneNodeSnapshot,
    ) -> PaneNodeSnapshot {
        PaneNodeSnapshot::Split {
            id: SplitId(id),
            axis,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    #[test]
    fn ready_requires_active_pane_space_not_whole_window() {
        let layout = split(1, Axis::Row, 0.5, leaf(1), leaf(2));
        // 主区 1000 够宽，但左 pane 只有 (1000-12)/2=494 仍够；构造窄左侧。
        let layout_narrow = split(
            2,
            Axis::Row,
            0.3,
            leaf(1),
            split(3, Axis::Column, 0.5, leaf(2), leaf(3)),
        );
        // 右 pane 宽 = (1000-12)*0.7 = 691.6，够 Row/Column。
        assert_eq!(
            split_capability(
                &layout_narrow,
                Some(PaneId(2)),
                Axis::Row,
                1000.,
                500.,
                false
            ),
            SplitCapability::Ready
        );
        // 活跃左侧 pane 宽 = 988*0.3 = 296.4 < 332 → 不足。
        assert_eq!(
            split_capability(
                &layout_narrow,
                Some(PaneId(1)),
                Axis::Row,
                1000.,
                500.,
                false
            ),
            SplitCapability::PaneTooSmall
        );
        assert_eq!(
            split_capability(
                &layout_narrow,
                Some(PaneId(1)),
                Axis::Column,
                1000.,
                500.,
                false
            ),
            SplitCapability::Ready
        );
        // 单 pane 高度不足 172。
        assert_eq!(
            split_capability(&leaf(9), Some(PaneId(9)), Axis::Column, 400., 160., false),
            SplitCapability::PaneTooSmall
        );
        assert_eq!(
            split_capability(&layout, Some(PaneId(1)), Axis::Row, 1000., 500., false),
            SplitCapability::Ready
        );
    }

    #[test]
    fn limit_scratch_and_missing_pane_have_distinct_reasons() {
        let four = split(
            1,
            Axis::Row,
            0.5,
            split(2, Axis::Column, 0.5, leaf(1), leaf(2)),
            split(3, Axis::Column, 0.5, leaf(3), leaf(4)),
        );
        assert_eq!(
            split_capability(&four, Some(PaneId(1)), Axis::Row, 1000., 500., false),
            SplitCapability::PaneLimit
        );
        assert_eq!(
            split_tooltip_key(Axis::Row, SplitCapability::PaneLimit),
            "tooltip.split_tab_full"
        );
        assert_eq!(
            split_capability(&four, Some(PaneId(1)), Axis::Row, 1000., 500., true),
            SplitCapability::ScratchActive
        );
        assert_eq!(
            split_tooltip_key(Axis::Column, SplitCapability::ScratchActive),
            "tooltip.split_blocked_by_scratch"
        );
        assert_eq!(
            split_capability(&leaf(1), None, Axis::Row, 1000., 500., false),
            SplitCapability::Ready
        );
        assert!(show_close_pane_button(&four));
        assert!(!show_close_pane_button(&leaf(1)));
        assert!(close_pane_disabled(true));
        assert!(!close_pane_disabled(false));
    }

    #[test]
    fn tooltip_keys_distinguish_axes() {
        assert_eq!(
            split_tooltip_key(Axis::Row, SplitCapability::Ready),
            "tooltip.split_right"
        );
        assert_eq!(
            split_tooltip_key(Axis::Column, SplitCapability::Ready),
            "tooltip.split_down"
        );
        assert_eq!(
            split_tooltip_key(Axis::Row, SplitCapability::PaneTooSmall),
            "tooltip.split_pane_too_small"
        );
        assert_eq!(
            split_tooltip_key(Axis::Row, SplitCapability::NoActivePane),
            "tooltip.split_no_pane"
        );
    }
}
