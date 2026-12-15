//! 轻量右键上下文菜单：类型 + 定位 + 渲染。
//!
//! 自 `crossh-ui` 抽取的通用实现，归属组件库后由 `GitView` / `AppShell` /
//! `Terminal` 等宿主共享。`crossh-ui` 的 `Menu`/`MenuItem` 仅用于
//! macOS 菜单栏，这里按既有样式自建：全屏 scrim（点击即关闭）+ 定位菜单。
//! 菜单状态由各拥有者持有，渲染时作为根 div 的最后一个 child 挂载，保证 z 序最高。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crossh_ui::motion;
use crossh_ui::theme;
use crossh_ui_base::{PopupRequest, StepDirection, next_index, place_popup};
use gpui::{
    AnimationExt, AnyElement, Context, Div, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, ParentElement, Pixels, Point, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, size,
};

/// 菜单固定宽度；定位钳制时按此估算。
pub const CONTEXT_MENU_WIDTH: f32 = 224.0;
/// 单个菜单项高度。
const ITEM_HEIGHT: f32 = 32.0;
/// 分隔线实际行高：1px 线 + my_1 上下各 4px。
const SEPARATOR_HEIGHT: f32 = 9.0;
/// 分组标题高度。
const SECTION_HEADER_HEIGHT: f32 = 26.0;
/// 菜单与屏幕边缘的最小距离。
const MENU_PADDING: f32 = theme::SPACE_2;
/// 菜单内部上下内边距：对应渲染侧 `.p_1()`（上下各 4px）。
const MENU_INNER_PADDING: f32 = theme::SPACE_1;
/// 菜单项之间的间隙：对应渲染侧 `.gap_1()`。
const MENU_GAP: f32 = theme::SPACE_1;

/// 单个菜单项。
#[derive(Clone)]
pub struct MenuItem<A> {
    /// 稳定 id（用于 hit-test 定位）。
    pub id: String,
    /// 显示文案（已 i18n）。
    pub label: String,
    /// 右侧快捷键提示文字。
    pub shortcut_hint: Option<String>,
    pub disabled: bool,
    /// 危险操作（删除类）用红色。
    pub danger: bool,
    pub action: A,
}

/// 菜单条目：项或分隔线。
#[derive(Clone)]
pub enum MenuEntry<A> {
    /// 不可点击的视觉分组标题。
    SectionHeader(String),
    Item(MenuItem<A>),
    Separator,
}

/// 打开的上下文菜单快照。
#[derive(Clone)]
pub struct ContextMenuState<A> {
    /// 鼠标按下时的窗口坐标。
    pub position: Point<Pixels>,
    pub entries: Vec<MenuEntry<A>>,
}

/// 按条目数量估算菜单高度（定位钳制用，需与渲染侧 `.p_1()` + `.gap_1()` 对齐，
/// 否则估小会导致原点偏下、菜单底部溢出且不触发滚动）。
pub fn estimate_menu_height<A>(entries: &[MenuEntry<A>]) -> f32 {
    if entries.is_empty() {
        return MENU_INNER_PADDING * 2.0;
    }
    MENU_INNER_PADDING * 2.0
        + MENU_GAP * (entries.len() as f32 - 1.0)
        + entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(_) => ITEM_HEIGHT,
                MenuEntry::Separator => SEPARATOR_HEIGHT,
                MenuEntry::SectionHeader(_) => SECTION_HEADER_HEIGHT,
            })
            .sum::<f32>()
}

/// 把菜单位置钳制到窗口内：默认向右下展开，越界则向左上翻转。
pub fn clamp_menu_position<A>(
    position: Point<Pixels>,
    window: &Window,
    entries: &[MenuEntry<A>],
) -> Point<Pixels> {
    let viewport = window.viewport_size();
    let height = estimate_menu_height(entries)
        .min((viewport.height.as_f32() - MENU_PADDING * 2.0).max(ITEM_HEIGHT));
    place_popup(
        &PopupRequest::new(position, size(px(CONTEXT_MENU_WIDTH), px(height)), viewport)
            .with_margin(px(MENU_PADDING)),
    )
    .origin()
}

/// 可导航条目（未禁用的 Item）在 `entries` 中的下标；标题/分隔线/禁用项跳过。
fn navigable_indices<A>(entries: &[MenuEntry<A>]) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| match entry {
            MenuEntry::Item(item) if !item.disabled => Some(idx),
            _ => None,
        })
        .collect()
}

/// ↑/↓ 步进后的新高亮条目下标：复用 `next_index` 的循环语义。
fn step_highlight<A>(
    entries: &[MenuEntry<A>],
    current: Option<usize>,
    direction: StepDirection,
) -> Option<usize> {
    let navigable = navigable_indices(entries);
    let position = current.and_then(|idx| navigable.iter().position(|&i| i == idx));
    let next = next_index(navigable.len(), position, direction)?;
    navigable.get(next).copied()
}

