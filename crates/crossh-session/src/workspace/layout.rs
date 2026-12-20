//! 递归分屏树的纯查询、变换与几何。
//!
//! 本模块不依赖 `gpui`：daemon 侧持久树与 GUI 快照共用同一套叶子查询、
//! 方向导航、关闭焦点与带分隔手柄的矩形计算，避免渲染与能力判断各写一份。

use super::{
    Axis, Pane, PaneId, PaneNode, PaneNodeSnapshot, PaneSnapshot, PaneStatus, PaneStatusReason,
    Runtime, SplitId,
};

/// 每个标签页允许的最大 pane 数：daemon 在 `SplitPane` 上强制，UI 提前禁用。
pub const MAX_PANES_PER_TAB: usize = 4;

/// 分屏比例合法区间与兜底值；拖拽、键盘调整与布局渲染统一走这里。
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(0.05, 0.95)
    } else {
        0.5
    }
}

/// 方向键导航方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// 以父容器为单位的矩形（像素或归一化单位均可）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn unit() -> Self {
        Self {
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
        }
    }
}

/// 只读分屏树视图：同时覆盖持久树 `PaneNode` 与快照 `PaneNodeSnapshot`。
pub enum LayoutNodeRef<'a, N> {
    Leaf(PaneId),
    Split {
        id: SplitId,
        axis: Axis,
        ratio: f32,
        first: &'a N,
        second: &'a N,
    },
}

pub trait LayoutTree: Sized {
    fn layout_node(&self) -> LayoutNodeRef<'_, Self>;
}

impl LayoutTree for PaneNode {
    fn layout_node(&self) -> LayoutNodeRef<'_, Self> {
        match self {
            PaneNode::Leaf(pane) => LayoutNodeRef::Leaf(pane.id),
            PaneNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => LayoutNodeRef::Split {
                id: *id,
                axis: *axis,
                ratio: *ratio,
                first,
                second,
            },
        }
    }
}

impl LayoutTree for PaneNodeSnapshot {
    fn layout_node(&self) -> LayoutNodeRef<'_, Self> {
        match self {
            PaneNodeSnapshot::Leaf(pane) => LayoutNodeRef::Leaf(pane.id),
            PaneNodeSnapshot::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => LayoutNodeRef::Split {
                id: *id,
                axis: *axis,
                ratio: *ratio,
                first,
                second,
            },
        }
    }
}

fn collect_leaf_ids<N: LayoutTree>(node: &N, out: &mut Vec<PaneId>) {
    match node.layout_node() {
        LayoutNodeRef::Leaf(id) => out.push(id),
        LayoutNodeRef::Split { first, second, .. } => {
            collect_leaf_ids(first, out);
            collect_leaf_ids(second, out);
        }
    }
}

/// 叶子 pane 的布局顺序 id 列表（先 `first` 子树后 `second` 子树）。
pub fn pane_ids<N: LayoutTree>(layout: &N) -> Vec<PaneId> {
    let mut out = Vec::new();
    collect_leaf_ids(layout, &mut out);
    out
}

/// pane 总数：用于 tab 上限判断与按钮可见性。
pub fn pane_count<N: LayoutTree>(layout: &N) -> usize {
    match layout.layout_node() {
        LayoutNodeRef::Leaf(_) => 1,
        LayoutNodeRef::Split { first, second, .. } => pane_count(first) + pane_count(second),
    }
}

/// 拆分目标：优先活跃 pane；没有活跃 pane 时回退到首个叶子。
pub fn split_target<N: LayoutTree>(layout: &N, active: Option<PaneId>) -> Option<PaneId> {
    let ids = pane_ids(layout);
    active
        .filter(|pane_id| ids.contains(pane_id))
        .or_else(|| ids.first().copied())
}

