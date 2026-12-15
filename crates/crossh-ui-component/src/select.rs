//! 无状态 Select 下拉：触发器 + 视口钳制的面板 + scrim。
//!
//! 贴合现有 `Button`/`Toggle` 的 `RenderOnce` + builder 范式：父视图持有
//! `selected` 与 `is_open`，组件仅负责渲染与事件转发。

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Anchor, AnimationExt, AnyElement, App, Bounds, ClickEvent, Deferred, Div, ElementId,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseMoveEvent, ParentElement,
    Pixels, RenderOnce, ScrollHandle, SharedString, Size, Stateful, StatefulInteractiveElement,
    Styled, Window, anchored, canvas, deferred, div, point, prelude::FluentBuilder, px, size,
};

use crossh_ui::icons;
use crossh_ui_base::{PopupRequest, StepDirection, clamp_origin, next_index, place_popup};

use crate::theme;

// ── 常量：仅参考 context_menu 的思路，自行定义避免直接依赖 ──
// 触发器未采集时的回退宽度
const SELECT_FALLBACK_WIDTH: f32 = 216.0;
// 面板最大高度（max_h）
const SELECT_MAX_HEIGHT: f32 = 240.0;
// 单行高度
const SELECT_ITEM_HEIGHT: f32 = 32.0;
// 触发器与面板的垂直间距（触发器高度用 theme::CONTROL_MD）
const SELECT_TRIGGER_GAP: f32 = 4.0;

/// 单个选项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectOption {
    /// 稳定 id，用于 element id 派生
    pub id: String,
    /// 显示文本
    pub label: SharedString,
}

impl SelectOption {
    /// 新建可用选项
    pub fn new(id: impl Into<String>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

type ToggleHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// 跨帧存活的键盘状态（keyed state）：焦点、键盘高亮行、展开边沿与面板滚动。
///
/// 高亮用 `Rc<Cell>` 而非实体更新：键回调发生在事件派发中，直接 update
/// keep-alive 实体会与宿主视图的更新上下文重入（见测试宿主的注释）。
#[derive(Clone)]
struct SelectKeyedState {
    focus: FocusHandle,
    highlighted: Rc<Cell<Option<usize>>>,
    was_open: Rc<Cell<bool>>,
    scroll: ScrollHandle,
    /// 上一帧实测的触发器边框（定位翻转 + 面板宽度跟随触发器全宽时用）。
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// 无状态 Select：渲染触发器与可选的下拉面板。
#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    options: Vec<SelectOption>,
    selected_index: Option<usize>,
    placeholder: Option<SharedString>,
    is_open: bool,
    on_toggle: Option<ToggleHandler>,
    on_select: Option<SelectHandler>,
}

impl Select {
    /// 以 id 创建
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            options: Vec::new(),
            selected_index: None,
            placeholder: None,
            is_open: false,
            on_toggle: None,
            on_select: None,
        }
    }

    /// 选项列表
    pub fn options(mut self, options: Vec<SelectOption>) -> Self {
        self.options = options;
        self
    }

    /// 当前选中索引
    pub fn selected(mut self, index: Option<usize>) -> Self {
        self.selected_index = index;
        self
    }

    /// 未选中时的占位文本
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// 面板是否展开（受控）
    pub fn is_open(mut self, is_open: bool) -> Self {
        self.is_open = is_open;
        self
    }

