//! 工作区渲染：标签条 + 递归分屏树、状态栏与输入弹窗。
//!
//! 布局来自 daemon 快照；渲染层按 `PaneNodeSnapshot` 递归生成 flex 行/列，
//! 终端视图按 `PaneId` 从 `WorkspaceState` 取出。

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext, Context, DispatchPhase, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px, transparent_black,
};

use crate::features::settings::is_settings_window_open;
use crate::features::updates::UpdateStatus;
use crate::features::workspace::empty_state;
use crate::features::workspace::projection;
use crate::features::workspace::registry::SplitDrag;
use crate::features::workspace::shell::{AppShell, GitSyncOperation, GitSyncState};
use crate::features::workspace::split_model;
use crate::features::workspace::tab_strip;
use crate::features::workspace::toaster::{ToastNotice, ToastTone};
use crossh_core::editor_launcher;
use crossh_core::git_status::GitStatus;
use crossh_core::i18n;
use crossh_session::handshake::capabilities;
use crossh_session::workspace::layout::{Rect, clamp_split_ratio, split_child_rects};
use crossh_session::workspace::{
    Axis, PaneId, PaneNodeSnapshot, PaneSnapshot, PaneStatus, SplitId, TabSnapshot,
};
use crossh_shortcuts::global as shortcuts;
use crossh_terminal::ConnectionState;
use crossh_ui::{icons, theme};
use crossh_ui_component::{
    Button, ButtonSize, ButtonVariant, ModalDialog, ModalField, SharedTextState, StatusBar,
    Tooltip, git_line_metric, git_status_metrics, status_divider,
};

/// 状态栏紧凑断点（按主区可用宽）：右簇不可缩（5×24+连接位）+ 左侧开关簇与
/// path/git 最小需求约 720px；低于此隐藏次级项（commit/行摘要），保分支与同步。
const STATUS_BAR_COMPACT_WIDTH: f32 = 720.;

fn uses_compact_status_bar(available_width: Pixels) -> bool {
    available_width.as_f32() < STATUS_BAR_COMPACT_WIDTH
}

/// 焦点跟随鼠标的纯判定：仅当开关开启、当前是纯悬停、且悬停格尚非聚焦侧时才切焦点。
fn hover_should_switch_focus(enabled: bool, already_focused: bool, is_plain_hover: bool) -> bool {
    enabled && is_plain_hover && !already_focused
}

/// 主区：标签条 + 内容区。
pub fn render_main(
    shell: &mut AppShell,
    available_width: Pixels,
    available_height: Pixels,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let mut pane = div()
        .flex_1()
        .min_h_0()
        .h_full()
        .bg(theme::canvas())
        .flex()
        .flex_col();

    let has_tabs = shell
        .workspace
        .active_project()
        .is_some_and(|project| !project.tabs.is_empty());
    if has_tabs {
        pane = pane.child(tab_strip::render_tab_strip(shell, cx));
    }

    let body = match shell.workspace.active_tab() {
        Some(tab) => render_pane_node(
            shell,
            tab,
            &tab.layout,
            available_width,
            available_height,
            false,
            cx,
        ),
        None => empty_state::render(shell, available_width, cx),
    };

    let mut terminal_area = div().flex_1().min_w_0().min_h_0().relative().child(body);
    // 连接反馈收敛：Connecting/Connected 只进状态栏指示器，浮层 pill 只留错误态并带立即重试。
    if matches!(shell.workspace.connection, ConnectionState::Error(_))
        && let Some(status) = &shell.status
    {
        terminal_area = terminal_area.child(
            div()
                .absolute()
                .bottom_2()
                .left_2()
                .px_3()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(theme::RADIUS_SM))
                .border_1()
                .border_color(theme::border_strong())
                .bg(theme::surface())
                .text_sm()
                .shadow(theme::elevation_mid())
                .text_color(theme::text())
                .child(SharedString::from(status.clone()))
                .child(
                    Button::new("workspace-retry-connection")
                        .size(ButtonSize::Small)
                        .variant(ButtonVariant::Secondary)
                        .icon(icons::icon(icons::IconName::RefreshCw, 12.))
                        .label(i18n::text("workspace.retry_now"))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.retry_workspace_connection_now(cx);
                        })),
                ),
        );
    }

    let content = div()
        .flex_1()
        .min_h_0()
        .flex()
        .relative()
        .child(render_split_drag_overlay(shell, cx))
        .child(terminal_area);
    pane.child(content).into_any_element()
}

/// 全局分屏拖拽监听：手柄按下时写入 `SplitDrag`，这里统一换算比例并在松手时提交。
fn render_split_drag_overlay(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let drag_cell = shell.workspace.split_drag_cell.clone();
    let weak = cx.weak_entity();
    canvas(|_, _, _| {}, {
        let drag_cell = drag_cell.clone();
        move |_, _, window: &mut Window, _| {
            window.on_mouse_event({
                let drag_cell = drag_cell.clone();
                move |event: &MouseMoveEvent, phase, window, _cx| {
                    if !matches!(phase, DispatchPhase::Bubble) {
                        return;
                    }
                    let Some(mut drag) = drag_cell.get() else {
                        return;
                    };
                    let position = match drag.axis {
                        Axis::Row => event.position.x.as_f32(),
                        Axis::Column => event.position.y.as_f32(),
                    };
                    let total = drag.total_px.max(1.);
                    drag.ratio = clamp_split_ratio(
                        drag.start_ratio + (position - drag.start_position) / total,
                    );
                    drag_cell.set(Some(drag));
                    window.refresh();
                }
            });
            window.on_mouse_event({
                let drag_cell = drag_cell.clone();
                let weak = weak.clone();
                move |_event: &MouseUpEvent, phase, window, cx: &mut App| {
                    if !matches!(phase, DispatchPhase::Bubble) {
                        return;
                    }
                    let Some(drag) = drag_cell.take() else {
                        return;
                    };
                    window.refresh();
                    let _ = weak.update(cx, |this, cx| {
                        this.commit_split_ratio(drag.split_id, drag.ratio, cx);
                    });
                }
            });
        }
    })
    .absolute()
    .size_full()
    .into_any_element()
}