/// 单个 split 两侧的矩形：先扣除分隔手柄，再按比例分配可用空间。
pub fn split_child_rects(rect: Rect, axis: Axis, ratio: f32, handle: f32) -> (Rect, Rect) {
    let ratio = clamp_split_ratio(ratio);
    match axis {
        Axis::Row => {
            let span = rect.w.max(0.);
            let handle = handle.clamp(0., span);
            let usable = span - handle;
            let first_w = usable * ratio;
            let second_w = usable - first_w;
            (
                Rect {
                    x: rect.x,
                    y: rect.y,
                    w: first_w,
                    h: rect.h,
                },
                Rect {
                    x: rect.x + first_w + handle,
                    y: rect.y,
                    w: second_w,
                    h: rect.h,
                },
            )
        }
        Axis::Column => {
            let span = rect.h.max(0.);
            let handle = handle.clamp(0., span);
            let usable = span - handle;
            let first_h = usable * ratio;
            let second_h = usable - first_h;
            (
                Rect {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w,
                    h: first_h,
                },
                Rect {
                    x: rect.x,
                    y: rect.y + first_h + handle,
                    w: rect.w,
                    h: second_h,
                },
            )
        }
    }
}

fn collect_rects<N: LayoutTree>(node: &N, rect: Rect, handle: f32, out: &mut Vec<(PaneId, Rect)>) {
    match node.layout_node() {
        LayoutNodeRef::Leaf(id) => out.push((id, rect)),
        LayoutNodeRef::Split {
            axis,
            ratio,
            first,
            second,
            ..
        } => {
            let (first_rect, second_rect) = split_child_rects(rect, axis, ratio, handle);
            collect_rects(first, first_rect, handle, out);
            collect_rects(second, second_rect, handle, out);
        }
    }
}

/// 所有叶子 pane 的矩形；两侧加分隔手柄精确铺满 `container`。
pub fn pane_rects<N: LayoutTree>(layout: &N, container: Rect, handle: f32) -> Vec<(PaneId, Rect)> {
    let mut out = Vec::new();
    collect_rects(layout, container, handle, &mut out);
    out
}

/// 指定 pane 的矩形。
pub fn pane_rect<N: LayoutTree>(
    layout: &N,
    pane_id: PaneId,
    container: Rect,
    handle: f32,
) -> Option<Rect> {
    pane_rects(layout, container, handle)
        .into_iter()
        .find(|(id, _)| *id == pane_id)
        .map(|(_, rect)| rect)
}

fn center(rect: Rect) -> (f32, f32) {
    (rect.x + rect.w / 2., rect.y + rect.h / 2.)
}

/// 按几何位置找方向上的相邻 pane；没有相邻 pane 时返回 `None`。
pub fn directional_neighbor<N: LayoutTree>(
    layout: &N,
    active: PaneId,
    direction: Direction,
    container: Rect,
    handle: f32,
) -> Option<PaneId> {
    let rects = pane_rects(layout, container, handle);
    let (_, active_rect) = rects.iter().find(|(id, _)| *id == active)?;
    let active_rect = *active_rect;
    let (active_x, active_y) = center(active_rect);

    let mut best: Option<(PaneId, f32, f32)> = None;
    for (pane_id, rect) in &rects {
        if *pane_id == active {
            continue;
        }
        let (x, y) = center(*rect);
        let usable = match direction {
            Direction::Left => rect.x + rect.w <= active_rect.x + f32::EPSILON,
            Direction::Right => rect.x >= active_rect.x + active_rect.w - f32::EPSILON,
            Direction::Up => rect.y + rect.h <= active_rect.y + f32::EPSILON,
            Direction::Down => rect.y >= active_rect.y + active_rect.h - f32::EPSILON,
        };
        if !usable {
            continue;
        }
        // 主轴距离优先，次轴距离用于同列/同行内择近。
        let (primary, secondary) = match direction {
            Direction::Left => (active_rect.x - (rect.x + rect.w), (active_y - y).abs()),
            Direction::Right => (
                rect.x - (active_rect.x + active_rect.w),
                (active_y - y).abs(),
            ),
            Direction::Up => (active_rect.y - (rect.y + rect.h), (active_x - x).abs()),
            Direction::Down => (
                rect.y - (active_rect.y + active_rect.h),
                (active_x - x).abs(),
            ),
        };
        let candidate = (primary.abs(), secondary);
        let replace = best.is_none_or(|(_, best_primary, best_secondary)| {
            candidate.0 < best_primary - f32::EPSILON
                || ((candidate.0 - best_primary).abs() <= f32::EPSILON
                    && candidate.1 < best_secondary)
        });
        if replace {
            best = Some((*pane_id, candidate.0, candidate.1));
        }
    }
    best.map(|(pane_id, _, _)| pane_id)
}