    /// 触发器/遮罩点击时的切换回调
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }

    /// 选中某行时的回调
    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_open = self.is_open;
        let placeholder = self.placeholder.clone();
        let selected_index = self.selected_index;
        let on_toggle = self.on_toggle.clone();
        let on_select = self.on_select.clone();
        let options = self.options.clone();

        // 焦点句柄与键盘高亮（与 Button 相同的 keyed_state 模式）
        let keyed = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| SelectKeyedState {
                focus: cx.focus_handle(),
                highlighted: Rc::new(Cell::new(None)),
                was_open: Rc::new(Cell::new(false)),
                scroll: ScrollHandle::new(),
                trigger_bounds: Rc::new(Cell::new(None)),
            })
            .read(cx)
            .clone();
        let focus = keyed.focus.clone();
        let focused = focus.is_focused(window);
        // 每次展开的瞬间把键盘高亮对齐到已选行；高亮只在面板打开期间有意义。
        if is_open && !keyed.was_open.get() {
            keyed
                .highlighted
                .set(selected_index.filter(|&idx| idx < options.len()));
        }
        keyed.was_open.set(is_open);
        let highlighted = keyed.highlighted.get().filter(|&idx| idx < options.len());
        keyed.highlighted.set(highlighted);
        if is_open && let Some(idx) = highlighted {
            keyed.scroll.scroll_to_item(idx);
        }

        // 显示文本：选中 label 或 placeholder
        let display_label: Option<SharedString> =
            selected_index.and_then(|idx| options.get(idx).map(|opt| opt.label.clone()));

        // 触发器
        let mut trigger = div()
            .id(self.id.clone())
            .h(px(theme::CONTROL_MD))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .relative()
            .bg(theme::canvas())
            .border_1()
            .border_color(theme::border())
            .rounded(px(theme::RADIUS_SM))
            .text_xs()
            .text_color(theme::text())
            .cursor_pointer()
            .hover(|style| style.border_color(theme::border_strong()))
            .track_focus(&focus.tab_stop(true).tab_index(0))
            .when(focused, |this| {
                this.border_color(theme::accent())
                    .shadow(theme::elevation_low())
            });

        trigger = trigger.on_key_down(select_key_down_handler(
            is_open,
            selected_index,
            options.len(),
            keyed.clone(),
            on_toggle.clone(),
            on_select.clone(),
        ));

        // 展开时不注册触发器点击：遮罩已拦截触发器区域的鼠标点击，且 Enter 的
        // 键盘合成 click 在展开时应无事可做（提交由上面的键处理负责）。
        if !is_open && let Some(handler) = on_toggle.clone() {
            let handler = handler.clone();
            trigger = trigger.on_click(move |event, window, cx| {
                handler(event, window, cx);
            });
        }

        // 触发器内容：label/placeholder + chevron
        trigger = trigger
            .child(render_select_label(display_label, placeholder))
            .child(icons::icon(icons::IconName::ChevronDown, 14.).text_color(theme::muted_text()));

        // 采集触发器实测边框：render 阶段没有布局后边框，面板定位/宽度只能用上一帧边框。
        let trigger_bounds_cell = keyed.trigger_bounds.clone();
        trigger = trigger.child(
            canvas(
                move |bounds, _window, _cx| trigger_bounds_cell.set(Some(bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );

        // 外层容器：触发器 + （可选）遮罩与面板
        let mut outer = div().flex().flex_col().child(trigger);

        if is_open {
            let viewport = window.viewport_size();
            outer = outer
                .child(render_select_scrim(&self.id, viewport, &on_toggle))
                .child(render_select_panel(SelectPanelParts {
                    id: &self.id,
                    options: &options,
                    selected_index,
                    highlighted,
                    highlighted_cell: &keyed.highlighted,
                    scroll: &keyed.scroll,
                    on_select: &on_select,
                    viewport,
                    trigger_bounds: keyed.trigger_bounds.get(),
                }));
        }

        outer
    }
}

/// 触发器键盘处理（highlight-then-commit）：展开时方向键只移动高亮（不回调
/// on_select），Enter/Space 才提交高亮行，Esc 关面板不提交，Tab 关面板并把
/// 焦点还给默认 Tab 移动。关闭时 Enter/Space 不手动处理：交给 GPUI 的键盘
/// 合成 click（触发器的 on_click），手动再调 toggle 会与合成 click 双翻转。
fn select_key_down_handler(
    is_open: bool,
    selected_index: Option<usize>,
    options_len: usize,
    keyed: SelectKeyedState,
    on_toggle: Option<ToggleHandler>,
    on_select: Option<SelectHandler>,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    move |event: &KeyDownEvent, window, cx| {
        let key = event.keystroke.key.to_lowercase();
        if key == "tab" {
            if is_open && let Some(handler) = &on_toggle {
                handler(&ClickEvent::default(), window, cx);
            }
            return;
        }
        if !is_open {
            return;
        }
        if key == "enter" || key == " " || key == "space" {
            let commit = keyed
                .highlighted
                .get()
                .filter(|&idx| idx < options_len)
                .or(selected_index);
            if let (Some(idx), Some(handler)) = (commit, &on_select) {
                handler(idx, window, cx);
            }
            cx.stop_propagation();
        } else if key == "escape" {
            if let Some(handler) = &on_toggle {
                handler(&ClickEvent::default(), window, cx);
            }
            cx.stop_propagation();
        } else if key == "arrowdown" || key == "down" || key == "arrowup" || key == "up" {
            let direction = if key == "arrowdown" || key == "down" {
                StepDirection::Next
            } else {
                StepDirection::Prev
            };
            let current = keyed.highlighted.get().or(selected_index);
            if let Some(idx) = next_index(options_len, current, direction) {
                keyed.highlighted.set(Some(idx));
                keyed.scroll.scroll_to_item(idx);
                window.refresh();
            }
            cx.stop_propagation();
        }
    }
}

/// 触发器的显示文本：选中 label、占位文本或空占位盒。
fn render_select_label(
    display_label: Option<SharedString>,
    placeholder: Option<SharedString>,
) -> AnyElement {
    if let Some(label) = display_label {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child(label)
            .into_any_element()
    } else if let Some(placeholder) = placeholder {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(theme::faint_text())
            .child(placeholder)
            .into_any_element()
    } else {
        div().flex_1().into_any_element()
    }
}

/// 面板中的单行选项。
fn render_select_option_row(
    id: &ElementId,
    option: &SelectOption,
    idx: usize,
    selected: bool,
    highlighted: bool,
    highlighted_cell: &Rc<Cell<Option<usize>>>,
    on_select: &Option<SelectHandler>,
) -> Stateful<Div> {
    let label = option.label.clone();
    let row_id = ElementId::Name(format!("{id}-option-{}", option.id).into());
    let mut row = div()
        .id(row_id)
        .h(px(SELECT_ITEM_HEIGHT))
        .flex_shrink_0()
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(theme::RADIUS_XS))
        .text_xs()
        .text_color(theme::text())
        .when(selected, |this| this.bg(theme::accent_soft()))
        .when(!selected && highlighted, |this| {
            this.bg(theme::hover_layer())
        })
        .cursor_pointer()
        .hover(move |style| {
            style.bg(if selected {
                gpui::Hsla::from(theme::accent_soft())
            } else {
                theme::hover_layer()
            })
        })
        .active(move |style| {
            style.bg(if selected {
                gpui::Hsla::from(theme::accent_soft())
            } else {
                theme::active_layer()
            })
        })
        // hover 同步键盘高亮：鼠标行就是 Enter 将提交的行。
        .on_mouse_move({
            let highlighted_cell = highlighted_cell.clone();
            move |_event: &MouseMoveEvent, window, _cx| {
                if highlighted_cell.get() != Some(idx) {
                    highlighted_cell.set(Some(idx));
                    window.refresh();
                }
            }
        });

    if let Some(handler) = on_select {
        let handler = handler.clone();
        row = row.on_click(move |_event, window, cx| {
            // 阻止冒泡：面板是触发器的子元素，若不拦截，
            // 行点击会继续冒泡到触发器的 on_click 二次翻转。
            cx.stop_propagation();
            handler(idx, window, cx);
        });
    }

    // 选中标识
    if selected {
        row = row
            .child(icons::icon(icons::IconName::Check, icons::ICON_SM).text_color(theme::accent()));
    } else {
        row = row.child(div().w(px(icons::ICON_SM)).h(px(icons::ICON_SM)));
    }

    row.child(div().flex_1().min_w_0().truncate().child(label))
}