fn render_pane_node(
    shell: &AppShell,
    tab: &TabSnapshot,
    node: &PaneNodeSnapshot,
    width: Pixels,
    height: Pixels,
    // 紧贴上下分栏线下方的窗格不再画顶边框，分栏线本身就是那条线。
    hide_top_border: bool,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    match node {
        PaneNodeSnapshot::Leaf(pane) => render_pane_leaf(
            shell,
            pane,
            tab.active_pane == Some(pane.id),
            hide_top_border,
            cx,
        ),
        PaneNodeSnapshot::Split {
            id,
            axis,
            ratio,
            first,
            second,
        } => {
            let preview = shell
                .workspace
                .split_drag_cell
                .get()
                .filter(|drag| drag.split_id == *id)
                .map(|drag| drag.ratio);
            let ratio = preview.unwrap_or_else(|| clamp_split_ratio(*ratio));
            let is_row = *axis == Axis::Row;
            let container = if is_row {
                div().size_full().flex().flex_row()
            } else {
                div().size_full().flex().flex_col()
            };
            let (first_rect, second_rect) = split_child_rects(
                Rect::new(0., 0., width.as_f32(), height.as_f32()),
                *axis,
                ratio,
                split_model::SPLIT_HANDLE_WIDTH,
            );
            let first_wrapper = if is_row {
                div()
                    .w(px(first_rect.w.max(0.)))
                    .h_full()
                    .flex_none()
                    .min_w_0()
                    .min_h_0()
            } else {
                div()
                    .h(px(first_rect.h.max(0.)))
                    .w_full()
                    .flex_none()
                    .min_w_0()
                    .min_h_0()
            };
            let second_wrapper = if is_row {
                div().flex_1().h_full().min_w_0().min_h_0()
            } else {
                div().flex_1().w_full().min_w_0().min_h_0()
            };
            let (first_width, first_height) = (px(first_rect.w.max(0.)), px(first_rect.h.max(0.)));
            let (second_width, second_height) =
                (px(second_rect.w.max(0.)), px(second_rect.h.max(0.)));
            // 上下分栏：下半窗格的顶边框会和分栏线叠成双线，隐藏它，分栏线即分隔线；
            // 任一侧子树含焦点窗格时分栏线用 accent，保证焦点信号不丢。
            let second_hide_top_border = if is_row { hide_top_border } else { true };
            let divider_highlight = tab
                .active_pane
                .is_some_and(|id| subtree_contains(first, id) || subtree_contains(second, id));
            container
                .child(first_wrapper.child(render_pane_node(
                    shell,
                    tab,
                    first,
                    first_width,
                    first_height,
                    hide_top_border,
                    cx,
                )))
                .child(render_split_divider(
                    shell,
                    *id,
                    *axis,
                    width,
                    height,
                    ratio,
                    divider_highlight,
                ))
                .child(second_wrapper.child(render_pane_node(
                    shell,
                    tab,
                    second,
                    second_width,
                    second_height,
                    second_hide_top_border,
                    cx,
                )))
                .into_any_element()
        }
    }
}

/// 子树是否包含指定窗格；分栏线任一侧含焦点时用 accent 高亮。
fn subtree_contains(node: &PaneNodeSnapshot, pane: PaneId) -> bool {
    match node {
        PaneNodeSnapshot::Leaf(p) => p.id == pane,
        PaneNodeSnapshot::Split { first, second, .. } => {
            subtree_contains(first, pane) || subtree_contains(second, pane)
        }
    }
}

/// 分隔线轨道：两条 1px 线夹居中 grip；横向分屏（`is_row`）沿纵轴排布，纵向反之。
fn divider_track(is_row: bool, hot: bool) -> AnyElement {
    let line_color = if hot {
        theme::accent()
    } else {
        theme::border()
    };
    let grip_color = if hot {
        theme::accent()
    } else {
        theme::border_strong()
    };
    if is_row {
        div().h_full().flex().flex_col().items_center().children([
            div().w(px(1.)).flex_1().bg(line_color).into_any_element(),
            div()
                .w(px(3.))
                .h(px(28.))
                .flex_none()
                .rounded_full()
                .bg(grip_color)
                .hover(|style| style.bg(theme::accent()))
                .into_any_element(),
            div().w(px(1.)).flex_1().bg(line_color).into_any_element(),
        ])
    } else {
        div().w_full().flex().flex_row().items_center().children([
            div().h(px(1.)).flex_1().bg(line_color).into_any_element(),
            div()
                .w(px(28.))
                .h(px(3.))
                .flex_none()
                .rounded_full()
                .bg(grip_color)
                .hover(|style| style.bg(theme::accent()))
                .into_any_element(),
            div().h(px(1.)).flex_1().bg(line_color).into_any_element(),
        ])
    }
    .into_any_element()
}

/// 分屏手柄：12px 命中区内的 1px 分隔线 + 居中 grip，按下时写入 `SplitDrag` 供全局监听换算比例。
fn render_split_divider(
    shell: &AppShell,
    split_id: SplitId,
    axis: Axis,
    width: Pixels,
    height: Pixels,
    ratio: f32,
    highlight: bool,
) -> impl IntoElement {
    let drag_cell = shell.workspace.split_drag_cell.clone();
    // 拖拽中强制高亮：命中区内的线变 accent + 加粗，松手（drag 清除）即恢复。
    let dragging = drag_cell
        .get()
        .is_some_and(|drag| drag.split_id == split_id);
    if axis == Axis::Row {
        let total_px = (width.as_f32() - split_model::SPLIT_HANDLE_WIDTH).max(1.);
        div()
            .id(("split-divider", split_id.0))
            .w(px(split_model::SPLIT_HANDLE_WIDTH))
            .h_full()
            .flex_none()
            .cursor_col_resize()
            .flex()
            .items_center()
            .justify_center()
            .child(divider_track(true, dragging || highlight))
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, _| {
                    drag_cell.set(Some(SplitDrag {
                        split_id,
                        axis: Axis::Row,
                        total_px,
                        start_ratio: ratio,
                        start_position: event.position.x.as_f32(),
                        ratio,
                    }));
                    window.refresh();
                },
            )
    } else {
        let total_px = (height.as_f32() - split_model::SPLIT_HANDLE_WIDTH).max(1.);
        div()
            .id(("split-divider", split_id.0))
            .w_full()
            .h(px(split_model::SPLIT_HANDLE_WIDTH))
            .flex_none()
            .cursor_row_resize()
            .flex()
            .items_center()
            .justify_center()
            .child(divider_track(false, dragging || highlight))
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, _| {
                    drag_cell.set(Some(SplitDrag {
                        split_id,
                        axis: Axis::Column,
                        total_px,
                        start_ratio: ratio,
                        start_position: event.position.y.as_f32(),
                        ratio,
                    }));
                    window.refresh();
                },
            )
    }
}