/// 跨帧存活的菜单键盘状态（keyed state）：焦点、当前高亮、打开前的焦点与滚动句柄。
///
/// 高亮与原焦点放在 `Rc<Cell/RefCell>` 里：组件是泛型渲染函数，键事件只能经
/// `cx.listener` 回到宿主，无法（也不应）改宿主持有的菜单快照；共享格子让组件
/// 内部闭环，宿主仍只负责“开/执行/关”。
#[derive(Clone)]
struct ContextMenuKeyedState {
    focus: FocusHandle,
    highlighted: Rc<Cell<Option<usize>>>,
    previous_focus: Rc<RefCell<Option<FocusHandle>>>,
    scroll: ScrollHandle,
}

/// 关闭菜单前把焦点还回打开前的元素（高亮/执行的宿主动作随后可再夺焦，如编辑器）。
fn restore_previous_focus(
    previous: &Rc<RefCell<Option<FocusHandle>>>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    if let Some(handle) = previous.borrow_mut().take() {
        window.focus(&handle, cx);
    }
}

/// 渲染全屏 scrim：左键点击、右键按下均先关闭菜单再阻止冒泡。
fn render_context_menu_scrim<T, F>(
    on_dismiss: Rc<F>,
    previous_focus: Rc<RefCell<Option<FocusHandle>>>,
    cx: &mut Context<T>,
) -> Stateful<Div>
where
    T: 'static,
    F: Fn(&mut T, &mut Context<T>) + 'static,
{
    div()
        .id("ctx-scrim")
        .absolute()
        .left_0()
        .top_0()
        .size_full()
        .occlude()
        .on_click({
            let on_dismiss = on_dismiss.clone();
            let previous_focus = previous_focus.clone();
            cx.listener(move |this, _ev, window, cx| {
                restore_previous_focus(&previous_focus, window, cx);
                on_dismiss(this, cx);
                cx.stop_propagation();
            })
        })
        .on_mouse_down(MouseButton::Right, {
            let on_dismiss = on_dismiss.clone();
            let previous_focus = previous_focus.clone();
            cx.listener(move |this, _ev, window, cx| {
                restore_previous_focus(&previous_focus, window, cx);
                on_dismiss(this, cx);
                cx.stop_propagation();
            })
        })
}

/// 渲染不可点击的分组标题。
fn render_context_menu_section_header(label: &str) -> Div {
    div()
        .h(px(SECTION_HEADER_HEIGHT))
        .flex_shrink_0()
        .px_2()
        .flex()
        .items_center()
        .text_xs()
        .text_color(theme::faint_text())
        .child(SharedString::from(label.to_owned()))
}

/// 渲染不可交互的分隔线。
fn render_context_menu_separator() -> Div {
    div()
        .h(px(1.))
        .flex_shrink_0()
        .mx_2()
        .my_1()
        .bg(theme::border())
}

/// 渲染单个菜单项；禁用项仅降级配色，不挂 hover/点击。
fn render_context_menu_row<A, T, F>(
    item: &MenuItem<A>,
    entry_idx: usize,
    highlighted: bool,
    highlighted_cell: Rc<Cell<Option<usize>>>,
    previous_focus: Rc<RefCell<Option<FocusHandle>>>,
    on_action: Rc<F>,
    cx: &mut Context<T>,
) -> Stateful<Div>
where
    A: Clone + 'static,
    T: 'static,
    F: Fn(&mut T, A, &mut Window, &mut Context<T>) + 'static,
{
    let action = item.action.clone();
    let mut row = div()
        .id(SharedString::from(format!("ctx-item-{}", item.id)))
        .h(px(ITEM_HEIGHT))
        .flex_shrink_0()
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(theme::RADIUS_XS))
        .text_xs()
        .text_color(if item.disabled {
            theme::faint_text()
        } else if item.danger {
            theme::danger()
        } else {
            theme::text()
        });
    if item.disabled {
        row = row.cursor_default();
    } else {
        row = row
            .cursor_pointer()
            .hover(|s| s.bg(theme::hover_layer()))
            .active(|s| s.bg(theme::active_layer()))
            .when(highlighted, |s| s.bg(theme::raised()))
            // hover 与键盘高亮共用同一份状态：鼠标移到哪行，Enter 就执行哪行。
            .on_mouse_move(cx.listener({
                let highlighted_cell = highlighted_cell.clone();
                move |_this, _ev: &MouseMoveEvent, window, _cx| {
                    if highlighted_cell.get() != Some(entry_idx) {
                        highlighted_cell.set(Some(entry_idx));
                        window.refresh();
                    }
                }
            }))
            .on_click({
                let on_action = on_action.clone();
                let previous_focus = previous_focus.clone();
                cx.listener(move |this, _ev, window, cx| {
                    restore_previous_focus(&previous_focus, window, cx);
                    on_action(this, action.clone(), window, cx);
                })
            });
    }
    row = row.child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child(SharedString::from(item.label.clone())),
    );
    if let Some(hint) = &item.shortcut_hint {
        row = row.child(
            div()
                .flex_shrink_0()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(theme::RADIUS_XS))
                .border_1()
                .border_color(theme::border())
                .bg(theme::canvas())
                .text_xs()
                .text_color(theme::faint_text())
                .child(SharedString::from(hint.clone())),
        );
    }
    row
}

