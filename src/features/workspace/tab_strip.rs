//! 顶部标签条：活跃项目的 tab、状态点、右键菜单与拖拽重排。
//!
//! 标题、默认命令与 cwd 全部来自快照；本模块只组装视图与菜单动作。

use gpui::{
    AnyElement, ClickEvent, Context, ElementId, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, SharedString, Styled, Window, div, px,
};

use crate::features::workspace::projection;
use crate::features::workspace::shell::AppShell;
use crate::features::workspace::status::{
    local_tab_dot_color, program_status_badge_icon, program_status_dot_color,
    program_status_hover_card, program_status_label_suffix, program_status_state_suffix,
    program_status_tooltip,
};
use crossh_core::i18n;
use crossh_core::terminal::truncate_title;
use crossh_session::workspace::{ProjectId, TabId, TabSnapshot};
use crossh_terminal::{ProgramState, ProgramStatus};
use crossh_terminal_view::TerminalItem as _;
use crossh_ui::context_menu::ShellMenuAction;
use crossh_ui::{icons, theme};
use crossh_ui_component::context_menu::{MenuEntry, MenuItem};
use crossh_ui_component::{Button, ButtonSize, ButtonVariant, DragLocalTab, TabItem, TabStrip};

// 与命令面板分栏快捷键同一 cfg 口径：macOS 用 ⌘，其余平台用 Win。
#[cfg(target_os = "macos")]
const NEW_TAB_SHORTCUT: &str = "⌘T";
#[cfg(not(target_os = "macos"))]
const NEW_TAB_SHORTCUT: &str = "Win+T";
#[cfg(target_os = "macos")]
const CLOSE_TAB_SHORTCUT: &str = "⌘W";
#[cfg(not(target_os = "macos"))]
const CLOSE_TAB_SHORTCUT: &str = "Win+W";