fn render_pane_leaf(
    shell: &AppShell,
    pane: &PaneSnapshot,
    active: bool,
    hide_top_border: bool,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let content = match shell.workspace.pane_view(pane.id) {
        Some(view) => view.clone().into_any_element(),
        None => render_pane_placeholder(shell, pane, cx),
    };
    let pane_id = pane.id;
    let mut leaf = div()
        .id(("pane-leaf", pane.id.0))
        .relative()
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden();
    // 顶边框同时是焦点指示（active 用 accent）。紧贴上下分栏线时隐藏，
    // 那条线由分栏线绘制（含焦点高亮），避免双横线。
    if !hide_top_border {
        leaf = leaf.border_t_1().border_color(if active {
            theme::accent()
        } else {
            theme::border()
        });
    }
    // 焦点内圈：左右下三边由内容 wrapper 补 1px 极淡 accent 光晕，顶边留空交还
    // leaf 顶边框/分栏线，避免叠成双线；inactive 用透明占位，切换焦点不抖动。
    let content = div()
        .size_full()
        .border_l_1()
        .border_r_1()
        .border_b_1()
        .border_color(if active {
            Hsla::from(theme::accent()).opacity(0.55)
        } else {
            transparent_black()
        })
        .child(content);
    leaf.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, _event, _window, cx| {
            this.focus_pane(pane_id, cx);
        }),
    )
    .on_mouse_move(
        cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
            let already_focused = this.workspace.focused_pane() == Some(pane_id);
            let is_plain_hover = event.pressed_button.is_none() && !cx.has_active_drag();
            if hover_should_switch_focus(
                this.workspace_settings.focus_follows_mouse,
                already_focused,
                is_plain_hover,
            ) {
                this.focus_pane(pane_id, cx);
            }
        }),
    )
    .child(content)
    .into_any_element()
}

fn render_pane_placeholder(
    shell: &AppShell,
    pane: &PaneSnapshot,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let reason = i18n::text(projection::pane_status_reason_key(&pane.status));
    let can_retry = !matches!(pane.status, PaneStatus::Starting)
        && pane.cwd_available
        && shell.workspace.is_connected();
    let pane_id = pane.id;
    let mut card = div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .px_4()
        .text_center()
        .child(
            div()
                .text_sm()
                .text_color(theme::muted_text())
                .child(SharedString::from(reason)),
        )
        .child(
            div()
                .max_w(px(520.))
                .truncate()
                .text_xs()
                .text_color(theme::faint_text())
                .child(SharedString::from(pane.cwd.to_string_lossy().into_owned())),
        );
    if can_retry {
        card = card.child(
            Button::new(("pane-retry", pane.id.0))
                .size(ButtonSize::Small)
                .variant(ButtonVariant::Secondary)
                .icon(icons::icon(icons::IconName::RefreshCw, 12.))
                .label(i18n::text("workspace.retry_pane"))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.ensure_pane_session(pane_id, cx);
                })),
        );
    }
    card.into_any_element()
}

fn copy_status_path_to_clipboard(path: &Path, cx: &App) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        path.to_string_lossy().into_owned(),
    ));
}

/// 「在外部编辑器中打开」状态栏按钮；目标为聚焦 pane 的 cwd。
fn render_open_in_editor_button(
    cwd: PathBuf,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    if shell.remote_mode {
        return div().into_any_element();
    }
    let directory = cwd;
    let tooltip = match tooltip_editor_name(shell) {
        Some(name) => {
            rust_i18n::t!("tooltip.open_in_editor_with", editor = name.as_str()).to_string()
        }
        None => i18n::text("tooltip.open_in_editor"),
    };
    Button::new("status-open-in-editor")
        .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
        .variant(ButtonVariant::Ghost)
        .icon(icons::icon(icons::IconName::SquarePen, 14.).text_color(theme::muted_text()))
        .tooltip(tooltip)
        .on_click(cx.listener(move |this, _event, _window, cx| {
            this.open_project_in_editor(&directory, cx);
        }))
        .into_any_element()
}

/// 当前解析出的编辑器显示名：配置值原样，检测结果取 basename，供 tooltip 展示。
fn tooltip_editor_name(shell: &AppShell) -> Option<String> {
    let path_env = editor_launcher::effective_path();
    let editor = editor_launcher::resolve_editor(
        shell.workspace_settings.editor_command.as_deref(),
        &path_env,
        editor_launcher::executable_exists,
    );
    editor.map(|binary| editor_launcher::command_display_name(&binary))
}