/// 取 keyed 键盘状态并做开菜单的收尾：高亮校验回落首项、滚入视口、聚焦菜单。
/// keyed 状态跨多次开菜单存活，旧下标若不再可导航则回落首项；聚焦前记下
/// 原焦点，关闭时由 restore_previous_focus 还原。
fn context_menu_keyed<A, T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    entries: &[MenuEntry<A>],
) -> (ContextMenuKeyedState, Option<usize>) {
    let keyed = window
        .use_keyed_state("ctx-menu-state", cx, |_, cx| ContextMenuKeyedState {
            focus: cx.focus_handle(),
            highlighted: Rc::new(Cell::new(None)),
            previous_focus: Rc::new(RefCell::new(None)),
            scroll: ScrollHandle::new(),
        })
        .read(cx)
        .clone();
    let navigable = navigable_indices(entries);
    let highlighted = keyed
        .highlighted
        .get()
        .filter(|idx| navigable.contains(idx))
        .or_else(|| navigable.first().copied());
    keyed.highlighted.set(highlighted);
    if let Some(idx) = highlighted {
        keyed.scroll.scroll_to_item(idx);
    }
    if !keyed.focus.is_focused(window) {
        if let Some(prev) = window.focused(cx)
            && prev != keyed.focus
        {
            *keyed.previous_focus.borrow_mut() = Some(prev);
        }
        window.focus(&keyed.focus.clone(), cx);
    }
    (keyed, highlighted)
}

/// 菜单键处理：全部按键只在本层消化——↑/↓/Tab 移高亮，Enter 执行高亮项，
/// Esc 关闭，其余键截断不冒泡（不让字符漏进背后的终端/编辑器）。
fn context_menu_key_handler<A, T, FAction, FDismiss>(
    entries: Vec<MenuEntry<A>>,
    highlighted_cell: Rc<Cell<Option<usize>>>,
    previous_focus: Rc<RefCell<Option<FocusHandle>>>,
    focus: FocusHandle,
    on_action: Rc<FAction>,
    on_dismiss: Rc<FDismiss>,
) -> impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static
where
    A: Clone + 'static,
    T: 'static,
    FAction: Fn(&mut T, A, &mut Window, &mut Context<T>) + 'static,
    FDismiss: Fn(&mut T, &mut Context<T>) + 'static,
{
    move |this, ev: &KeyDownEvent, window, cx| {
        let key = ev.keystroke.key.as_str();
        let direction = match key {
            "arrowdown" | "down" => Some(StepDirection::Next),
            "arrowup" | "up" => Some(StepDirection::Prev),
            "tab" => Some(if ev.keystroke.modifiers.shift {
                StepDirection::Prev
            } else {
                StepDirection::Next
            }),
            _ => None,
        };
        if let Some(direction) = direction {
            highlighted_cell.set(step_highlight(&entries, highlighted_cell.get(), direction));
            if key == "tab" {
                window.focus(&focus, cx);
            }
            window.refresh();
        } else if key == "escape" {
            restore_previous_focus(&previous_focus, window, cx);
            on_dismiss(this, cx);
        } else if key == "enter" || key == "return" {
            let action = highlighted_cell
                .get()
                .and_then(|idx| match entries.get(idx) {
                    Some(MenuEntry::Item(item)) if !item.disabled => Some(item.action.clone()),
                    _ => None,
                });
            if let Some(action) = action {
                restore_previous_focus(&previous_focus, window, cx);
                on_action(this, action, window, cx);
            }
        }
        cx.stop_propagation();
    }
}