// 容器不绑定 click；标签名与关闭按钮分别绑定，避免事件叠加。
#[allow(clippy::too_many_arguments)]
fn render_tab_chip<M, S, C>(
    cx: &mut Context<AppShell>,
    container_id: impl Into<gpui::ElementId>,
    dot_color: gpui::Rgba,
    label: impl Into<SharedString>,
    tooltip: Option<String>,
    is_active: bool,
    leading: Option<AnyElement>,
    label_id: impl Into<ElementId>,
    menu: M,
    on_select: S,
    close_id: impl Into<gpui::ElementId>,
    on_close: C,
    tab_id: TabId,
    unread: bool,
) -> AnyElement
where
    M: Fn(&MouseDownEvent, &mut AppShell, &mut Window, &mut Context<AppShell>) + 'static,
    S: Fn(&ClickEvent, &mut AppShell, &mut Window, &mut Context<AppShell>) + 'static,
    C: Fn(&ClickEvent, &mut AppShell, &mut Window, &mut Context<AppShell>) + 'static,
{
    let label: SharedString = label.into();
    let mut tab = TabItem::new(container_id, label.clone());
    if let Some(tooltip) = tooltip {
        tab = tab.tooltip(tooltip);
    }
    tab = tab
        .drag_tab(DragLocalTab::new(tab_id.0, false, label))
        .on_drop_tab(cx.listener(move |this, drag: &DragLocalTab, _window, cx| {
            this.reorder_tab(TabId(drag.session_id()), tab_id, cx);
        }))
        .label_id(label_id)
        .active(is_active)
        .unread(unread)
        .dot_color(dot_color)
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| menu(ev, this, window, cx)),
        )
        .on_select(
            cx.listener(move |this, ev: &ClickEvent, window, cx| on_select(ev, this, window, cx)),
        )
        .child(
            Button::new(close_id)
                .size(ButtonSize::Icon(px(24.)))
                .variant(ButtonVariant::Ghost)
                .icon(icons::icon(icons::IconName::X, 13.).text_color(theme::muted_text()))
                .tooltip(i18n::text("tooltip.close_tab"))
                .on_click(
                    cx.listener(move |this, ev: &ClickEvent, w, cx| on_close(ev, this, w, cx)),
                ),
        );
    if let Some(leading) = leading {
        tab = tab.leading_icon(leading);
    }
    tab.into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn tab_menu_entries(
    tab_id: TabId,
    project_id: ProjectId,
    is_active: bool,
    single: bool,
    cwd: std::path::PathBuf,
    default_command: Option<String>,
    is_command_running: bool,
    blocked_panes: Vec<u64>,
) -> Vec<MenuEntry<ShellMenuAction>> {
    let mut entries = vec![MenuEntry::Item(MenuItem {
        id: "switch".into(),
        label: i18n::text("context_menu.switch"),
        shortcut_hint: None,
        disabled: is_active,
        danger: false,
        action: ShellMenuAction::ActivateTab(tab_id.0),
    })];
    if !blocked_panes.is_empty() {
        entries.push(MenuEntry::Item(MenuItem {
            id: "acknowledge-program-status".into(),
            label: i18n::text("inbox.mark_read"),
            shortcut_hint: None,
            disabled: false,
            danger: false,
            action: ShellMenuAction::AcknowledgeProgramStatus(blocked_panes),
        }));
    }
    entries.push(MenuEntry::Item(MenuItem {
        id: "new-tab".into(),
        label: i18n::text("context_menu.new_tab"),
        shortcut_hint: Some(NEW_TAB_SHORTCUT.into()),
        disabled: false,
        danger: false,
        action: ShellMenuAction::CreateTab(project_id.0),
    }));
    entries.push(MenuEntry::Item(MenuItem {
        id: "rename".into(),
        label: i18n::text("context_menu.rename_tab"),
        shortcut_hint: None,
        disabled: false,
        danger: false,
        action: ShellMenuAction::RenameTab(tab_id.0),
    }));
    entries.push(MenuEntry::Item(MenuItem {
        id: "edit-default-command".into(),
        label: i18n::text("context_menu.edit_default_command"),
        shortcut_hint: None,
        disabled: false,
        danger: false,
        action: ShellMenuAction::EditDefaultCommand(tab_id.0),
    }));
    let has_command = default_command
        .as_ref()
        .is_some_and(|cmd| !cmd.trim().is_empty());
    entries.push(MenuEntry::Item(MenuItem {
        id: "reload-default-command".into(),
        label: i18n::text("context_menu.reload_default_command"),
        shortcut_hint: None,
        disabled: !has_command || is_command_running,
        danger: false,
        action: ShellMenuAction::ReloadDefaultCommand(tab_id.0),
    }));
    entries.push(MenuEntry::Item(MenuItem {
        id: "clear-default-command".into(),
        label: i18n::text("context_menu.clear_default_command"),
        shortcut_hint: None,
        disabled: !has_command,
        danger: false,
        action: ShellMenuAction::ClearDefaultCommand(tab_id.0),
    }));
    entries.extend([
        MenuEntry::Item(MenuItem {
            id: "close".into(),
            label: i18n::text("context_menu.close"),
            shortcut_hint: Some(CLOSE_TAB_SHORTCUT.into()),
            disabled: false,
            danger: false,
            action: ShellMenuAction::CloseTab(tab_id.0),
        }),
        MenuEntry::Item(MenuItem {
            id: "close-others".into(),
            label: i18n::text("context_menu.close_others"),
            shortcut_hint: None,
            disabled: single,
            danger: false,
            action: ShellMenuAction::CloseOtherTabs {
                project_id: project_id.0,
                keep: tab_id.0,
            },
        }),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem {
            id: "copy-path".into(),
            label: i18n::text("context_menu.copy_path"),
            shortcut_hint: None,
            disabled: false,
            danger: false,
            action: ShellMenuAction::CopyText(cwd.to_string_lossy().to_string()),
        }),
        MenuEntry::Item(MenuItem {
            id: "reveal-finder".into(),
            label: i18n::text("context_menu.reveal_in_finder"),
            shortcut_hint: None,
            disabled: false,
            danger: false,
            action: ShellMenuAction::RevealInFinder(cwd),
        }),
    ]);
    entries
}