fn render_status_path(cwd: PathBuf, cx: &mut Context<AppShell>) -> AnyElement {
    let path_text = cwd.to_string_lossy().into_owned();

    div()
        .id("status-path")
        .ml_2()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .text_color(theme::muted_text())
        .hover(|style| style.bg(theme::raised()).text_color(theme::text()))
        .on_click(cx.listener(move |this, _event, _window, cx| {
            copy_status_path_to_clipboard(&cwd, cx);
            this.show_toast(
                ToastNotice::new(i18n::text("toast.path_copied"), ToastTone::Success),
                cx,
            );
            cx.stop_propagation();
        }))
        .child(
            icons::icon(icons::IconName::FolderOpen, 12.)
                .flex_shrink_0()
                .text_color(theme::faint_text()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(SharedString::from(path_text)),
        )
        .into_any_element()
}

pub(crate) fn render_workspace_status_bar(
    shell: &AppShell,
    available_width: Pixels,
    available_height: Pixels,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let pane = shell.workspace.active_pane();
    let compact = uses_compact_status_bar(available_width);
    let left = render_status_left_pane(
        render_status_left_basic(shell, cx),
        shell,
        available_width,
        available_height,
        pane,
        compact,
        cx,
    );
    let right = render_status_right(shell, cx);

    StatusBar::new("workspace-status-bar")
        .child(left)
        .child(right)
        .into_any_element()
}

/// 左侧基础开关：设置与 host 侧边栏。
fn render_status_left_basic(shell: &AppShell, cx: &mut Context<AppShell>) -> gpui::Div {
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .child(render_status_bar_toggle(
            "status-settings",
            icons::IconName::Settings,
            "tooltip.settings",
            is_settings_window_open(cx),
            AppShell::toggle_settings,
            cx,
        ))
        .child(render_status_bar_toggle(
            "status-host-sidebar",
            icons::IconName::PanelLeft,
            "tooltip.host_sidebar",
            shell.workspace_settings.show_host_sidebar,
            AppShell::toggle_host_sidebar,
            cx,
        ))
}

/// 在左侧容器上追加 pane 区：分屏/焦点开关、compose 按钮与编辑器/path/git 状态。
fn render_status_left_pane(
    mut left: gpui::Div,
    shell: &AppShell,
    available_width: Pixels,
    available_height: Pixels,
    pane: Option<&PaneSnapshot>,
    compact: bool,
    cx: &mut Context<AppShell>,
) -> gpui::Div {
    // 分组：开关类控件 | 当前目录与 Git 状态；竖线让底部信息有层次而不是一串等权图标。
    left = left.child(status_divider());
    let mut pane_group = div().flex().items_center().gap_1();
    if pane.is_some() {
        pane_group = pane_group
            .child(render_workspace_split_actions(
                shell,
                available_width,
                available_height,
                cx,
            ))
            .child(render_status_bar_toggle(
                "status-focus-follows-mouse",
                icons::IconName::Crosshair,
                "tooltip.focus_follows_mouse",
                shell.workspace_settings.focus_follows_mouse,
                AppShell::toggle_focus_follows_mouse,
                cx,
            ));
    }

    let compose_active = shell.workspace.compose_visible_for_focused();
    pane_group = pane_group.child(
        Button::new("status-compose")
            .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
            .variant(ButtonVariant::Ghost)
            .selected(compose_active)
            .disabled(pane.is_none())
            .icon(
                icons::icon(icons::IconName::Keyboard, 14.).text_color(if compose_active {
                    theme::accent()
                } else {
                    theme::muted_text()
                }),
            )
            .tooltip(i18n::text("tooltip.compose_bar"))
            .on_click(cx.listener(|this, _ev, window, cx| {
                this.toggle_compose_bar(window, cx);
            }))
            .into_any_element(),
    );
    left = left.child(pane_group);

    if let Some(pane) = pane {
        let mut target_group = div().min_w_0().flex().items_center().gap_1();
        target_group = target_group
            .child(render_open_in_editor_button(pane.cwd.clone(), shell, cx))
            .child(render_status_path(pane.cwd.clone(), cx));
        if shell.active_slot_supports_git() {
            let binding = shell.active_slot_binding_name().map(str::to_string);
            let git_error = shell.workspace.git_status_error.get(&pane.id).cloned();
            if let Some(status) = shell.workspace.git_status.get(&pane.id) {
                let sync = shell.git_sync.get(&pane.id);
                target_group = target_group.child(render_git_status(
                    status,
                    pane.id,
                    pane.cwd.clone(),
                    GitStatusDecoration {
                        binding,
                        error: git_error,
                    },
                    sync,
                    compact,
                    cx,
                ));
            } else if let Some(error) = git_error {
                target_group = target_group.child(render_git_error_button(
                    pane.cwd.clone(),
                    binding,
                    error,
                    cx,
                ));
            }
        }
        left = left.child(status_divider()).child(target_group);
    }
    left
}

/// daemon 连接指示器：图标色随连接状态，错误时点击立即重试（完整错误在 tooltip）。
fn render_connection_indicator(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let state = &shell.workspace.connection;
    let color = crate::features::workspace::status::conn_state_dot_color(&Some(state.clone()));
    let is_error = matches!(state, ConnectionState::Error(_));
    let tooltip = match state {
        ConnectionState::Connecting => i18n::text("workspace.connecting"),
        ConnectionState::Connected => {
            let base = if shell.remote_mode {
                i18n::text("workspace.remote_connected")
            } else {
                i18n::text("workspace.connection_connected")
            };
            let clients = shell.workspace.snapshot.attached_clients;
            format!(
                "{base} · {}",
                rust_i18n::t!("workspace.clients", count = clients)
            )
        }
        ConnectionState::Error(error) => {
            rust_i18n::t!("workspace.connection_failed", error = error.as_str()).to_string()
        }
        ConnectionState::Closed => i18n::text("workspace.connection_closed"),
    };
    Button::new("status-connection")
        .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
        .variant(ButtonVariant::Ghost)
        .icon(icons::icon(icons::IconName::Server, 14.).text_color(color))
        .tooltip(tooltip)
        .on_click(cx.listener(move |this, _ev, _window, cx| {
            if is_error {
                this.retry_workspace_connection_now(cx);
            }
        }))
        .into_any_element()
}

/// 右侧开关：连接、scratch、链接预览、系统监控、笔记与更新指示器。
fn render_status_right(shell: &AppShell, cx: &mut Context<AppShell>) -> gpui::Div {
    let mut right = div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .child(render_connection_indicator(shell, cx));
    if shell.active_slot_supports(capabilities::REMOTE_SCRATCH_V1) {
        right = right.child(
            Button::new("status-scratch")
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .selected(shell.scratch_visible)
                .icon(icons::icon(icons::IconName::Terminal, 14.).text_color(
                    if shell.scratch_visible {
                        theme::accent()
                    } else {
                        theme::muted_text()
                    },
                ))
                .tooltip(i18n::text("tooltip.scratch_terminal"))
                .on_click(cx.listener(|this, _ev, window, cx| {
                    this.toggle_scratch_terminal(window, cx);
                })),
        );
    }
    if !shell.remote_mode
        && let Some(toggle) =
            crate::features::workspace::shell::link_preview::render_status_toggle(shell, cx)
    {
        right = right.child(toggle);
    }
    right = right.child(status_divider());
    if !shell.remote_mode {
        right = right.child(
            Button::new("status-system-monitor")
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .selected(shell.system_monitor.visible)
                .icon(icons::icon(icons::IconName::Activity, 14.).text_color(
                    if shell.system_monitor.visible {
                        theme::accent()
                    } else {
                        theme::muted_text()
                    },
                ))
                .tooltip(i18n::text("tooltip.system_monitor"))
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.toggle_system_monitor(cx);
                })),
        );
    }
    if shell.active_slot_supports_note() {
        let note_binding = shell.active_slot_binding_name().map(str::to_string);
        right = right.child(
            Button::new("status-note")
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .icon(icons::icon(icons::IconName::FileText, 14.).text_color(theme::muted_text()))
                .tooltip(i18n::text("tooltip.note"))
                .on_click(cx.listener(move |this, _ev, _window, _cx| {
                    if !this.active_slot_supports_note()
                        || this.active_slot_binding_name() != note_binding.as_deref()
                    {
                        return;
                    }
                    let result = match &note_binding {
                        Some(binding) => {
                            crossh_core::note_launcher::spawn_note_process_remote(binding)
                        }
                        None => crossh_core::note_launcher::spawn_note_process(),
                    };
                    if let Err(error) = result {
                        log::warn!("spawn note failed: {error}");
                    }
                })),
        );
    }
    right.child(render_update_indicator(shell, cx))
}

