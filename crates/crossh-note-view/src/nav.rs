//! 笔记列表键盘导航、紧凑布局断点与查找面板宽度的纯逻辑。
//!
//! 索引计算、断点判断与宽度钳制都收敛到这里的纯函数（零 `gpui` 渲染依赖，
//! 可单独测试），`window.rs` 只保留薄封装，避免继续膨胀已接近 2000 行的上限。

/// PageUp/PageDown 一次移动的行数（与 Git 视图一致）。
pub(super) const PAGE_STEP: usize = 10;
/// 笔记列表栏宽度：默认/最小/最大（px）。可拖拽调整，窄窗下由钳制兜底。
pub(super) const LIST_PANE_DEFAULT_WIDTH: f32 = 260.;
pub(super) const LIST_PANE_MIN_WIDTH: f32 = 180.;
pub(super) const LIST_PANE_MAX_WIDTH: f32 = 420.;
/// 编辑器可用的最小宽度（px）：列表拖到最宽时仍要给编辑器留出这块。
pub(super) const EDITOR_MIN_WIDTH: f32 = 320.;
/// 紧凑布局断点：列表放到最宽（420）+ 编辑器最小宽（320）= 740px。
/// 窗口窄于此值时列表与编辑器无法同时完整显示，改成二选一全宽。
pub(super) const NOTE_COMPACT_WIDTH: f32 = LIST_PANE_MAX_WIDTH + EDITOR_MIN_WIDTH;
/// 查找面板的理想宽度（px）；实际宽度再按可用编辑区宽度钳制。
pub(super) const FIND_PANEL_MAX_WIDTH: f32 = 320.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoteNavMove {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

impl NoteNavMove {
    pub(super) fn from_direction(direction: i32) -> Self {
        if direction < 0 { Self::Up } else { Self::Down }
    }
}

/// 由当前下标与移动方式算出钳制后的新下标；空列表返回 `None`。
///
/// 无选中项时的语义沿用旧 `move_selection`：向下类移动落到首行、向上类落到末行，
/// 与 Git 视图「无选中按 Down 落到第二行」不同，这里以笔记窗口的既有行为为准。
pub(super) fn nav_target(current: Option<usize>, len: usize, mv: NoteNavMove) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    Some(match (current, mv) {
        (None, NoteNavMove::Up | NoteNavMove::PageUp) => last,
        (None, NoteNavMove::Down) => 0,
        (None, NoteNavMove::PageDown) => PAGE_STEP.min(last),
        (None, NoteNavMove::Home) => 0,
        (None, NoteNavMove::End) => last,
        (Some(i), _) => {
            let cur = i.min(last);
            match mv {
                NoteNavMove::Up => cur.saturating_sub(1),
                NoteNavMove::Down => (cur + 1).min(last),
                NoteNavMove::PageUp => cur.saturating_sub(PAGE_STEP),
                NoteNavMove::PageDown => (cur + PAGE_STEP).min(last),
                NoteNavMove::Home => 0,
                NoteNavMove::End => last,
            }
        }
    })
}

/// 窗口是否处于紧凑布局：低于断点时列表只能与编辑器二选一全宽显示。
pub(super) fn uses_compact_note_layout(viewport_width: f32) -> bool {
    viewport_width < NOTE_COMPACT_WIDTH
}

pub(super) fn clamp_list_pane_width(width: f32) -> f32 {
    width.clamp(LIST_PANE_MIN_WIDTH, LIST_PANE_MAX_WIDTH)
}

/// 当前视口下列表允许的最大宽度：不得挤掉编辑器的最小宽度。
pub(super) fn max_list_width_for_viewport(viewport_width: f32) -> f32 {
    let by_editor = (viewport_width - EDITOR_MIN_WIDTH).max(LIST_PANE_MIN_WIDTH);
    LIST_PANE_MAX_WIDTH.min(by_editor)
}

/// 列表宽度钳制：先按 `[最小, 最大]`，再按「视口 − 编辑器最小宽」收窄。
/// 窗口最小宽 640 下最宽 320，编辑器恒有 320 可用，不再被挤裁。
pub(super) fn clamped_list_width_for_viewport(desired: f32, viewport_width: f32) -> f32 {
    clamp_list_pane_width(desired).min(max_list_width_for_viewport(viewport_width))
}