fn render_tab_entry(
    shell: &AppShell,
    cx: &mut Context<AppShell>,
    project_id: ProjectId,
    single: bool,
    index: usize,
    tab: &TabSnapshot,
) -> AnyElement {
    let tab_id = tab.id;
    let is_active = shell
        .workspace
        .active_tab()
        .is_some_and(|active| active.id == tab_id);
    let view = tab
        .active_pane
        .and_then(|pane_id| tab.layout.find_pane(pane_id))
        .and_then(|pane| shell.workspace.pane_view(pane.id))
        .or_else(|| {
            tab.layout
                .leaves()
                .find_map(|pane| shell.workspace.pane_view(pane.id))
        });
    let state = view.map(|view| view.state(cx));
    let command_running = view.is_some_and(|view| view.is_command_running(cx));
    let local_status = view.and_then(|view| view.program_status(cx));
    // 快照优先、本地兜底：唯一入口见 `projection::resolve_program_status`。
    let program_status = projection::resolve_program_status(tab, local_status);
    // 终端标题（OSC 0/1/2 原文）与前台命令兜底：opencode 等不发 7501 时，
    // shell marker 首词（`running_command`）优先于终端标题，终端标题拿不到
    // 或为路径形态时仍能显示 app 名，退出后随 `PromptReached` 清空回 cwd。
    let terminal_title = view.and_then(|view| view.title(cx));
    let running_command = view.and_then(|view| view.running_command(cx));
    let label = tab_display_label(
        tab,
        index,
        terminal_title.as_deref(),
        running_command.as_deref(),
        &program_status,
    );
    let cwd = tab
        .active_pane
        .and_then(|pane_id| tab.layout.find_pane(pane_id))
        .or_else(|| tab.layout.leaves().next())
        .map(|pane| pane.cwd.clone())
        .unwrap_or_default();
    let default_command = tab.default_command.clone();
    let has_default_command = default_command.is_some();
    // 后台未读与 Blocked 确认都以快照 pane 为准（与侧栏注意力同源）。
    let has_unread = tab.layout.leaves().any(|pane| pane.has_unread);
    let blocked_panes = tab
        .layout
        .leaves()
        .filter(|pane| {
            pane.program_status
                .as_ref()
                .is_some_and(|status| status.state == ProgramState::Blocked)
        })
        .map(|pane| pane.id.0)
        .collect::<Vec<_>>();
    // tooltip：hover 卡全量字段优先，退回 `状态名[: msg]`，再退回未读提示。
    let tooltip = program_status_hover_card(&program_status)
        .or_else(|| program_status_tooltip(&program_status))
        .or_else(|| has_unread.then(|| i18n::text("sidebar.unread")));
    let leading = tab_entry_leading(
        program_status_badge_icon(&program_status),
        has_default_command,
    );
    render_tab_chip(
        cx,
        ("tab-container", tab_id.0),
        program_status_dot_color(&program_status)
            .unwrap_or_else(|| local_tab_dot_color(&state, command_running)),
        label,
        tooltip,
        is_active,
        leading,
        ("tab", tab_id.0),
        move |ev: &MouseDownEvent, this, _window, cx| {
            let entries = tab_menu_entries(
                tab_id,
                project_id,
                is_active,
                single,
                cwd.clone(),
                default_command.clone(),
                command_running,
                blocked_panes.clone(),
            );
            this.open_context_menu(ev.position, entries, cx);
        },
        move |ev: &ClickEvent, this, window, cx| {
            // gpui 0.3.0 ClickEvent::click_count() >=2 为双击：直接进重命名。
            if ev.click_count() >= 2 {
                this.open_rename_tab(tab_id, window, cx);
            } else {
                this.activate_tab(tab_id, cx);
            }
        },
        ("tab-close", tab_id.0),
        move |_ev: &ClickEvent, this, window, cx| {
            this.request_close_tab(tab_id, window, cx);
        },
        tab_id,
        has_unread,
    )
}