fn render_workspace_split_actions(
    shell: &AppShell,
    available_width: Pixels,
    available_height: Pixels,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let Some(tab) = shell.workspace.active_tab() else {
        return div().h(px(0.)).flex_none().into_any_element();
    };
    let width = available_width.as_f32();
    let height = available_height.as_f32();
    let horizontal = split_model::split_capability(
        &tab.layout,
        tab.active_pane,
        Axis::Row,
        width,
        height,
        shell.scratch_visible,
    );
    let vertical = split_model::split_capability(
        &tab.layout,
        tab.active_pane,
        Axis::Column,
        width,
        height,
        shell.scratch_visible,
    );
    let horizontal_tooltip = action_tooltip(
        split_model::split_tooltip_key(Axis::Row, horizontal),
        (horizontal == split_model::SplitCapability::Ready)
            .then(|| shortcuts::SPLIT_HORIZONTAL.label()),
    );
    let vertical_tooltip = action_tooltip(
        split_model::split_tooltip_key(Axis::Column, vertical),
        (vertical == split_model::SplitCapability::Ready)
            .then(|| shortcuts::SPLIT_VERTICAL.label()),
    );
    let mut controls = div()
        .flex()
        .flex_row()
        .gap_1()
        .child(
            Button::new("terminal-split-right")
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .disabled(horizontal != split_model::SplitCapability::Ready)
                .icon(icons::icon(icons::IconName::Columns2, 14.).text_color(theme::muted_text()))
                .tooltip(horizontal_tooltip)
                .on_click(cx.listener(|this, _event, window, cx| {
                    this.split_terminal_horizontal(window, cx);
                })),
        )
        .child(
            Button::new("terminal-split-down")
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .disabled(vertical != split_model::SplitCapability::Ready)
                .icon(icons::icon(icons::IconName::Rows2, 14.).text_color(theme::muted_text()))
                .tooltip(vertical_tooltip)
                .on_click(cx.listener(|this, _event, window, cx| {
                    this.split_terminal_vertical(window, cx);
                })),
        );
    if split_model::show_close_pane_button(&tab.layout) {
        let close_disabled = split_model::close_pane_disabled(shell.scratch_visible);
        let close_tooltip = action_tooltip(
            if close_disabled {
                "tooltip.split_blocked_by_scratch"
            } else {
                "tooltip.close_pane"
            },
            (!close_disabled).then(|| shortcuts::CLOSE_PANE.label()),
        );
        controls = controls.child(
            Button::new("terminal-close-pane")
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .disabled(close_disabled)
                .icon(icons::icon(icons::IconName::X, 14.).text_color(theme::muted_text()))
                .tooltip(close_tooltip)
                .on_click(cx.listener(|this, _event, window, cx| {
                    this.close_focused_pane(window, cx);
                })),
        );
    }
    controls.into_any_element()
}

/// tooltip 文案 + 可选快捷键后缀。
fn action_tooltip(base_key: &str, hint: Option<&str>) -> String {
    match hint {
        Some(hint) => format!("{}（{}）", i18n::text(base_key), hint),
        None => i18n::text(base_key),
    }
}

/// 状态栏更新指示器：检查 → 下载 → 重启，随更新状态切换图标与点击动作。
fn render_update_indicator(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let status = shell
        .updates
        .read_with(cx, |updates, _app| updates.status().clone());
    let indicator = update_indicator(&status);
    let mut row = div().flex().items_center().gap_1().child(
        Button::new("status-update")
            .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
            .variant(ButtonVariant::Ghost)
            .disabled(indicator.disabled)
            .icon(icons::icon(indicator.icon, 14.).text_color(indicator.color))
            .tooltip(indicator.tooltip)
            .on_click(cx.listener(|this, _ev, window, cx| {
                this.activate_update_indicator(window, cx);
            })),
    );
    if let Some(progress) = indicator.progress {
        row = row.child(
            div()
                .text_color(theme::muted_text())
                .child(SharedString::from(progress)),
        );
    }
    row.into_any_element()
}

/// 更新状态在状态栏上的呈现：图标、颜色、提示、可点击性与下载进度文本。
struct UpdateIndicator {
    icon: icons::IconName,
    color: gpui::Rgba,
    tooltip: String,
    /// 检查/下载进行中：只展示状态，不接受点击。
    disabled: bool,
    progress: Option<String>,
}