/// 渲染 scrim + 菜单。scrim 覆盖拥有者根 div，点击任意处（左/右键）关闭。
///
/// `position` 为窗口坐标（即 `MouseDownEvent.position`）；`anchor` 是拥有者
/// 根 div 在窗口坐标系中的原点（AppShell 传 (0,0)），用于换算菜单的相对定位。
pub fn render_context_menu<A: Clone + 'static, T: 'static>(
    state: &ContextMenuState<A>,
    anchor: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, A, &mut Window, &mut Context<T>) + 'static,
    on_dismiss: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> AnyElement {
    let position = clamp_menu_position(state.position, window, &state.entries);
    let relative = Point::new(position.x - anchor.x, position.y - anchor.y);
    // 最大高度取“整屏留边”与“原点到视口底边留边”的较小值：估算再准也有像素级
    // 误差，只用整屏高度会导致菜单底部溢出且高度未达上限、不触发滚动。
    let viewport_height = window.viewport_size().height.as_f32();
    let full_max = (viewport_height - MENU_PADDING * 2.0).max(ITEM_HEIGHT);
    let below_space = (viewport_height - position.y.as_f32() - MENU_PADDING).max(ITEM_HEIGHT);
    let max_height = full_max.min(below_space);
    let on_action = Rc::new(on_action);
    let on_dismiss = Rc::new(on_dismiss);

    let (keyed, highlighted) = context_menu_keyed(window, cx, &state.entries);
    let focus = keyed.focus.clone();
    let highlighted_cell = keyed.highlighted.clone();
    let previous_focus = keyed.previous_focus.clone();

    let scrim = render_context_menu_scrim(on_dismiss.clone(), previous_focus.clone(), cx);

    let entries_for_key = state.entries.clone();
    let mut menu = div()
        .id("ctx-menu")
        .absolute()
        .left(px(relative.x.as_f32().round()))
        .top(px(relative.y.as_f32().round()))
        .w(px(CONTEXT_MENU_WIDTH))
        .max_h(px(max_height))
        .p_1()
        .flex()
        .flex_col()
        .gap_1()
        .overflow_y_scroll()
        .track_scroll(&keyed.scroll)
        .track_focus(&focus.clone().tab_stop(true).tab_index(0))
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border_strong())
        .rounded(px(theme::RADIUS_MD))
        .shadow(theme::elevation_mid())
        .on_key_down(cx.listener(context_menu_key_handler(
            entries_for_key,
            highlighted_cell.clone(),
            previous_focus.clone(),
            focus.clone(),
            on_action.clone(),
            on_dismiss.clone(),
        )));

    for (entry_idx, entry) in state.entries.iter().enumerate() {
        match entry {
            MenuEntry::SectionHeader(label) => {
                menu = menu.child(render_context_menu_section_header(label));
            }
            MenuEntry::Separator => {
                menu = menu.child(render_context_menu_separator());
            }
            MenuEntry::Item(item) => {
                menu = menu.child(render_context_menu_row(
                    item,
                    entry_idx,
                    highlighted == Some(entry_idx),
                    highlighted_cell.clone(),
                    previous_focus.clone(),
                    on_action.clone(),
                    cx,
                ));
            }
        }
    }

    let menu = menu.with_animation("ctx-menu-enter", motion::enter_popover(), |el, t| {
        el.opacity(t).mt(px((1.0 - t) * 4.0))
    });

    div()
        .absolute()
        .left_0()
        .top_0()
        .size_full()
        .child(scrim)
        .child(menu)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{MenuEntry, MenuItem, step_highlight};
    use crossh_ui_base::StepDirection;

    fn item(id: &str, disabled: bool) -> MenuEntry<usize> {
        MenuEntry::Item(MenuItem {
            id: id.to_string(),
            label: id.to_string(),
            shortcut_hint: None,
            disabled,
            danger: false,
            action: 0,
        })
    }

    #[test]
    fn step_skips_headers_separators_and_disabled_and_wraps() {
        let entries = vec![
            MenuEntry::SectionHeader("head".into()),
            item("a", false),
            MenuEntry::Separator,
            item("b", true),
            item("c", false),
        ];
        assert_eq!(navigable_first(&entries), Some(1));
        assert_eq!(
            step_highlight(&entries, Some(1), StepDirection::Next),
            Some(4)
        );
        assert_eq!(
            step_highlight(&entries, Some(4), StepDirection::Next),
            Some(1)
        );
        assert_eq!(
            step_highlight(&entries, Some(1), StepDirection::Prev),
            Some(4)
        );
        // 无当前高亮时 Next 取首项、Prev 取末项（next_index 语义）。
        assert_eq!(step_highlight(&entries, None, StepDirection::Next), Some(1));
        assert_eq!(step_highlight(&entries, None, StepDirection::Prev), Some(4));
    }

    #[test]
    fn step_with_no_navigable_entries_is_none() {
        let entries = vec![MenuEntry::Separator, item("a", true)];
        assert_eq!(step_highlight(&entries, None, StepDirection::Next), None);
        assert_eq!(step_highlight(&entries, Some(0), StepDirection::Prev), None);
    }

    fn navigable_first<A>(entries: &[MenuEntry<A>]) -> Option<usize> {
        step_highlight(entries, None, StepDirection::Next)
    }
}