/// 全屏 scrim：浮层覆盖整个窗口（snap_to_window 会把锚定在触发器上的
/// 视口尺寸遮罩对齐回窗口原点），点击任意处（含触发器自身）关闭面板并
/// 阻止冒泡，避免触发 trigger 的 on_click 二次翻转。
fn render_select_scrim(
    id: &ElementId,
    viewport: Size<Pixels>,
    on_toggle: &Option<ToggleHandler>,
) -> Deferred {
    let scrim_id = ElementId::Name(format!("{id}-scrim").into());
    let mut scrim = div()
        .id(scrim_id)
        .w(viewport.width)
        .h(viewport.height)
        .occlude();
    if let Some(handler) = on_toggle {
        let handler = handler.clone();
        scrim = scrim.on_click(move |event, window, cx| {
            handler(event, window, cx);
            cx.stop_propagation();
        });
    }
    deferred(anchored().snap_to_window().child(scrim)).priority(0)
}

/// `render_select_panel` 的输入字段：由 `render` 组装后传入，避免参数膨胀。
struct SelectPanelParts<'a> {
    id: &'a ElementId,
    options: &'a [SelectOption],
    selected_index: Option<usize>,
    highlighted: Option<usize>,
    highlighted_cell: &'a Rc<Cell<Option<usize>>>,
    scroll: &'a ScrollHandle,
    on_select: &'a Option<SelectHandler>,
    viewport: Size<Pixels>,
    trigger_bounds: Option<Bounds<Pixels>>,
}