fn update_indicator(status: &UpdateStatus) -> UpdateIndicator {
    match status {
        UpdateStatus::Idle => UpdateIndicator {
            icon: icons::IconName::RefreshCw,
            color: theme::muted_text(),
            tooltip: i18n::text("tooltip.update_check"),
            disabled: false,
            progress: None,
        },
        UpdateStatus::Checking => UpdateIndicator {
            icon: icons::IconName::RefreshCw,
            color: theme::info(),
            tooltip: i18n::text("settings.updates_checking"),
            disabled: true,
            progress: None,
        },
        UpdateStatus::UpToDate => UpdateIndicator {
            icon: icons::IconName::Check,
            color: theme::muted_text(),
            tooltip: i18n::text("settings.updates_up_to_date"),
            disabled: false,
            progress: None,
        },
        UpdateStatus::Available(candidate) => UpdateIndicator {
            icon: icons::IconName::Download,
            color: theme::info(),
            tooltip: rust_i18n::t!(
                "tooltip.update_download",
                version = candidate.version.to_string()
            )
            .to_string(),
            disabled: false,
            progress: None,
        },
        UpdateStatus::Downloading {
            candidate,
            downloaded,
            total,
        } => {
            let fraction = if *total == 0 {
                0.
            } else {
                (*downloaded as f32 / *total as f32).clamp(0., 1.)
            };
            let progress = format!("{:.0}%", fraction * 100.);
            UpdateIndicator {
                icon: icons::IconName::Download,
                color: theme::warning(),
                tooltip: rust_i18n::t!(
                    "tooltip.update_downloading",
                    version = candidate.version.to_string(),
                    progress = progress.clone()
                )
                .to_string(),
                disabled: true,
                progress: Some(progress),
            }
        }
        UpdateStatus::Ready { candidate, .. } => UpdateIndicator {
            icon: icons::IconName::RefreshCw,
            color: theme::accent(),
            tooltip: rust_i18n::t!(
                "tooltip.update_restart",
                version = candidate.version.to_string()
            )
            .to_string(),
            disabled: false,
            progress: None,
        },
        UpdateStatus::Failed(error) => UpdateIndicator {
            icon: icons::IconName::CircleX,
            color: theme::danger(),
            // 状态栏只给分类文案：英文错误链留在设置页明细行，不漏进中文 UI。
            tooltip: error.summary(),
            disabled: false,
            progress: None,
        },
    }
}

fn render_status_bar_toggle(
    id: &'static str,
    icon: icons::IconName,
    tooltip: &'static str,
    active: bool,
    toggle: fn(&mut AppShell, &mut Context<AppShell>),
    cx: &mut Context<AppShell>,
) -> AnyElement {
    Button::new(id)
        .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
        .variant(ButtonVariant::Ghost)
        .icon(icons::icon(icon, 14.).text_color(if active {
            theme::accent()
        } else {
            theme::muted_text()
        }))
        .tooltip(i18n::text(tooltip))
        .on_click(cx.listener(move |this, _ev, _window, cx| toggle(this, cx)))
        .into_any_element()
}

fn launch_git_viewer(binding: Option<&str>, cwd: &Path) -> std::io::Result<()> {
    match binding {
        Some(binding) => {
            crossh_core::git_launcher::spawn_git_process_remote(binding, &cwd.to_string_lossy())
        }
        None => crossh_core::git_launcher::spawn_git_process(cwd),
    }
}

fn render_git_error_button(
    cwd: PathBuf,
    binding: Option<String>,
    error: String,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let click_cwd = cwd;
    let title = format!("{}: {error}", i18n::text("git.title"));
    div()
        .id("status-git-error")
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .hover(|s| s.bg(theme::raised()))
        .tooltip(move |_window, cx| cx.new(|_| Tooltip::new(title.clone())).into())
        .child(icons::icon(icons::IconName::CircleX, 12.).text_color(theme::danger()))
        .child(
            div()
                .min_w_0()
                .max_w(px(160.))
                .truncate()
                .text_color(theme::danger())
                .child(SharedString::from(error.clone())),
        )
        .on_click(cx.listener(move |this, _ev, _window, _cx| {
            if !this.active_slot_supports_git()
                || this.active_slot_binding_name() != binding.as_deref()
            {
                return;
            }
            if let Err(error) = launch_git_viewer(binding.as_deref(), &click_cwd) {
                log::error!(
                    "failed to start crossh-git for {}: {error}",
                    click_cwd.display()
                );
            }
        }))
        .into_any_element()
}

struct GitStatusDecoration {
    binding: Option<String>,
    error: Option<String>,
}