/// 标签显示名：本体标题 + 程序状态后缀（标题本体已是 app 名时只留状态，避免重复）。
fn tab_display_label(
    tab: &TabSnapshot,
    index: usize,
    terminal_title: Option<&str>,
    running_command: Option<&str>,
    program_status: &Option<ProgramStatus>,
) -> String {
    let base_label =
        projection::tab_title_with_terminal(tab, index, terminal_title, running_command);
    let app_name = program_status
        .as_ref()
        .and_then(|status| status.app.as_deref())
        .filter(|app| !app.trim().is_empty())
        .map(|app| app.trim().to_string());
    let suffix = if app_name.as_deref().is_some_and(|app| *app == base_label) {
        program_status_state_suffix(program_status)
    } else {
        program_status_label_suffix(program_status)
    };
    match suffix {
        Some(suffix) => truncate_title(&format!("{base_label}{suffix}")),
        None => truncate_title(&base_label),
    }
}

/// tab 前缀图标：状态徽标优先，否则回退到默认命令的播放图标。
fn tab_entry_leading(
    badge: Option<icons::IconName>,
    has_default_command: bool,
) -> Option<AnyElement> {
    badge
        .map(|icon| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(icons::icon(icon, 12.).text_color(theme::muted_text()))
                .into_any_element()
        })
        .or_else(|| {
            has_default_command.then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(icons::icon(icons::IconName::Play, 12.).text_color(theme::muted_text()))
                    .into_any_element()
            })
        })
}

pub(super) fn render_tab_strip(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    // 精致化：标签条加底边线，与主区分隔更利落。
    let mut strip = TabStrip::new("tab-strip")
        .border_bottom()
        .track_scroll(&shell.tab_scroll);

    if let Some(project) = shell.workspace.active_project() {
        let project_id = project.id;
        let single = project.tabs.len() == 1;
        for (index, tab) in project.tabs.iter().enumerate() {
            strip = strip.child(render_tab_entry(shell, cx, project_id, single, index, tab));
        }
    }

    // "+" 与末尾落点紧跟最后一个标签（仍在滚动区内）：离手最近；
    // 标签很多时需要滚到末尾才能新建，这是有意的取舍。
    strip
        .child(render_strip_end_drop_zone(cx))
        .child(render_new_tab_button(cx))
}

/// 末尾落点：拖拽标签放到最后一个标签之后，提交 `before_tab_id: None`。
fn render_strip_end_drop_zone(cx: &mut Context<AppShell>) -> AnyElement {
    div()
        .id("tab-end-drop-zone")
        .w(px(24.))
        .h_full()
        .min_h(px(30.))
        .flex_none()
        .drag_over(|style, _drag: &DragLocalTab, _, _| style.bg(theme::overlay()))
        .on_drop(cx.listener(move |this, drag: &DragLocalTab, _window, cx| {
            this.reorder_tab_to_end(TabId(drag.session_id()), cx);
        }))
        .into_any_element()
}

fn render_new_tab_button(cx: &mut Context<AppShell>) -> impl IntoElement {
    // 与标签同高的幽灵按钮：hover 才浮出 raised 底，不靠常驻描边抢注意力。
    Button::new("new-tab")
        .size(ButtonSize::Icon(px(26.)))
        .variant(ButtonVariant::Ghost)
        .icon(icons::icon(icons::IconName::Plus, 15.).text_color(theme::muted_text()))
        .tooltip(i18n::text("tooltip.new_terminal"))
        .on_click(cx.listener(|this, _ev, _window, cx| {
            this.new_tab(cx);
        }))
}