/// 下拉面板：deferred 浮层。用上一帧实测的触发器边框经 `place_popup`
/// （与右键菜单同一套翻转几何）定原点：默认触发器正下方、越界翻到正上方；
/// 横轴不跟随翻转，改为把触发器左缘钳进视口。边框未采集的首帧退回左上角假设。
fn render_select_panel(parts: SelectPanelParts<'_>) -> Deferred {
    let SelectPanelParts {
        id,
        options,
        selected_index,
        highlighted,
        highlighted_cell,
        scroll,
        on_select,
        viewport,
        trigger_bounds,
    } = parts;
    let trigger = trigger_bounds.unwrap_or_else(|| {
        Bounds::new(
            point(px(0.), px(0.)),
            size(px(SELECT_FALLBACK_WIDTH), px(theme::CONTROL_MD)),
        )
    });
    // 面板宽度跟随触发器实测宽（触发器全宽时即全宽）；未采集时退回固定宽。
    let panel_width = if trigger.size.width > px(0.) {
        trigger.size.width.as_f32()
    } else {
        SELECT_FALLBACK_WIDTH
    };
    // 高度估算与渲染对齐：p_1 上下 + 行高×n + gap_1×(n-1) + 边框，钳上限。
    let estimated_height = if options.is_empty() {
        2. * theme::SPACE_1 + 2.
    } else {
        (2. * theme::SPACE_1
            + options.len() as f32 * SELECT_ITEM_HEIGHT
            + (options.len() - 1) as f32 * theme::SPACE_1
            + 2.)
            .min(SELECT_MAX_HEIGHT)
    };
    let popup_size = size(px(panel_width), px(estimated_height));
    // place_popup 以「锚点+gap」向右下展开、越界翻到「锚点-尺寸-gap」。取锚点为
    // 触发器左缘中点、gap = 半高+间距：默认原点 = 左下+间距，翻转原点 = 左上-间距-高。
    let gap = theme::CONTROL_MD / 2. + SELECT_TRIGGER_GAP;
    let anchor = point(
        px(trigger.origin.x.as_f32() - gap),
        px(trigger.origin.y.as_f32() + trigger.size.height.as_f32() / 2.),
    );
    let placement = place_popup(
        &PopupRequest::new(anchor, popup_size, viewport)
            .with_gap(px(gap))
            .with_margin(px(8.)),
    );
    let origin = clamp_origin(
        point(trigger.origin.x, placement.origin().y),
        popup_size,
        viewport,
        px(8.),
    );

    let panel_id = ElementId::Name(format!("{id}-panel").into());
    let mut panel = div()
        .id(panel_id)
        .w(px(panel_width))
        .max_h(px(SELECT_MAX_HEIGHT))
        .p_1()
        .flex()
        .flex_col()
        .gap_1()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border_strong())
        .rounded(px(theme::RADIUS_MD))
        .shadow(theme::elevation_mid());

    for (idx, option) in options.iter().enumerate() {
        panel = panel.child(render_select_option_row(
            id,
            option,
            idx,
            Some(idx) == selected_index,
            highlighted == Some(idx),
            highlighted_cell,
            on_select,
        ));
    }

    // 面板入场：与右键菜单同一档 popover 动效（淡入 + 轻微上移）。
    let panel = panel.with_animation(
        ElementId::Name(format!("{id}-panel-enter").into()),
        crossh_ui::motion::enter_popover(),
        |el, t| el.opacity(t).mt(px((1.0 - t) * 4.0)),
    );

    deferred(
        anchored()
            .anchor(Anchor::TopLeft)
            .position(origin)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .priority(1)
}