fn render_git_status(
    status: &GitStatus,
    pane_id: PaneId,
    cwd: PathBuf,
    decoration: GitStatusDecoration,
    sync: Option<&GitSyncState>,
    compact: bool,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let GitStatusDecoration { binding, error } = decoration;
    let click_cwd = cwd;
    let tooltip_text = match &error {
        Some(error) => format!("{}: {error}", i18n::text("git.title")),
        None => i18n::text("git.title"),
    };
    let mut git = div()
        .id("status-git")
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .hover(|s| s.bg(theme::raised()))
        .tooltip(move |_window, cx| cx.new(|_| Tooltip::new(tooltip_text.clone())).into())
        .child(icons::icon(icons::IconName::GitBranch, 13.).text_color(theme::accent()))
        .child(
            div()
                .min_w_0()
                .max_w(px(if compact { 120. } else { 240. }))
                .truncate()
                .text_color(theme::text())
                .child(SharedString::from(status.branch.clone())),
        )
        .children(
            error
                .is_some()
                .then(|| icons::icon(icons::IconName::CircleX, 12.).text_color(theme::danger())),
        )
        .on_click(cx.listener(move |this, _ev, _window, _cx| {
            if !this.active_slot_supports_git()
                || this.active_slot_binding_name() != binding.as_deref()
            {
                return;
            }
            if let Err(error) = launch_git_viewer(binding.as_deref(), &click_cwd) {
                log::error!(
                    "failed to start crossh-git for {}: {error}",
                    click_cwd.display()
                );
            }
        }));
    // 紧凑档隐藏 commit 短哈希（次级项），分支与 ahead/behind 保留。
    if !compact && !status.commit.is_empty() {
        git = git.child(
            div()
                .flex_shrink_0()
                .text_color(theme::muted_text())
                .child(SharedString::from(status.commit.clone())),
        );
    }

    let clean_label = status.is_clean().then(|| i18n::text("git.clean"));
    for metric in git_status_metrics(
        status.ahead,
        status.behind,
        status.staged,
        status.modified,
        status.untracked,
        status.conflicts,
        clean_label,
    ) {
        git = git.child(metric);
    }
    // 总变更行数摘要：`GitStatus` 后台刷新时已随 `porcelain` 取好，此处只读渲染；
    // 为 0（干净）时隐藏，不断行、不挤占分支。
    if !compact && let Some(lines) = git_line_metric(status.insertions, status.deletions) {
        git = git.child(lines);
    }
    if status.behind > 0 || status.ahead > 0 || sync.is_some() {
        let mut actions = div().flex().items_center().gap_1();
        if status.behind > 0 || sync.is_some_and(|state| state.operation == GitSyncOperation::Pull)
        {
            actions = actions.child(git_sync_button(
                "status-git-pull",
                icons::IconName::Download,
                i18n::text("git.pull"),
                GitSyncOperation::Pull,
                sync,
                pane_id,
                cx,
            ));
        }
        if status.ahead > 0 || sync.is_some_and(|state| state.operation == GitSyncOperation::Push) {
            actions = actions.child(git_sync_button(
                "status-git-push",
                icons::IconName::Upload,
                i18n::text("git.push"),
                GitSyncOperation::Push,
                sync,
                pane_id,
                cx,
            ));
        }
        git = git.child(actions);
    }
    git.into_any_element()
}

fn git_sync_button(
    id: &'static str,
    icon: icons::IconName,
    tooltip: String,
    operation: GitSyncOperation,
    sync: Option<&GitSyncState>,
    pane_id: PaneId,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let state = sync.filter(|state| state.operation == operation);
    let running = state.is_some_and(|state| state.running);
    let error = state.and_then(|state| state.error.as_deref());
    Button::new(id)
        .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
        .variant(ButtonVariant::Ghost)
        .loading(running)
        .disabled(running)
        .tooltip(if let Some(error) = error {
            SharedString::from(error)
        } else {
            SharedString::from(tooltip)
        })
        .icon(icons::icon(icon, 12.).text_color(if error.is_some() {
            theme::danger()
        } else {
            theme::accent()
        }))
        .on_click(cx.listener(move |this, _event, _window, cx| {
            this.run_git_sync(pane_id, operation, cx);
            cx.stop_propagation();
        }))
        .into_any_element()
}

// 收敛点：2 个弹窗仅规格不同（id / placeholder / title / icon / width / on_save/on_cancel），
// 其余 div 样式/选中高亮/caret/marked/ime_input_canvas 均由 ModalField 统一。
struct ModalSpec {
    input_id: &'static str,
    placeholder: String,
    title: String,
    icon: icons::IconName,
    width: gpui::Pixels,
    scrim_id: &'static str,
    card_id: &'static str,
    primary_label: String,
    save_id: &'static str,
    cancel_id: &'static str,
    save_focus: gpui::FocusHandle,
    cancel_focus: gpui::FocusHandle,
    on_save: fn(&mut AppShell, &mut Context<AppShell>),
    on_cancel: fn(&mut AppShell, &mut Context<AppShell>),
}

fn render_single_line_modal(
    focus: gpui::FocusHandle,
    state: SharedTextState,
    scroll: Option<gpui::ScrollHandle>,
    cx: &mut Context<AppShell>,
    spec: ModalSpec,
) -> AnyElement {
    let mut input = ModalField::new(spec.input_id, focus, &state)
        .placeholder(spec.placeholder)
        .entity(cx.entity())
        .on_key_down(cx.listener(|this, e, w, cx| this.handle_modal_editor_key(e, w, cx)));
    if let Some(handle) = scroll {
        input = input.scrollable(handle);
    }
    let on_save = spec.on_save;
    let on_cancel = spec.on_cancel;
    // 按钮容器同样挂模态键处理器：焦点在按钮上时 Tab 环/Esc 仍要生效
    // （输入框的监听只覆盖输入焦点，按钮是其兄弟节点不在冒泡路径上）。
    let buttons = div()
        .flex()
        .flex_row()
        .gap_2()
        .on_key_down(cx.listener(|this, e, w, cx| this.handle_modal_editor_key(e, w, cx)))
        .child(
            Button::new(spec.save_id)
                .focus_handle(spec.save_focus.clone())
                .size(ButtonSize::Medium)
                .variant(ButtonVariant::Primary)
                .icon(icons::icon(icons::IconName::Check, 13.).text_color(theme::canvas()))
                .label(spec.primary_label)
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    on_save(this, cx);
                })),
        )
        .child(
            Button::new(spec.cancel_id)
                .focus_handle(spec.cancel_focus.clone())
                .size(ButtonSize::Medium)
                .variant(ButtonVariant::Secondary)
                .icon(icons::icon(icons::IconName::X, 13.).text_color(theme::muted_text()))
                .label(i18n::text("prompt.cancel"))
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    on_cancel(this, cx);
                })),
        );
    ModalDialog::new(
        spec.title,
        icons::icon(spec.icon, 16.).text_color(theme::info()),
    )
    .width(spec.width)
    .scrim_id(spec.scrim_id)
    .card_id(spec.card_id)
    .blocks_card_clicks()
    .on_backdrop_click(cx.listener(move |this, _ev, _window, cx| {
        on_cancel(this, cx);
    }))
    .child(input)
    .actions(buttons)
    .into_any_element()
}

