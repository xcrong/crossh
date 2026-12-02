// 横向滚动视口：仅保留 markdown 表格所需的横向 wheel 消费。
use crate::StyledExt as _;
use gpui::{
    App, Bounds, ContentMask, Element, ElementId, GlobalElementId, Hitbox, InteractiveElement as _,
    IntoElement, LayoutId, ParentElement as _, Pixels, Point, Position, ScrollEvent, ScrollHandle,
    StatefulInteractiveElement as _, Style, StyleRefinement, Styled as _, Window, div, px,
    relative,
};

/// 横向滚动视口：裁剪内容并消费横向主导的滚轮，纵向继续冒泡。
pub(crate) fn horizontal_scroll_area(
    id: impl Into<ElementId>,
    scroll_handle: &ScrollHandle,
    style: &StyleRefinement,
    child: impl IntoElement,
) -> impl IntoElement {
    let id = id.into();
    div()
        .w_full()
        .relative()
        .child(
            div()
                .id(id.clone())
                .w_full()
                .refine_style(style)
                .overflow_hidden()
                .track_scroll(scroll_handle)
                .child(child),
        )
        .child(ScrollableMask::new(scroll_handle).id(id))
}

/// 仅消费横向主导滚轮的遮罩，纵向直接冒泡给祖先滚动器。
struct ScrollableMask {
    id: ElementId,
    scroll_handle: ScrollHandle,
}

impl ScrollableMask {
    #[track_caller]
    fn new(scroll_handle: &ScrollHandle) -> Self {
        Self {
            scroll_handle: scroll_handle.clone(),
            id: ElementId::CodeLocation(*std::panic::Location::caller()),
        }
    }

    fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }
}

impl Element for ScrollableMask {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some((self.id.clone(), "horizontal").into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            position: Position::Absolute,
            flex_grow: 1.0,
            flex_shrink: 1.0,
            ..Default::default()
        };
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        let cover = Bounds {
            origin: Point {
                x: bounds.origin.x,
                y: bounds.origin.y - bounds.size.height,
            },
            size: bounds.size,
        };
        window.insert_hitbox(cover, gpui::HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let line_height = window.line_height();
        let bounds = hitbox.bounds;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.on_mouse_event({
                let view_id = window.current_view();
                let scroll_handle = self.scroll_handle.clone();
                let hitbox_id = hitbox.id;
                move |event: &ScrollEvent, phase, window, cx| {
                    if !(phase.capture() && hitbox_id.should_handle_scroll(window)) {
                        return;
                    }
                    let mut delta = event.delta.pixel_delta(line_height);
                    // 仅消费横向主导，纵向冒泡给祖先。
                    if delta.x.abs() < delta.y.abs() {
                        return;
                    }
                    delta.y = px(0.);
                    let mut offset = scroll_handle.offset();
                    offset.x += delta.x;
                    if offset != scroll_handle.offset() {
                        scroll_handle.set_offset(offset);
                        cx.notify(view_id);
                        cx.stop_propagation();
                    }
                }
            });
        });
    }
}
