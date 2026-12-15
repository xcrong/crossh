//! 面板拖拽调宽组件，纯渲染逻辑，无业务依赖。

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, DispatchPhase, Div, ElementId, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, RenderOnce, Stateful,
    Styled, Window, canvas, div, prelude::FluentBuilder, px,
};

pub use crossh_ui_base::{SplitAxis, SplitHandleSide};
use crossh_ui_base::{clamp_size, drag_height, drag_width};

use crate::theme;

/// 面板拖拽调宽组件：一个透明的 bounds 采集 canvas 加一个绝对定位的拖拽手柄。
///
/// 组件是无状态的：`dragging`/`value` 单元格由调用方持有，clamp 范围由调用方传入，
/// 组件只负责把指针移动换算成尺寸写入 `value` 单元格（水平为宽度，垂直为高度）。
#[derive(IntoElement)]
pub struct SplitResizer {
    id: ElementId,
    dragging: Rc<Cell<bool>>,
    value: Rc<Cell<f32>>,
    min_size: f32,
    max_size: f32,
    handle_side: SplitHandleSide,
    axis: SplitAxis,
    line: bool,
}
impl SplitResizer {
    pub fn new(id: impl Into<ElementId>, dragging: Rc<Cell<bool>>, value: Rc<Cell<f32>>) -> Self {
        Self {
            id: id.into(),
            dragging,
            value,
            min_size: 0.0,
            max_size: f32::MAX,
            handle_side: SplitHandleSide::default(),
            axis: SplitAxis::Horizontal,
            line: false,
        }
    }

    pub fn min_size(mut self, min_size: f32) -> Self {
        self.min_size = min_size;
        self
    }

    pub fn max_size(mut self, max_size: f32) -> Self {
        self.max_size = max_size;
        self
    }

    pub fn min_width(self, v: f32) -> Self {
        self.min_size(v)
    }

    pub fn max_width(self, v: f32) -> Self {
        self.max_size(v)
    }

    /// 显式指定手柄方向（仅水平轴生效，垂直轴固定为 bottom，设置无效）。
    pub fn handle_side(mut self, handle_side: SplitHandleSide) -> Self {
        self.handle_side = handle_side;
        self
    }

    pub fn vertical(mut self) -> Self {
        self.axis = SplitAxis::Vertical;
        self
    }

    /// 在手柄内渲染 1px 视觉线（拖拽中/悬停高亮）。
    ///
    /// 生产消费者：终端分栏、侧边栏两处（渲染视觉分隔线）；Git 变更/历史面板不调用（无视觉线）。勿删。
    pub fn line(mut self) -> Self {
        self.line = true;
        self
    }