/// 固定标签重命名弹窗：ModalDialog + 自绘文本输入（IME 支持）。
pub fn render_rename_editor(
    shell: &mut AppShell,
    _window: &Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let Some(editor) = &shell.rename_editor else {
        return div().into_any_element();
    };
    let state = SharedTextState::new(editor.state.value.clone())
        .with_cursor(editor.state.cursor)
        .with_anchor(editor.state.anchor)
        .with_ime_marked_text(editor.state.ime_marked_text.clone())
        .with_ime_replacement(editor.state.ime_replacement);
    render_single_line_modal(
        editor.focus.clone(),
        state,
        None,
        cx,
        ModalSpec {
            input_id: "rename-editor-input",
            placeholder: i18n::text("rename_tab.name_placeholder"),
            title: i18n::text("rename_tab.title"),
            icon: icons::IconName::Pencil,
            width: px(420.),
            scrim_id: "rename-editor-scrim",
            card_id: "rename-editor-card",
            primary_label: i18n::text("rename_tab.save"),
            save_id: "rename-editor-save",
            cancel_id: "rename-editor-cancel",
            save_focus: editor.save_focus.clone(),
            cancel_focus: editor.cancel_focus.clone(),
            on_save: AppShell::submit_rename_tab,
            on_cancel: AppShell::cancel_rename_tab,
        },
    )
}

pub fn render_default_command_editor(
    shell: &mut AppShell,
    _window: &Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let Some(editor) = &shell.default_command_editor else {
        return div().into_any_element();
    };
    let state = SharedTextState::new(editor.state.value.clone())
        .with_cursor(editor.state.cursor)
        .with_anchor(editor.state.anchor)
        .with_ime_marked_text(editor.state.ime_marked_text.clone())
        .with_ime_replacement(editor.state.ime_replacement);
    render_single_line_modal(
        editor.focus.clone(),
        state,
        None,
        cx,
        ModalSpec {
            input_id: "default-command-editor-input",
            placeholder: i18n::text("default_command.placeholder"),
            title: i18n::text("default_command.title"),
            icon: icons::IconName::Terminal,
            width: px(500.),
            scrim_id: "default-command-editor-scrim",
            card_id: "default-command-editor-card",
            primary_label: i18n::text("default_command.save"),
            save_id: "default-command-editor-save",
            cancel_id: "default-command-editor-cancel",
            save_focus: editor.save_focus.clone(),
            cancel_focus: editor.cancel_focus.clone(),
            on_save: AppShell::submit_default_command,
            on_cancel: AppShell::cancel_default_command,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossh_update::{ArtifactFormat, UpdateArtifact, UpdateCandidate, UpdateTarget};
    use gpui::{ClipboardEntry, TestAppContext};

    #[test]
    fn status_bar_compact_breakpoint() {
        assert!(uses_compact_status_bar(px(STATUS_BAR_COMPACT_WIDTH - 1.)));
        assert!(!uses_compact_status_bar(px(STATUS_BAR_COMPACT_WIDTH)));
        assert!(!uses_compact_status_bar(px(STATUS_BAR_COMPACT_WIDTH + 1.)));
    }

    #[test]
    fn hover_should_switch_focus_respects_toggle_drag_and_current_focus() {
        assert!(hover_should_switch_focus(true, false, true));
        assert!(!hover_should_switch_focus(false, false, true));
        assert!(!hover_should_switch_focus(true, true, true));
        assert!(!hover_should_switch_focus(true, false, false));
        assert!(!hover_should_switch_focus(false, true, false));
        assert!(!hover_should_switch_focus(true, true, false));
    }

    #[gpui::test]
    fn spec_20260817_workspace_status_path_copy_copies_full_current_path_to_clipboard(
        cx: &mut TestAppContext,
    ) {
        let path = PathBuf::from(
            "/Users/me/projects/crossh/a-very-long-directory-name-that-must-not-be-truncated",
        );

        cx.update(|cx| copy_status_path_to_clipboard(&path, cx));

        let copied = cx.read_from_clipboard().and_then(|item| {
            item.into_entries().find_map(|entry| match entry {
                ClipboardEntry::String(value) => Some(value.text),
                _ => None,
            })
        });
        assert_eq!(copied, Some(path.to_string_lossy().into_owned()));
    }

    fn update_candidate() -> UpdateCandidate {
        UpdateCandidate {
            version: semver::Version::new(0, 2, 0),
            notes: String::new(),
            release_url: None,
            artifact: UpdateArtifact {
                url: "https://example.com/crossh.zip".into(),
                filename: "crossh.zip".into(),
                format: ArtifactFormat::Zip,
                sha256: "0".repeat(64),
                size: 1024,
            },
            target: UpdateTarget::MacosAarch64,
        }
    }

    #[test]
    fn update_indicator_maps_every_status_to_its_action() {
        let idle = update_indicator(&UpdateStatus::Idle);
        assert_eq!(idle.icon, icons::IconName::RefreshCw);
        assert!(!idle.disabled);

        assert!(update_indicator(&UpdateStatus::Checking).disabled);

        assert_eq!(
            update_indicator(&UpdateStatus::UpToDate).icon,
            icons::IconName::Check
        );
        assert_eq!(
            update_indicator(&UpdateStatus::Available(update_candidate())).icon,
            icons::IconName::Download
        );

        let downloading = update_indicator(&UpdateStatus::Downloading {
            candidate: update_candidate(),
            downloaded: 512,
            total: 1024,
        });
        assert!(downloading.disabled);
        assert_eq!(downloading.progress.as_deref(), Some("50%"));

        let unknown_total = update_indicator(&UpdateStatus::Downloading {
            candidate: update_candidate(),
            downloaded: 0,
            total: 0,
        });
        assert_eq!(unknown_total.progress.as_deref(), Some("0%"));

        let ready = update_indicator(&UpdateStatus::Ready {
            candidate: update_candidate(),
            package: PathBuf::from("/tmp/crossh.zip"),
        });
        assert_eq!(ready.icon, icons::IconName::RefreshCw);
        assert_eq!(ready.color, theme::accent());
        assert!(!ready.disabled);

        let failed = update_indicator(&UpdateStatus::Failed(
            crate::features::updates::UpdateFailure::Detail("boom".into()),
        ));
        assert_eq!(failed.icon, icons::IconName::CircleX);
        assert_eq!(failed.color, theme::danger());
        // 提示只给分类文案，技术细节原文不进状态栏。
        assert!(!failed.tooltip.contains("boom"), "{}", failed.tooltip);
    }
}