/// 查找面板宽度：以理想宽度为上限，按可用编辑区宽度（已扣除左右边距）收窄；
/// 可用宽度为负时归零，避免负宽把面板挤出编辑区。
pub(super) fn clamped_find_panel_width(available_editor_width: f32) -> f32 {
    FIND_PANEL_MAX_WIDTH.min(available_editor_width.max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_target_clamps_steps_pages_and_ends() {
        assert_eq!(nav_target(Some(0), 5, NoteNavMove::Up), Some(0));
        assert_eq!(nav_target(Some(4), 5, NoteNavMove::Down), Some(4));
        assert_eq!(nav_target(Some(2), 30, NoteNavMove::PageDown), Some(12));
        assert_eq!(nav_target(Some(25), 30, NoteNavMove::PageUp), Some(15));
        assert_eq!(nav_target(Some(28), 30, NoteNavMove::PageDown), Some(29));
        assert_eq!(nav_target(Some(3), 30, NoteNavMove::PageUp), Some(0));
        assert_eq!(nav_target(Some(3), 30, NoteNavMove::Home), Some(0));
        assert_eq!(nav_target(Some(3), 30, NoteNavMove::End), Some(29));
        // 无选中沿用旧语义：Down/PageDown/Home 落首行附近，Up/End 落末行。
        assert_eq!(nav_target(None, 30, NoteNavMove::Down), Some(0));
        assert_eq!(nav_target(None, 30, NoteNavMove::Up), Some(29));
        assert_eq!(nav_target(None, 30, NoteNavMove::PageDown), Some(10));
        assert_eq!(nav_target(None, 0, NoteNavMove::Down), None);
        assert_eq!(nav_target(Some(99), 5, NoteNavMove::Up), Some(3));
    }

    #[test]
    fn note_layout_switches_at_compact_width() {
        // 断点 = 列表最宽 + 编辑器最小宽，数值锁定，防止 token 漂移悄悄改变布局；
        // 窗口最小宽 640 必须落在紧凑侧，否则最小尺寸下编辑器仍会被列表挤裁。
        assert_eq!(NOTE_COMPACT_WIDTH, 740.);
        assert!(uses_compact_note_layout(640.));
        assert!(uses_compact_note_layout(NOTE_COMPACT_WIDTH - 1.));
        assert!(!uses_compact_note_layout(NOTE_COMPACT_WIDTH));
        assert!(!uses_compact_note_layout(900.));
    }

    #[test]
    fn list_width_never_starves_editor() {
        assert_eq!(clamp_list_pane_width(LIST_PANE_DEFAULT_WIDTH), 260.);
        assert_eq!(clamp_list_pane_width(10.), LIST_PANE_MIN_WIDTH);
        assert_eq!(clamp_list_pane_width(9999.), LIST_PANE_MAX_WIDTH);
        // 640 窗：拖到最宽也只能到 320，编辑器剩 320。
        assert_eq!(clamped_list_width_for_viewport(420., 640.), 320.);
        assert_eq!(clamped_list_width_for_viewport(260., 640.), 260.);
        // 700 窗：420 拖宽被收窄到 380。
        assert_eq!(clamped_list_width_for_viewport(420., 700.), 380.);
        // 宽窗不受影响；低于下限的期望值仍回落到列表最小宽。
        assert_eq!(clamped_list_width_for_viewport(420., 900.), 420.);
        assert_eq!(
            clamped_list_width_for_viewport(10., 900.),
            LIST_PANE_MIN_WIDTH
        );
    }

    #[test]
    fn find_panel_width_clamps_to_available_editor() {
        assert_eq!(clamped_find_panel_width(640.), FIND_PANEL_MAX_WIDTH);
        assert_eq!(clamped_find_panel_width(288.), 288.);
        assert_eq!(clamped_find_panel_width(0.), 0.);
        assert_eq!(clamped_find_panel_width(-8.), 0.);
    }
}