/// 聚焦 pane 路径上指定轴向最内侧（最深）的分屏：键盘调宽只动离焦点最近的那条线。
pub fn focused_split_for_resize<N: LayoutTree>(
    layout: &N,
    active: PaneId,
    axis: Axis,
) -> Option<(SplitId, f32)> {
    fn search<N: LayoutTree>(
        node: &N,
        active: PaneId,
        axis: Axis,
    ) -> Option<Option<(SplitId, f32)>> {
        match node.layout_node() {
            LayoutNodeRef::Leaf(id) => (id == active).then_some(None),
            LayoutNodeRef::Split {
                id,
                axis: node_axis,
                ratio,
                first,
                second,
            } => {
                let found = search(first, active, axis).or_else(|| search(second, active, axis))?;
                // 子树已找到同轴分屏时优先用子树（最内侧），否则用本节点。
                Some(match found {
                    Some(split) => Some(split),
                    None if node_axis == axis => Some((id, ratio)),
                    None => None,
                })
            }
        }
    }
    search(layout, active, axis).flatten()
}

impl PaneNodeSnapshot {
    pub fn leaves(&self) -> impl Iterator<Item = &PaneSnapshot> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out.into_iter()
    }

    fn collect_leaves<'a>(&'a self, out: &mut Vec<&'a PaneSnapshot>) {
        match self {
            PaneNodeSnapshot::Leaf(pane) => out.push(pane),
            PaneNodeSnapshot::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    pub fn find_pane(&self, pane_id: PaneId) -> Option<&PaneSnapshot> {
        match self {
            PaneNodeSnapshot::Leaf(pane) => (pane.id == pane_id).then_some(pane),
            PaneNodeSnapshot::Split { first, second, .. } => first
                .find_pane(pane_id)
                .or_else(|| second.find_pane(pane_id)),
        }
    }
}

/// 分屏查询与修改。
impl PaneNode {
    pub fn split_ratio(&self, split_id: SplitId) -> Option<f32> {
        match self {
            PaneNode::Leaf(_) => None,
            PaneNode::Split {
                id,
                ratio,
                first,
                second,
                ..
            } => {
                if *id == split_id {
                    return Some(*ratio);
                }
                first
                    .split_ratio(split_id)
                    .or_else(|| second.split_ratio(split_id))
            }
        }
    }

    pub fn set_split_ratio(&mut self, split_id: SplitId, ratio: f32) -> bool {
        match self {
            PaneNode::Leaf(_) => false,
            PaneNode::Split {
                id,
                ratio: current,
                first,
                second,
                ..
            } => {
                if *id == split_id {
                    *current = ratio;
                    return true;
                }
                first.set_split_ratio(split_id, ratio) || second.set_split_ratio(split_id, ratio)
            }
        }
    }

