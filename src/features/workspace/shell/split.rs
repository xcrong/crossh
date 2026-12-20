//! AppShell 分屏动作：递归分屏树的方向导航、拆分、比例调整与关闭当前窗格。
//!
//! 分屏树归 daemon；本模块只把命令翻译成 `SplitPane`/`ClosePane`/`ActivatePane`，
//! 纯几何与查询统一来自 `crossh-session::workspace::layout`。

use gpui::Window;

use super::*;
use crate::features::workspace::split_model;
use crate::features::workspace::toaster::{ToastNotice, ToastTone};
use crossh_core::i18n;
use crossh_session::workspace::layout::{
    Direction, Rect, clamp_split_ratio, directional_neighbor, focused_split_for_resize,
    split_target,
};
use crossh_session::workspace::{Axis, PaneNodeSnapshot, SplitId};

impl AppShell {
    pub(crate) fn handle_split_terminal_horizontal(
        &mut self,
        _: &crate::features::workspace::shell::SplitTerminalHorizontal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_terminal_horizontal(window, cx);
    }

    pub(crate) fn handle_split_terminal_vertical(
        &mut self,
        _: &crate::features::workspace::shell::SplitTerminalVertical,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_terminal_vertical(window, cx);
    }

    pub(crate) fn handle_close_focused_pane(
        &mut self,
        _: &crate::features::workspace::shell::CloseFocusedPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_focused_pane(window, cx);
    }

    pub(crate) fn handle_focus_split_left(
        &mut self,
        _: &crate::features::workspace::shell::FocusSplitLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_split_focus(Direction::Left, window, cx);
    }

    pub(crate) fn handle_focus_split_right(
        &mut self,
        _: &crate::features::workspace::shell::FocusSplitRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_split_focus(Direction::Right, window, cx);
    }

    pub(crate) fn handle_focus_split_up(
        &mut self,
        _: &crate::features::workspace::shell::FocusSplitUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_split_focus(Direction::Up, window, cx);
    }

    pub(crate) fn handle_focus_split_down(
        &mut self,
        _: &crate::features::workspace::shell::FocusSplitDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_split_focus(Direction::Down, window, cx);
    }

    pub(crate) fn handle_resize_split_left(
        &mut self,
        _: &crate::features::workspace::shell::ResizeSplitLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resize_focused_split(Direction::Left, cx);
    }

    pub(crate) fn handle_resize_split_right(
        &mut self,
        _: &crate::features::workspace::shell::ResizeSplitRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resize_focused_split(Direction::Right, cx);
    }

    pub(crate) fn handle_resize_split_up(
        &mut self,
        _: &crate::features::workspace::shell::ResizeSplitUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resize_focused_split(Direction::Up, cx);
    }

    pub(crate) fn handle_resize_split_down(
        &mut self,
        _: &crate::features::workspace::shell::ResizeSplitDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resize_focused_split(Direction::Down, cx);
    }

    /// ⌘⌥Shift+方向键：横向键调 Row、纵向键调 Column 的最内侧分屏，步长 ±0.02。
    fn resize_focused_split(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if self.scratch_visible {
            return;
        }
        let Some(tab) = self.workspace.active_tab() else {
            return;
        };
        let Some(active) = tab.active_pane else {
            return;
        };
        let (axis, delta) = match direction {
            Direction::Left => (Axis::Row, -0.02),
            Direction::Right => (Axis::Row, 0.02),
            Direction::Up => (Axis::Column, -0.02),
            Direction::Down => (Axis::Column, 0.02),
        };
        let Some((split_id, ratio)) = focused_split_for_resize(&tab.layout, active, axis) else {
            return;
        };
        self.commit_split_ratio(split_id, ratio + delta, cx);
    }

    /// 快捷键、命令面板与状态栏：始终在活跃 pane 上继续拆分（已有分屏时形成嵌套）。
    pub(crate) fn split_terminal_horizontal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_active_pane(Axis::Row, window, cx);
    }

    pub(crate) fn split_terminal_vertical(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.split_active_pane(Axis::Column, window, cx);
    }

    fn split_active_pane(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        // Scratch 悬浮时不拆背后终端：焦点在临时终端内，cmd-d 冒泡到 #app-shell
        // 也应直接丢弃，避免误拆工作区分屏。
        if self.scratch_visible {
            return;
        }
        let Some(tab) = self.workspace.active_tab() else {
            return;
        };
        let Some(pane_id) = split_target(&tab.layout, tab.active_pane) else {
            return;
        };
        let (available_width, available_height) = self.available_main_size(window);
        let capability = split_model::split_capability(
            &tab.layout,
            Some(pane_id),
            axis,
            available_width.as_f32(),
            available_height.as_f32(),
            self.scratch_visible,
        );
        if capability != split_model::SplitCapability::Ready {
            if !matches!(capability, split_model::SplitCapability::NoActivePane) {
                self.show_toast(
                    ToastNotice::new(
                        i18n::text(split_model::split_tooltip_key(axis, capability)),
                        ToastTone::Info,
                    ),
                    cx,
                );
            }
            return;
        }
        self.send_workspace_op(
            WorkspaceOp::SplitPane {
                pane_id,
                axis,
                cwd: None,
            },
            cx,
        );
    }

    /// 关闭当前活跃 pane；复用运行中命令确认与 daemon 单 pane 关闭操作。
    pub(crate) fn close_focused_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scratch_visible {
            return;
        }
        let Some(pane_id) = self.workspace.focused_pane() else {
            return;
        };
        self.request_close_pane(pane_id, window, cx);
    }

    pub(crate) fn move_split_focus(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scratch_visible {
            return;
        }
        let Some(tab) = self.workspace.active_tab() else {
            return;
        };
        let Some(active) = tab.active_pane else {
            return;
        };
        let (available_width, available_height) = self.available_main_size(window);
        let target = directional_neighbor(
            &tab.layout,
            active,
            direction,
            Rect::new(0., 0., available_width.as_f32(), available_height.as_f32()),
            split_model::SPLIT_HANDLE_WIDTH,
        );
        if let Some(pane_id) = target {
            self.focus_pane(pane_id, cx);
        }
    }

    /// 分屏比例提交：拖拽结束时调用。
    pub(crate) fn commit_split_ratio(
        &mut self,
        split_id: SplitId,
        ratio: f32,
        cx: &mut Context<Self>,
    ) {
        let ratio = clamp_split_ratio(ratio);
        let unchanged = self
            .workspace
            .snapshot
            .projects
            .iter()
            .flat_map(|project| &project.tabs)
            .any(|tab| match &tab.layout {
                PaneNodeSnapshot::Split {
                    id, ratio: current, ..
                } if *id == split_id => (*current - ratio).abs() < f32::EPSILON,
                _ => false,
            });
        if unchanged {
            return;
        }
        self.workspace.split_drag_cell.set(None);
        self.send_workspace_op(WorkspaceOp::SetSplitRatio { split_id, ratio }, cx);
    }
}