#[cfg(test)]
mod tests {
    use super::{Select, SelectOption};
    use gpui::prelude::*;
    use gpui::{
        Context, InputEvent, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
        MouseUpEvent, Pixels, Point, TestAppContext, Window, div, point, px, size,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    // ── 行为契约 ──────────────────────────────────────────────────────────
    // 回归用例：点击外部关闭、点击已选/首项触发 on_select 并关闭、打开时
    // 点击触发器关闭（不二次翻转）。坐标假设：触发器在窗口左上角 (0,0) 起、
    // 高度 32px；面板锚定在触发器正下方 36px，宽度 216px。
    //
    // 宿主状态放在 Rc<RefCell>：事件回调不更新 root view（GPUI 中窗口根的
    // 事件派发运行在其更新上下文中，对同一实体再 update 会 re-entrant
    // panic），只写共享状态并 `window.refresh()` 触发重绘。

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct HostState {
        is_open: bool,
        toggles: usize,
        selects: Vec<usize>,
    }

    #[derive(Clone)]
    struct SelectHost {
        state: Rc<RefCell<HostState>>,
    }

    impl SelectHost {
        fn view(state: HostState) -> Self {
            Self {
                state: Rc::new(RefCell::new(state)),
            }
        }
    }

    impl Render for SelectHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let options = vec![
                SelectOption::new("auto", "Auto detect"),
                SelectOption::new("editor-a", "Editor A"),
                SelectOption::new("editor-b", "Editor B"),
            ];
            let open = self.state.borrow().is_open;
            let selected = self.state.borrow().selects.last().copied();
            let state = self.state.clone();
            let toggle_state = self.state.clone();
            div().size_full().child(
                Select::new("sel")
                    .options(options)
                    .selected(selected)
                    .placeholder("Choose editor")
                    .is_open(open)
                    .on_toggle(move |_ev, window, _cx| {
                        let mut state = toggle_state.borrow_mut();
                        state.toggles += 1;
                        state.is_open = !state.is_open;
                        drop(state);
                        window.refresh();
                    })
                    .on_select(move |idx, window, _cx| {
                        let mut state = state.borrow_mut();
                        state.selects.push(idx);
                        state.is_open = false;
                        drop(state);
                        window.refresh();
                    }),
            )
        }
    }

    #[allow(clippy::type_complexity)]
    fn click(
        window: &gpui::WindowHandle<SelectHost>,
        cx: &mut TestAppContext,
        position: Point<Pixels>,
    ) {
        window
            .update(cx, |_, window, cx| {
                window.dispatch_event(
                    MouseDownEvent {
                        position,
                        modifiers: Modifiers::default(),
                        button: MouseButton::Left,
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    MouseUpEvent {
                        position,
                        modifiers: Modifiers::default(),
                        button: MouseButton::Left,
                        click_count: 1,
                    }
                    .to_platform_input(),
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn press_key(window: &gpui::WindowHandle<SelectHost>, cx: &mut TestAppContext, key: &str) {
        // 走 update_window 而非 WindowHandle::update：键事件派发前会先 draw 一次，
        // 持着宿主实体的 update 闭包再派发会嵌套更新同一实体而 panic（按钮测试同款）。
        cx.update_window((*window).into(), |_, window, cx| {
            window.dispatch_event(
                KeyDownEvent {
                    keystroke: Keystroke {
                        key: key.into(),
                        key_char: None,
                        modifiers: Modifiers::default(),
                    },
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn snapshot(window: &gpui::WindowHandle<SelectHost>, cx: &mut TestAppContext) -> HostState {
        window
            .update(cx, |this, _, _| this.state.borrow().clone())
            .unwrap()
    }

    #[gpui::test]
    fn clicking_outside_dismisses_open_select(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(800.), px(600.)), |_, _| {
            SelectHost::view(HostState {
                is_open: true,
                ..Default::default()
            })
        });
        cx.run_until_parked();
        assert!(snapshot(&window, cx).is_open);

        // 点击触发器与面板之外的空白区域
        click(&window, cx, point(px(700.), px(500.)));

        let host = snapshot(&window, cx);
        assert!(!host.is_open, "点击外部后面板应关闭");
        assert_eq!(host.toggles, 1, "外部点击只应关闭一次，不应二次翻转");
    }

    #[gpui::test]
    fn clicking_trigger_while_open_closes_without_reopening(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(800.), px(600.)), |_, _| {
            SelectHost::view(HostState {
                is_open: true,
                ..Default::default()
            })
        });
        cx.run_until_parked();

        // 点击触发器自身（命中拦截遮罩）
        click(&window, cx, point(px(400.), px(16.)));

        let host = snapshot(&window, cx);
        assert!(!host.is_open, "打开时点击触发器应关闭面板");
        assert_eq!(host.toggles, 1, "只应关闭一次，不能冒泡到触发器二次翻转");
    }

    #[gpui::test]
    fn clicking_option_selects_and_closes(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(800.), px(600.)), |_, _| {
            SelectHost::view(HostState {
                is_open: true,
                ..Default::default()
            })
        });
        cx.run_until_parked();

        // 点击面板内第一个选项（触发器左上角 + 36px 下方、第 0 行中心）
        click(&window, cx, point(px(100.), px(54.)));

        let host = snapshot(&window, cx);
        assert_eq!(host.selects, vec![0], "点击首项应回调 on_select(0)");
        assert!(!host.is_open, "on_select 后调用方关闭面板");
        assert_eq!(host.toggles, 0, "点击选项不应冒泡为触发器 toggle");
    }

    #[gpui::test]
    fn clicking_trigger_opens_closed_select(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(800.), px(600.)), |_, _| {
            SelectHost::view(HostState::default())
        });
        cx.run_until_parked();
        assert!(!snapshot(&window, cx).is_open);

        click(&window, cx, point(px(400.), px(16.)));

        let host = snapshot(&window, cx);
        assert!(host.is_open, "关闭时点击触发器应打开面板");
        assert_eq!(host.toggles, 1);
    }

    // highlight-then-commit：方向键只移动高亮不提交，Enter 才提交高亮行并关闭。
    #[gpui::test]
    fn arrows_only_highlight_and_enter_commits(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(800.), px(600.)), |_, _| {
            SelectHost::view(HostState::default())
        });
        cx.run_until_parked();
        // 点击触发器打开并聚焦（后续键事件沿触发器派发）。
        click(&window, cx, point(px(400.), px(16.)));
        assert!(snapshot(&window, cx).is_open);

        press_key(&window, cx, "arrowdown");
        press_key(&window, cx, "arrowdown");
        let host = snapshot(&window, cx);
        assert!(host.selects.is_empty(), "方向键不应提交选择");
        assert!(host.is_open, "方向键不应关闭面板");

        press_key(&window, cx, "enter");
        let host = snapshot(&window, cx);
        assert_eq!(host.selects, vec![1], "Enter 应提交高亮行（第二项）");
        assert!(!host.is_open, "提交后调用方关闭面板");
    }

    #[gpui::test]
    fn escape_closes_without_committing(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(800.), px(600.)), |_, _| {
            SelectHost::view(HostState::default())
        });
        cx.run_until_parked();
        click(&window, cx, point(px(400.), px(16.)));
        press_key(&window, cx, "arrowdown");
        press_key(&window, cx, "escape");
        let host = snapshot(&window, cx);
        assert!(host.selects.is_empty(), "Esc 不应提交选择");
        assert!(!host.is_open, "Esc 应关闭面板");
    }
}