    pub fn leaves(&self) -> impl Iterator<Item = &Pane> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out.into_iter()
    }

    fn collect_leaves<'a>(&'a self, out: &mut Vec<&'a Pane>) {
        match self {
            PaneNode::Leaf(pane) => out.push(pane),
            PaneNode::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    pub fn find_pane(&self, pane_id: PaneId) -> Option<&Pane> {
        match self {
            PaneNode::Leaf(pane) => (pane.id == pane_id).then_some(pane),
            PaneNode::Split { first, second, .. } => first
                .find_pane(pane_id)
                .or_else(|| second.find_pane(pane_id)),
        }
    }

    pub fn find_pane_mut(&mut self, pane_id: PaneId) -> Option<&mut Pane> {
        match self {
            PaneNode::Leaf(pane) => (pane.id == pane_id).then_some(pane),
            PaneNode::Split { first, second, .. } => first
                .find_pane_mut(pane_id)
                .or_else(|| second.find_pane_mut(pane_id)),
        }
    }

    /// 用 `make` 替换第一个匹配的叶子。
    pub fn replace_leaf(self, pane_id: PaneId, make: impl FnOnce(Pane) -> PaneNode) -> PaneNode {
        let mut make = Some(make);
        self.replace_leaf_inner(pane_id, &mut make).0
    }

    fn replace_leaf_inner<F: FnOnce(Pane) -> PaneNode>(
        self,
        pane_id: PaneId,
        make: &mut Option<F>,
    ) -> (PaneNode, bool) {
        match self {
            PaneNode::Leaf(pane) if pane.id == pane_id => {
                let Some(make) = make.take() else {
                    return (PaneNode::Leaf(pane), false);
                };
                (make(pane), true)
            }
            PaneNode::Leaf(pane) => (PaneNode::Leaf(pane), false),
            PaneNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                let (first, hit) = first.replace_leaf_inner(pane_id, make);
                if hit {
                    return (
                        PaneNode::Split {
                            id,
                            axis,
                            ratio,
                            first: Box::new(first),
                            second,
                        },
                        true,
                    );
                }
                let (second, hit) = second.replace_leaf_inner(pane_id, make);
                (
                    PaneNode::Split {
                        id,
                        axis,
                        ratio,
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                    hit,
                )
            }
        }
    }

    /// 删除叶子；返回 `None` 表示未命中，`Some(None)` 表示删除后为空
    /// （根叶子），`Some(Some(node))` 为折叠后的树。
    ///
    /// `focus` 收下兄弟子树靠近分隔线的叶子：删除 `first` 侧取 `second`
    /// 子树第一个叶子，删除 `second` 侧取 `first` 子树最后一个叶子。
    pub fn remove_leaf(
        self,
        pane_id: PaneId,
        focus: &mut Option<PaneId>,
    ) -> Option<Option<PaneNode>> {
        match self {
            PaneNode::Leaf(pane) => (pane.id == pane_id).then_some(None),
            PaneNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                if let Some(PaneNode::Leaf(pane)) = Some(first.as_ref())
                    && pane.id == pane_id
                {
                    *focus = second.leaves().next().map(|pane| pane.id);
                    return Some(Some(*second));
                }
                if let Some(PaneNode::Leaf(pane)) = Some(second.as_ref())
                    && pane.id == pane_id
                {
                    *focus = first.leaves().last().map(|pane| pane.id);
                    return Some(Some(*first));
                }
                if let Some(result) = first.as_ref().clone().remove_leaf(pane_id, focus) {
                    return Some(Some(match result {
                        Some(first) => PaneNode::Split {
                            id,
                            axis,
                            ratio,
                            first: Box::new(first),
                            second,
                        },
                        None => *second,
                    }));
                }
                if let Some(result) = second.as_ref().clone().remove_leaf(pane_id, focus) {
                    return Some(Some(match result {
                        Some(second) => PaneNode::Split {
                            id,
                            axis,
                            ratio,
                            first,
                            second: Box::new(second),
                        },
                        None => *first,
                    }));
                }
                None
            }
        }
    }

    pub fn snapshot(&self, available: bool, runtime: &Runtime) -> PaneNodeSnapshot {
        match self {
            PaneNode::Leaf(pane) => {
                let session = runtime.pane_session.get(&pane.id).cloned();
                let cwd_available = pane.cwd.is_dir();
                let status = if session.is_some() {
                    PaneStatus::Live
                } else if runtime.starting.contains(&pane.id) {
                    PaneStatus::Starting
                } else if !available {
                    PaneStatus::Unavailable {
                        reason: PaneStatusReason::ProjectRootMissing,
                    }
                } else if !cwd_available {
                    PaneStatus::Unavailable {
                        reason: PaneStatusReason::CwdMissing,
                    }
                } else {
                    PaneStatus::Dormant {
                        reason: if runtime.spawn_failed.contains(&pane.id) {
                            PaneStatusReason::SpawnFailed
                        } else {
                            PaneStatusReason::NotStarted
                        },
                    }
                };
                PaneNodeSnapshot::Leaf(PaneSnapshot {
                    id: pane.id,
                    cwd: pane.cwd.clone(),
                    size: pane.size,
                    session,
                    cwd_available,
                    status,
                    program_status: runtime.program_status.get(&pane.id).cloned(),
                    has_unread: runtime.program_unread.contains(&pane.id),
                })
            }
            PaneNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => PaneNodeSnapshot::Split {
                id: *id,
                axis: *axis,
                ratio: *ratio,
                first: Box::new(first.snapshot(available, runtime)),
                second: Box::new(second.snapshot(available, runtime)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::TermSize;
    use super::*;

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
    fn split_child_rects_subtract_handle_and_cover_parent() {
        let container = Rect::new(0., 0., 400., 300.);
        let (first, second) = split_child_rects(container, Axis::Row, 0.5, 12.);
        assert!((first.w - 194.).abs() < 1e-4);
        assert!((second.x - 206.).abs() < 1e-4);
        assert!((second.w - 194.).abs() < 1e-4);
        assert!((first.w + 12. + second.w - container.w).abs() < 1e-4);

        let (first, second) = split_child_rects(container, Axis::Column, 0.25, 12.);
        assert!((first.h - 72.).abs() < 1e-4);
        assert!((second.y - 84.).abs() < 1e-4);
        assert!((second.h - 216.).abs() < 1e-4);
        assert!((first.h + 12. + second.h - container.h).abs() < 1e-4);
    }

    #[test]
    fn split_child_rects_clamps_degenerate_handle() {
        let container = Rect::new(0., 0., 5., 3.);
        let (first, second) = split_child_rects(container, Axis::Row, 0.5, 12.);
        assert_eq!(first.w, 0.);
        assert_eq!(second.w, 0.);
        assert!((first.w + 12_f32.min(5.) + second.w - 5.).abs() < 1e-4);
        assert_eq!(second.x, 5.);
        let (first, second) = split_child_rects(container, Axis::Column, 0.5, 12.);
        assert_eq!(first.h, 0.);
        assert_eq!(second.h, 0.);
        assert_eq!(second.y, 3.);
    }

    #[test]
    fn pane_rects_cover_container_with_nested_handles() {
        let layout = split(
            2,
            Axis::Row,
            0.25,
            leaf(1),
            split(3, Axis::Column, 0.5, leaf(2), leaf(3)),
        );
        let container = Rect::new(0., 0., 1000., 500.);
        let rects = pane_rects(&layout, container, 12.);
        let first = rects.iter().find(|(id, _)| *id == PaneId(1)).unwrap().1;
        let second = rects.iter().find(|(id, _)| *id == PaneId(2)).unwrap().1;
        let third = rects.iter().find(|(id, _)| *id == PaneId(3)).unwrap().1;
        assert!((first.w + 12. + second.w - container.w).abs() < 1e-4);
        assert!((second.h + 12. + third.h - container.h).abs() < 1e-4);
        assert_eq!(pane_rect(&layout, PaneId(3), container, 12.), Some(third));
    }

    #[test]
    fn directional_neighbor_follows_split_geometry() {
        let layout = split(1, Axis::Row, 0.5, leaf(1), leaf(2));
        assert_eq!(
            directional_neighbor(
                &layout,
                PaneId(1),
                Direction::Right,
                Rect::new(0., 0., 1000., 1000.),
                12.
            ),
            Some(PaneId(2))
        );
        assert_eq!(
            directional_neighbor(
                &layout,
                PaneId(2),
                Direction::Left,
                Rect::new(0., 0., 1000., 1000.),
                12.
            ),
            Some(PaneId(1))
        );
        assert_eq!(
            directional_neighbor(
                &layout,
                PaneId(1),
                Direction::Left,
                Rect::new(0., 0., 1000., 1000.),
                12.
            ),
            None
        );
        assert_eq!(
            directional_neighbor(
                &layout,
                PaneId(1),
                Direction::Down,
                Rect::new(0., 0., 1000., 1000.),
                12.
            ),
            None
        );

        let layout = split(
            2,
            Axis::Column,
            0.5,
            split(3, Axis::Row, 0.5, leaf(1), leaf(2)),
            split(4, Axis::Row, 0.5, leaf(3), leaf(4)),
        );
        assert_eq!(
            directional_neighbor(
                &layout,
                PaneId(1),
                Direction::Down,
                Rect::new(0., 0., 1000., 1000.),
                12.
            ),
            Some(PaneId(3))
        );
        assert_eq!(
            directional_neighbor(
                &layout,
                PaneId(4),
                Direction::Up,
                Rect::new(0., 0., 1000., 1000.),
                12.
            ),
            Some(PaneId(2))
        );
        assert_eq!(
            directional_neighbor(
                &layout,
                PaneId(3),
                Direction::Right,
                Rect::new(0., 0., 1000., 1000.),
                12.
            ),
            Some(PaneId(4))
        );
    }

    #[test]
    fn split_target_continues_inside_existing_layout() {
        let layout = split(
            2,
            Axis::Row,
            0.5,
            leaf(1),
            split(3, Axis::Column, 0.5, leaf(2), leaf(3)),
        );
        assert_eq!(split_target(&layout, Some(PaneId(2))), Some(PaneId(2)));
        assert_eq!(split_target(&layout, Some(PaneId(3))), Some(PaneId(3)));
        assert_eq!(split_target(&layout, None), Some(PaneId(1)));
        assert_eq!(split_target(&leaf(9), None), Some(PaneId(9)));
        assert_eq!(pane_count(&layout), 3);
        assert_eq!(pane_ids(&layout), vec![PaneId(1), PaneId(2), PaneId(3)]);
    }

    #[test]
    fn focused_split_for_resize_picks_innermost_matching_axis() {
        // pane2 路径：外层 Row(2) → 内层 Row(3)；Row 取最内侧 3，Column 无匹配。
        let layout = split(
            2,
            Axis::Row,
            0.4,
            leaf(1),
            split(3, Axis::Row, 0.6, leaf(2), leaf(3)),
        );
        assert_eq!(
            focused_split_for_resize(&layout, PaneId(2), Axis::Row),
            Some((SplitId(3), 0.6))
        );
        assert_eq!(
            focused_split_for_resize(&layout, PaneId(2), Axis::Column),
            None
        );
        // pane1 路径只有外层 Row(2)。
        assert_eq!(
            focused_split_for_resize(&layout, PaneId(1), Axis::Row),
            Some((SplitId(2), 0.4))
        );
        assert_eq!(
            focused_split_for_resize(&layout, PaneId(99), Axis::Row),
            None
        );
    }

    fn node_leaf(id: u64) -> PaneNode {
        PaneNode::Leaf(Pane {
            id: PaneId(id),
            cwd: "/tmp".into(),
            size: TermSize::default(),
        })
    }

    fn node_split(id: u64, axis: Axis, ratio: f32, first: PaneNode, second: PaneNode) -> PaneNode {
        PaneNode::Split {
            id: SplitId(id),
            axis,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    #[test]
    fn remove_leaf_focus_follows_edge_sibling() {
        let layout = node_split(
            2,
            Axis::Row,
            0.5,
            node_split(3, Axis::Column, 0.5, node_leaf(1), node_leaf(2)),
            node_leaf(3),
        );
        let mut focus = None;
        let result = layout.remove_leaf(PaneId(3), &mut focus).unwrap();
        assert!(result.is_some());
        // 删 second 侧叶子：取 first 子树最后一个叶子。
        assert_eq!(focus, Some(PaneId(2)));

        let layout = node_split(
            2,
            Axis::Row,
            0.5,
            node_leaf(1),
            node_split(3, Axis::Column, 0.5, node_leaf(2), node_leaf(3)),
        );
        let mut focus = None;
        layout.remove_leaf(PaneId(1), &mut focus).unwrap();
        // 删 first 侧叶子：取 second 子树第一个叶子。
        assert_eq!(focus, Some(PaneId(2)));
    }
}