    /// 透明 canvas：采集自身 bounds，并在拖拽时按指针位置更新尺寸单元格。
    fn render_backing(
        &self,
        bounds: &Rc<Cell<Option<Bounds<Pixels>>>>,
        is_vertical: bool,
    ) -> impl IntoElement + use<> {
        let min_size = self.min_size;
        let max_size = self.max_size;
        let handle_side = self.handle_side;
        canvas(
            {
                let bounds = bounds.clone();
                move |canvas_bounds, _window, _cx| bounds.set(Some(canvas_bounds))
            },
            {
                let bounds = bounds.clone();
                let value_cell = self.value.clone();
                let dragging = self.dragging.clone();
                move |_canvas_bounds, _state, window, _cx| {
                    window.on_mouse_event({
                        let bounds = bounds.clone();
                        let value_cell = value_cell.clone();
                        let dragging = dragging.clone();
                        move |event: &MouseMoveEvent, phase, window, _cx| {
                            if !matches!(phase, DispatchPhase::Bubble) {
                                return;
                            }
                            if !dragging.get() {
                                return;
                            }
                            let Some(bounds) = bounds.get() else {
                                return;
                            };
                            let raw = if is_vertical {
                                drag_height(&bounds, event.position.y)
                            } else {
                                drag_width(handle_side, &bounds, event.position.x)
                            };
                            let value = clamp_size(raw, min_size, max_size);
                            value_cell.set(value);
                            window.refresh();
                        }
                    });
                    window.on_mouse_event({
                        let dragging = dragging.clone();
                        move |_event: &MouseUpEvent, phase, window, _cx| {
                            if !matches!(phase, DispatchPhase::Bubble) {
                                return;
                            }
                            if dragging.replace(false) {
                                window.refresh();
                            }
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full()
    }

    /// 绝对定位的拖拽手柄，按轴向分派。
    fn render_handle(self, is_vertical: bool, resizing: bool) -> Stateful<Div> {
        if is_vertical {
            self.render_vertical_handle(resizing)
        } else {
            self.render_horizontal_handle(resizing)
        }
    }

    fn render_vertical_handle(self, resizing: bool) -> Stateful<Div> {
        div()
            .id(self.id)
            .absolute()
            .left_0()
            .bottom(px(-6.))
            .w_full()
            .h(px(12.))
            .cursor_row_resize()
            .when(self.line, |this| {
                // 12px 命中区：1px 线 + 居中短 grip，hover/拖拽时 grip 转 accent。
                this.flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .children([
                        div()
                            .flex_1()
                            .h(px(1.))
                            .bg(if resizing {
                                theme::accent()
                            } else {
                                theme::border()
                            })
                            .into_any_element(),
                        div()
                            .w(px(28.))
                            .h(px(3.))
                            .flex_none()
                            .rounded_full()
                            .bg(if resizing {
                                theme::accent()
                            } else {
                                theme::border_strong()
                            })
                            .hover(|style| style.bg(theme::accent()))
                            .into_any_element(),
                        div()
                            .flex_1()
                            .h(px(1.))
                            .bg(if resizing {
                                theme::accent()
                            } else {
                                theme::border()
                            })
                            .into_any_element(),
                    ])
            })
            .on_mouse_down(MouseButton::Left, {
                let dragging = self.dragging.clone();
                move |_event: &MouseDownEvent, window, _cx| {
                    dragging.set(true);
                    window.refresh();
                }
            })
    }

    fn render_horizontal_handle(self, resizing: bool) -> Stateful<Div> {
        div()
            .id(self.id)
            .absolute()
            .top_0()
            .when(self.handle_side == SplitHandleSide::Left, |this| {
                this.left(px(-6.))
            })
            .when(self.handle_side == SplitHandleSide::Right, |this| {
                this.right(px(-6.))
            })
            .w(px(12.))
            .h_full()
            .cursor_col_resize()
            .when(self.line, |this| {
                this.flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .children([
                        div()
                            .flex_1()
                            .w(px(1.))
                            .bg(if resizing {
                                theme::accent()
                            } else {
                                theme::border()
                            })
                            .into_any_element(),
                        div()
                            .w(px(3.))
                            .h(px(28.))
                            .flex_none()
                            .rounded_full()
                            .bg(if resizing {
                                theme::accent()
                            } else {
                                theme::border_strong()
                            })
                            .hover(|style| style.bg(theme::accent()))
                            .into_any_element(),
                        div()
                            .flex_1()
                            .w(px(1.))
                            .bg(if resizing {
                                theme::accent()
                            } else {
                                theme::border()
                            })
                            .into_any_element(),
                    ])
            })
            .on_mouse_down(MouseButton::Left, {
                let dragging = self.dragging.clone();
                move |_event: &MouseDownEvent, window, _cx| {
                    dragging.set(true);
                    window.refresh();
                }
            })
    }
}
impl RenderOnce for SplitResizer {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let is_vertical = self.axis == SplitAxis::Vertical;
        let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        let backing = self.render_backing(&bounds, is_vertical);

        let resizing = self.dragging.get();
        let handle = self.render_handle(is_vertical, resizing);

        div().absolute().size_full().child(backing).child(handle)
    }
}
