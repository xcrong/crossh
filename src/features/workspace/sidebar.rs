//! 侧栏：项目搜索、项目列表、宽度拖拽与收起 rail。
//!
//! 项目顺序严格取快照 `projects`；活跃项目来自 `snapshot.active_project`。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnimationExt, AnyElement, AppContext, Context, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px,
};

use crate::features::workspace::projection;
use crate::features::workspace::projection::project_display_name;
use crate::features::workspace::shell::AppShell;
use crate::features::workspace::state::preferred_state;
use crate::features::workspace::status::{
    conn_state_dot_color, program_state_label, program_status_dot_color, program_status_tooltip,
};
use crossh_core::i18n::{self};
use crossh_session::workspace::{PaneSnapshot, ProjectId, ProjectSnapshot};
use crossh_shortcuts::global as shortcuts;
use crossh_terminal::ProgramState;
use crossh_terminal_view::TerminalItem as _;
use crossh_ui::context_menu::ShellMenuAction;
use crossh_ui::{icons, motion, theme};
use crossh_ui_component::context_menu::{MenuEntry, MenuItem};
use crossh_ui_component::{
    Avatar, AvatarKind, Button, ButtonSize, ButtonVariant, CountBadge, Hint, Rail, SidePanel,
    Tooltip, filter_row, filter_text_input, rail_avatar, rail_status_badge, scroll_y,
};

/// 侧栏整体布局：标题栏（含设置）+ 搜索框 + 分组列表 + 宽度拖拽。
pub fn render_sidebar(shell: &AppShell, window: &Window, cx: &mut Context<AppShell>) -> AnyElement {
    let query = shell.search_query.value.trim().to_ascii_lowercase();
    let search_focus = shell.search_focus.clone();
    let projects = shell
        .workspace
        .snapshot
        .projects
        .iter()
        .filter(|project| project_matches_query(project, &query))
        .collect::<Vec<_>>();
    let mut name_counts = BTreeMap::new();
    for project in &shell.workspace.snapshot.projects {
        *name_counts
            .entry(project_display_name(project).to_ascii_lowercase())
            .or_insert(0usize) += 1;
    }

    let mut list = scroll_y(&shell.sidebar_scroll)
        .id("host-list")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap_3()
        .px_3()
        .py_3();
    list = list.child(render_project_list(&projects, &name_counts, shell, cx));

    SidePanel::left(
        "sidebar-resize",
        shell.sidebar_width.clone(),
        shell.sidebar_dragging.clone(),
    )
    .min_width(theme::SIDEBAR_MIN_WIDTH)
    // 上限按视口收紧（与 shell_render 的可用宽计算同一口径）：小窗口下
    // 侧栏不许吃掉主区的最小工作宽度，拖拽上限同步受同一钳制。
    .max_width(
        crate::features::workspace::shell::effective_sidebar_max_width(
            window.viewport_size().width.as_f32(),
        ),
    )
    .bg(theme::sidebar())
    .border_color(theme::border())
    .line()
    .child(
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(render_sidebar_titlebar(shell, cx))
            .child(render_sidebar_search(shell, search_focus, cx))
            .child(list)
            .child(render_sidebar_footer(cx))
            // 只淡入内容子树：SidePanel 本体宽度不变，避免逐帧 relayout 终端。
            .with_animation("sidebar-enter", motion::enter_popover(), |el, t| {
                el.opacity(t)
            }),
    )
    .into_any_element()
}

fn render_sidebar_titlebar(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    div()
        .relative()
        .h(px(theme::TITLEBAR_HEIGHT))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .border_b_1()
        .border_color(theme::border())
        .child(
            div()
                // logo 容器 30px 平铺色块，去掉边框让品牌标识更干净。
                .w(px(30.))
                .h(px(30.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::accent_soft())
                .child(icons::logo(22.)),
        )
        .child(render_workspace_switcher(shell, cx))
        .child(crate::features::workspace::inbox_view::render_inbox_button(
            shell, cx,
        ))
        .child(sidebar_toggle_button("sidebar-collapse", true, cx))
        .into_any_element()
}

/// 工作区切换按钮：像工作空间选择器一样展示当前 daemon 工作区并展开全部槽位。
fn render_workspace_switcher(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let label = shell.active_workspace_name();
    let tooltip = shell.active_workspace_tooltip();
    let entries = shell.workspace_menu_entries();
    div()
        .id("workspace-switcher")
        .min_w_0()
        .flex_1()
        .h(px(28.))
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .hover(|style| style.bg(theme::surface()))
        .tooltip(move |_window, cx| {
            cx.new(|_| Tooltip::new(SharedString::from(tooltip.clone())))
                .into()
        })
        .child(
            icons::icon(icons::IconName::Server, 13.)
                .flex_shrink_0()
                .text_color(theme::muted_text()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(SharedString::from(label)),
        )
        .child(
            icons::icon(icons::IconName::ChevronDown, 12.)
                .flex_shrink_0()
                .text_color(theme::muted_text()),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.open_context_menu(ev.position, entries.clone(), cx);
            }),
        )
        .into_any_element()
}

/// 收起侧栏时的紧凑工作区入口：当前工作区名收进 tooltip，点击仍打开同一菜单。
fn render_rail_workspace_switcher(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let tooltip = shell.active_workspace_tooltip();
    let entries = shell.workspace_menu_entries();
    div()
        .id("sidebar-rail-workspace")
        .w(px(30.))
        .h(px(30.))
        .mb_1()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .text_color(theme::muted_text())
        .border_1()
        .border_color(theme::border_strong())
        .hover(|style| style.bg(theme::surface()).text_color(theme::text()))
        .tooltip(move |_window, cx| {
            cx.new(|_| Tooltip::new(SharedString::from(tooltip.clone())))
                .into()
        })
        .child(icons::icon(icons::IconName::Server, 15.))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.open_context_menu(ev.position, entries.clone(), cx);
            }),
        )
        .into_any_element()
}

/// 侧栏内收起/展开开关：与状态栏幽灵开关共用同一持久化状态，
/// 同时在 tooltip 里标明快捷键，避免只能去菜单里找。
/// 返回 AnyElement 而非 impl Trait：立即结束 cx 的借用，同链后续元素才能继续用 cx。
fn sidebar_toggle_button(
    id: &'static str,
    expanded: bool,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let key = if expanded {
        "sidebar.collapse_sidebar"
    } else {
        "sidebar.expand_sidebar"
    };
    Button::new(id)
        .size(ButtonSize::Icon(px(26.)))
        .variant(ButtonVariant::Ghost)
        .icon(icons::icon(icons::IconName::PanelLeft, 15.).text_color(theme::muted_text()))
        .tooltip(format!(
            "{} ({})",
            i18n::text(key),
            shortcuts::TOGGLE_SIDEBAR.label()
        ))
        .on_click(cx.listener(|this, _ev, _window, cx| {
            this.toggle_host_sidebar(cx);
        }))
        .into_any_element()
}

fn render_sidebar_search(
    shell: &AppShell,
    search_focus: gpui::FocusHandle,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    filter_row("host-search-wrap").child(
        filter_text_input(
            "host-search",
            search_focus,
            shell.search_query.value.clone(),
            i18n::text("sidebar.search_placeholder"),
            shell.search_query.ime_marked_text.clone(),
            shell.search_query.selection(),
            shell.search_query.cursor,
        )
        .entity(cx.entity())
        .on_key_down(cx.listener(AppShell::handle_search_key))
        .on_pointer_select(cx.listener(AppShell::handle_search_pointer)),
    )
}

fn render_project_list(
    projects: &[&ProjectSnapshot],
    name_counts: &BTreeMap<String, usize>,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let mut project_list = div().id("project-list").flex().flex_col().gap_1().child(
        // 分组标题：项目数与列表头对齐，筛选时同步显示命中数量。
        div()
            .px_1()
            .pb_1()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::muted_text())
                    .child(SharedString::from(i18n::text("sidebar.projects"))),
            )
            .child(CountBadge::new(projects.len().to_string())),
    );
    if projects.is_empty() {
        project_list = project_list.child(
            Hint::new(i18n::text("sidebar.no_projects"))
                .padding_x(px(8.))
                .padding_y(px(8.))
                .radius(px(theme::RADIUS_SM)),
        );
    } else {
        for project in projects {
            let duplicate = name_counts
                .get(&project_display_name(project).to_ascii_lowercase())
                .is_some_and(|count| *count > 1);
            project_list = project_list.child(render_project_row(project, duplicate, shell, cx));
        }
    }
    project_list
}

fn render_sidebar_footer(cx: &mut Context<AppShell>) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme::border())
        .px_2()
        .py_2()
        .child(
            Button::new("sidebar-open-project")
                .variant(ButtonVariant::Secondary)
                .icon(icons::icon(icons::IconName::FolderOpen, 14.))
                .label(i18n::text("rail_add.open_local_project"))
                .full_width()
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.choose_project_directory(cx);
                })),
        )
}

/// 收起主机栏时保留活跃项目，便于直接切换工作目标。
pub fn render_sidebar_rail(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let mut name_counts = BTreeMap::new();
    for project in &shell.workspace.snapshot.projects {
        *name_counts
            .entry(project_display_name(project).to_ascii_lowercase())
            .or_insert(0usize) += 1;
    }
    let activity = render_rail_activity(shell, &name_counts, cx);
    let add_entries = rail_add_menu_entries(&shell.workspace.snapshot.projects);

    Rail::left("sidebar-rail", theme::SIDEBAR_RAIL_WIDTH)
        .bg(theme::sidebar())
        .border_color(theme::border())
        .child(
            div()
                .w_full()
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .child(
                    // logo 即展开入口：收起态点击品牌图标展开侧栏。
                    div()
                        .id("sidebar-expand")
                        .w(px(30.))
                        .h(px(30.))
                        .mb_1()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(px(theme::RADIUS_SM))
                        .bg(theme::accent_soft())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::surface()))
                        .tooltip({
                            let tip = format!(
                                "{} ({})",
                                i18n::text("sidebar.expand_sidebar"),
                                shortcuts::TOGGLE_SIDEBAR.label()
                            );
                            move |_window, cx| {
                                cx.new(|_| Tooltip::new(SharedString::from(tip.clone())))
                                    .into()
                            }
                        })
                        .child(icons::logo(19.))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.toggle_host_sidebar(cx);
                        })),
                )
                .child(render_rail_workspace_switcher(shell, cx))
                .child(crate::features::workspace::inbox_view::render_rail_inbox_button(shell, cx))
                .child(activity)
                .child(render_rail_add_button(add_entries, cx))
                // 同展开态：只淡入内容，不动 rail 宽度避免终端逐帧 relayout。
                .with_animation("sidebar-rail-enter", motion::enter_popover(), |el, t| {
                    el.opacity(t)
                }),
        )
        .into_any_element()
}

/// Rail 可见性判定：工作集（有 live session 的项目）＋当前活跃项目。
/// 活跃项目即使没有会话也必须保留，否则 rail 上没有头像被选中。
fn rail_shows_project(project: &ProjectSnapshot, active: Option<ProjectId>) -> bool {
    projection::project_has_live_session(project) || Some(project.id) == active
}

/// Rail 中部的项目头像列表：只列**工作集**——有 live session 的项目，
/// 外加当前活跃项目（即使已无会话，rail 也必须答得出“我在哪”）。
/// 其余休眠项目由底部 “+” 菜单列出（`rail_add_menu_entries`），
/// 不让 44px 竖条退化成第二份项目列表、稀释注意力。
fn render_rail_activity(
    shell: &AppShell,
    name_counts: &BTreeMap<String, usize>,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let mut activity = scroll_y(&shell.sidebar_rail_scroll)
        .id("sidebar-rail-activity")
        .w_full()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .gap_1();
    let mut selected_index = None;
    let active = shell.workspace.snapshot.active_project;
    // 枚举过滤后的渲染序号：scroll_to_item 用子项序号而非快照下标。
    for (rendered_index, project) in shell
        .workspace
        .snapshot
        .projects
        .iter()
        .filter(|project| rail_shows_project(project, active))
        .enumerate()
    {
        let label = project_display_name(project);
        let duplicate = name_counts
            .get(&label.to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
            > 1;
        let avatar_source = if duplicate {
            project_label(project, true)
        } else {
            label
        };
        let project_id = project.id;
        let attention = project_attention(project);
        let selected = active == Some(project_id);
        if selected {
            selected_index = Some(rendered_index);
        }
        let tooltip = SharedString::from(project_rail_tooltip(project, duplicate, attention));
        // 休眠项目走 Command 的 muted 配色（token 驱动），与 live 的 accent 区分。
        let kind = if projection::project_has_live_session(project) {
            AvatarKind::Project
        } else {
            AvatarKind::Command
        };
        let avatar = Avatar::new(&avatar_source).kind(kind);
        let mut item = rail_avatar(
            SharedString::from(format!("sidebar-rail-project-{}", project_id.0)),
            avatar,
            tooltip,
            selected,
            cx.listener(move |this, _ev, _window, cx| {
                this.open_project_entry(project_id, cx);
            }),
        );
        // rail_avatar 容器已是 relative，徽标直接挂在其上右上角。
        if let Some(color) = project_attention_dot_color(project, attention) {
            item = item.child(rail_status_badge(color, theme::sidebar()));
        }
        activity = activity.child(item);
    }
    // 镜像 command_palette 的选中滚动：切到 rail 时把活跃项目滚进视口。
    if let Some(index) = selected_index {
        shell.sidebar_rail_scroll.scroll_to_item(index);
    }
    activity.into_any_element()
}

/// Rail tooltip 保留 “name — path” 前缀，状态后缀只在确有状态时追加。
fn project_rail_tooltip(
    project: &ProjectSnapshot,
    duplicate: bool,
    attention: Option<ProjectAttention>,
) -> String {
    let base = format!(
        "{} — {}",
        project_label(project, duplicate),
        project.root.display()
    );
    let suffix = if !project.available {
        Some(i18n::text("workspace.pane_unavailable"))
    } else {
        match attention {
            Some(ProjectAttention::Unread) => Some(i18n::text("sidebar.unread")),
            Some(kind) => project
                .tabs
                .iter()
                .flat_map(|tab| tab.layout.leaves())
                .find(|pane| pane_attention(pane) == Some(kind))
                .and_then(|pane| program_status_tooltip(&pane.program_status))
                .or_else(|| Some(kind.label())),
            None => None,
        }
    };
    match suffix {
        Some(suffix) => format!("{base} · {suffix}"),
        None => base,
    }
}

/// Rail 底部的“+”按钮，点击后弹出打开项目/最近项目的上下文菜单。
fn render_rail_add_button(
    add_entries: Vec<MenuEntry<ShellMenuAction>>,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    div()
        .id("sidebar-rail-add")
        .w(px(30.))
        .h(px(30.))
        .mt_1()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .text_color(theme::muted_text())
        .border_1()
        .border_color(theme::border_strong())
        .hover(|style| style.bg(theme::surface()).text_color(theme::text()))
        .tooltip(|_window, cx| {
            cx.new(|_| Tooltip::new(i18n::text("tooltip.open_target")))
                .into()
        })
        .child(
            icons::icon(icons::IconName::Plus, 15.)
                .text_color(theme::muted_text())
                .hover(|style| style.text_color(theme::text())),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.open_context_menu(ev.position, add_entries.clone(), cx);
            }),
        )
}

/// Rail 底部的“+”菜单：最近项目走打开语义（激活＋空则补 tab），
/// 不用裸 `ActivateProject`，否则空项目会停在空态。
fn rail_add_menu_entries(projects: &[ProjectSnapshot]) -> Vec<MenuEntry<ShellMenuAction>> {
    let mut entries = vec![
        MenuEntry::SectionHeader(i18n::text("rail_add.open_project")),
        MenuEntry::Item(MenuItem {
            id: "rail-open-local-project".into(),
            label: i18n::text("rail_add.open_local_project"),
            shortcut_hint: Some(shortcuts::OPEN_PROJECT.label().into()),
            disabled: false,
            danger: false,
            action: ShellMenuAction::ChooseLocalProject,
        }),
    ];
    if !projects.is_empty() {
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::SectionHeader(i18n::text(
            "empty_state.recent_projects",
        )));
        entries.extend(projects.iter().map(|project| {
            MenuEntry::Item(MenuItem {
                id: format!("rail-open-project-{}", project.id.0),
                label: project_display_name(project),
                shortcut_hint: None,
                disabled: false,
                danger: false,
                // 打开语义：激活＋空项目补 tab；已有 tab 不多建。
                action: ShellMenuAction::OpenProjectEntry(project.id.0),
            })
        }));
    }
    entries
}

fn project_label(project: &ProjectSnapshot, duplicate: bool) -> String {
    if !duplicate {
        return project_display_name(project);
    }
    let parent = project
        .root
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty());
    match parent {
        Some(parent) => format!("{parent}/{}", project_display_name(project)),
        None => project_display_name(project),
    }
}

fn project_matches_query(project: &ProjectSnapshot, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let root = project.root.to_string_lossy().to_ascii_lowercase();
    root.contains(query)
        || project_display_name(project)
            .to_ascii_lowercase()
            .contains(query)
}

/// 项目注意力等级，优先级：错误 > 受阻 > 未读 > 运行中。
/// 纯快照派生（不走 pane 视图状态），保证展开行与 rail 徽标同源一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectAttention {
    Error,
    Blocked,
    Unread,
    Working,
}

impl ProjectAttention {
    fn rank(self) -> u8 {
        match self {
            Self::Error => 3,
            Self::Blocked => 2,
            Self::Unread => 1,
            Self::Working => 0,
        }
    }

    /// 需要用户回头看的等级：运行中只是信息，不占用展开行的 meta 位。
    fn needs_attention(self) -> bool {
        matches!(self, Self::Error | Self::Blocked | Self::Unread)
    }

    fn label(self) -> String {
        match self {
            Self::Error => program_state_label(ProgramState::Error),
            Self::Blocked => program_state_label(ProgramState::Blocked),
            Self::Working => program_state_label(ProgramState::Working),
            Self::Unread => i18n::text("sidebar.unread"),
        }
    }
}

fn pane_attention(pane: &PaneSnapshot) -> Option<ProjectAttention> {
    match pane.program_status.as_ref().map(|status| status.state) {
        Some(ProgramState::Error) => Some(ProjectAttention::Error),
        Some(ProgramState::Blocked) => Some(ProjectAttention::Blocked),
        _ if pane.has_unread => Some(ProjectAttention::Unread),
        Some(ProgramState::Working) => Some(ProjectAttention::Working),
        _ => None,
    }
}

fn project_attention(project: &ProjectSnapshot) -> Option<ProjectAttention> {
    project
        .tabs
        .iter()
        .flat_map(|tab| tab.layout.leaves())
        .filter_map(pane_attention)
        .max_by_key(|attention| attention.rank())
}

/// rail 徽标色：不可用优先 danger（与展开行状态点同一语义），
/// 其余等级取同名程序状态的现成取色，未读单独用 warning token。
fn project_attention_dot_color(
    project: &ProjectSnapshot,
    attention: Option<ProjectAttention>,
) -> Option<gpui::Rgba> {
    if !project.available {
        return Some(theme::danger());
    }
    match attention? {
        ProjectAttention::Unread => Some(theme::warning()),
        kind => {
            let state = match kind {
                ProjectAttention::Error => ProgramState::Error,
                ProjectAttention::Blocked => ProgramState::Blocked,
                ProjectAttention::Working => ProgramState::Working,
                ProjectAttention::Unread => unreachable!("unread handled above"),
            };
            project
                .tabs
                .iter()
                .flat_map(|tab| tab.layout.leaves())
                .find(|pane| {
                    pane.program_status
                        .as_ref()
                        .is_some_and(|s| s.state == state)
                })
                .and_then(|pane| program_status_dot_color(&pane.program_status))
                .or_else(|| {
                    Some(match kind {
                        ProjectAttention::Error => theme::danger(),
                        ProjectAttention::Blocked => theme::warning(),
                        ProjectAttention::Working => theme::accent(),
                        ProjectAttention::Unread => theme::warning(),
                    })
                })
        }
    }
}

fn project_dot_color(project: &ProjectSnapshot, shell: &AppShell, cx: &gpui::App) -> gpui::Rgba {
    if !project.available {
        return theme::danger();
    }
    let state = project
        .tabs
        .iter()
        .flat_map(|tab| tab.layout.leaves())
        .filter_map(|pane| shell.workspace.pane_view(pane.id))
        .map(|view| view.state(cx))
        .reduce(preferred_state);
    conn_state_dot_color(&state)
}

/// 项目行的右键菜单项；`cwd` 会被 `reveal-finder` 消费。
fn project_row_menu_entries(
    project: &ProjectSnapshot,
    selected: bool,
    cwd: PathBuf,
) -> Vec<MenuEntry<ShellMenuAction>> {
    let project_id = project.id;
    vec![
        MenuEntry::Item(MenuItem {
            id: "activate-project".into(),
            label: i18n::text("context_menu.switch"),
            shortcut_hint: None,
            disabled: selected,
            danger: false,
            action: ShellMenuAction::ActivateProject(project_id.0),
        }),
        MenuEntry::Item(MenuItem {
            id: "new-tab".into(),
            label: i18n::text("context_menu.new_tab"),
            shortcut_hint: None,
            disabled: false,
            danger: false,
            action: ShellMenuAction::CreateTab(project_id.0),
        }),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem {
            id: "stop-project".into(),
            label: i18n::text("context_menu.stop_project"),
            shortcut_hint: None,
            disabled: project.tabs.is_empty(),
            danger: false,
            action: ShellMenuAction::StopProject(project_id.0),
        }),
        MenuEntry::Item(MenuItem {
            id: "forget-project".into(),
            label: i18n::text("context_menu.forget_project"),
            shortcut_hint: None,
            disabled: false,
            danger: true,
            action: ShellMenuAction::ForgetProject(project_id.0),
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
    ]
}

fn render_project_row(
    project: &ProjectSnapshot,
    duplicate: bool,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let project_id = project.id;
    let selected = shell.workspace.snapshot.active_project == Some(project_id);
    let label = project_label(project, duplicate);
    let detail = project.root.to_string_lossy().into_owned();
    let cwd = project.root.clone();
    let menu_entries = project_row_menu_entries(project, selected, cwd);

    let dot = div()
        .w(px(7.))
        .h(px(7.))
        .flex_shrink_0()
        .rounded_full()
        .bg(project_dot_color(project, shell, cx));
    let pane_count = projection::project_pane_count(project);
    let tab_count = project.tabs.len();
    // 有待处理事项时 meta 位让给最坏状态标签（仍 truncate，216px 最小宽度不溢出），
    // 无事时保持计数，两态不混排。
    let (meta_text, meta_color) = match project_attention(project) {
        Some(kind) if kind.needs_attention() => (
            kind.label(),
            if kind == ProjectAttention::Error {
                theme::danger()
            } else {
                theme::warning()
            },
        ),
        _ => (
            rust_i18n::t!("sidebar.project_meta", tabs = tab_count, panes = pane_count).to_string(),
            theme::faint_text(),
        ),
    };

    let mut row = div()
        .id(("project-row", project_id.0))
        .relative()
        .w_full()
        // 46px 高 + 10px 横向内边距；选中用 accent_soft 底 + 左侧 2px mint 指示条，
        // hover 只给 surface 不抢选中，未选中不描边保持列表干净。
        .min_h(px(46.))
        .px(px(10.))
        .py_1()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .when(selected, |row| {
            row.bg(theme::accent_soft())
                .hover(|style| style.bg(theme::accent_soft()))
        })
        .when(!selected, |row| {
            row.hover(|style| style.bg(theme::surface()))
        })
        .tooltip(move |_window, cx| {
            cx.new(|_| Tooltip::new(SharedString::from(detail.clone())))
                .into()
        });
    if selected {
        row = row.child(
            div()
                .absolute()
                .left_0()
                .top(px(10.))
                .bottom(px(10.))
                .w(px(2.))
                .rounded_full()
                .bg(theme::accent()),
        );
    }
    row.child(dot)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(theme::text())
                        .child(SharedString::from(label)),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(meta_color)
                        .child(SharedString::from(meta_text)),
                ),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                this.open_context_menu(ev.position, menu_entries.clone(), cx);
            }),
        )
        .on_click(cx.listener(move |this, _ev, _window, cx| {
            this.open_project_entry(project_id, cx);
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossh_session::workspace::{
        PaneId, PaneNodeSnapshot, PaneStatus, PaneStatusReason, ProjectId, TabId, TabSnapshot,
        TermSize,
    };

    /// 构造最小项目快照：只关心 id/root/名称与 tab 列表。
    fn fixture_project(id: u64, root: &str) -> ProjectSnapshot {
        ProjectSnapshot {
            id: ProjectId(id),
            root: PathBuf::from(root),
            name: None,
            available: true,
            active_tab: None,
            tabs: Vec::new(),
        }
    }

    /// 最近项目动作 id 列表（保持插入顺序）。
    fn recent_actions(entries: &[MenuEntry<ShellMenuAction>]) -> Vec<(String, u64)> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) if item.id.starts_with("rail-open-project-") => {
                    match &item.action {
                        ShellMenuAction::OpenProjectEntry(id) => Some((item.id.clone(), *id)),
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rail_recent_entries_use_open_semantics() {
        let projects = vec![fixture_project(1, "/tmp/a"), fixture_project(2, "/tmp/b")];
        let entries = rail_add_menu_entries(&projects);
        // 最近项目走打开语义：激活＋空则补 tab。
        assert_eq!(
            recent_actions(&entries),
            vec![
                ("rail-open-project-1".to_string(), 1),
                ("rail-open-project-2".to_string(), 2),
            ]
        );
    }

    #[test]
    fn rail_without_projects_has_no_recent_entries() {
        let entries = rail_add_menu_entries(&[]);
        assert!(recent_actions(&entries).is_empty());
    }

    #[test]
    fn project_row_switch_stays_activate_only() {
        let project = fixture_project(7, "/tmp/c");
        let entries = project_row_menu_entries(&project, false, PathBuf::from("/tmp/c"));
        let switch = entries.iter().find_map(|entry| match entry {
            MenuEntry::Item(item) if item.id == "activate-project" => Some(&item.action),
            _ => None,
        });
        // 行内“切换”保持裸激活语义：只切换，不补 tab。
        assert!(matches!(switch, Some(ShellMenuAction::ActivateProject(7))));
    }

    fn attention_pane(id: u64, state: Option<ProgramState>, has_unread: bool) -> PaneSnapshot {
        PaneSnapshot {
            id: PaneId(id),
            cwd: PathBuf::from("/tmp"),
            size: TermSize::default(),
            session: None,
            cwd_available: true,
            status: PaneStatus::Dormant {
                reason: PaneStatusReason::NotStarted,
            },
            program_status: state.map(|state| crossh_terminal::ProgramStatus {
                state,
                app: None,
                msg: None,
                progress: None,
                id: None,
                kind: None,
                title: None,
                source: crossh_terminal::ProgramSource::Osc7501,
            }),
            has_unread,
        }
    }

    fn attention_project(id: u64, available: bool, panes: Vec<PaneSnapshot>) -> ProjectSnapshot {
        ProjectSnapshot {
            id: ProjectId(id),
            root: PathBuf::from("/tmp/proj"),
            name: None,
            available,
            active_tab: None,
            tabs: panes
                .into_iter()
                .enumerate()
                .map(|(index, pane)| TabSnapshot {
                    id: TabId(100 + index as u64),
                    title: None,
                    default_command: None,
                    active_pane: Some(pane.id),
                    layout: PaneNodeSnapshot::Leaf(pane),
                })
                .collect(),
        }
    }

    #[test]
    fn project_attention_uses_worst_state_precedence() {
        let project = attention_project(
            1,
            true,
            vec![
                attention_pane(1, Some(ProgramState::Working), false),
                attention_pane(2, None, true),
                attention_pane(3, Some(ProgramState::Blocked), false),
            ],
        );
        assert_eq!(project_attention(&project), Some(ProjectAttention::Blocked));

        let mut with_error = attention_project(
            1,
            true,
            vec![attention_pane(4, Some(ProgramState::Error), false)],
        );
        with_error.tabs.extend(project.tabs.clone());
        assert_eq!(
            project_attention(&with_error),
            Some(ProjectAttention::Error)
        );

        let unread = attention_project(1, true, vec![attention_pane(5, None, true)]);
        assert_eq!(project_attention(&unread), Some(ProjectAttention::Unread));
        assert!(ProjectAttention::Unread.needs_attention());
        assert!(!ProjectAttention::Working.needs_attention());
        assert!(!attention_pane(6, None, false).has_unread);
        assert_eq!(project_attention(&attention_project(1, true, vec![])), None);
    }

    #[test]
    fn project_attention_dot_color_covers_unavailable_and_levels() {
        let unavailable = attention_project(1, false, vec![]);
        assert_eq!(
            project_attention_dot_color(&unavailable, None),
            Some(theme::danger())
        );
        for (state, color) in [
            (ProgramState::Error, theme::danger()),
            (ProgramState::Blocked, theme::warning()),
            (ProgramState::Working, theme::accent()),
        ] {
            let project = attention_project(1, true, vec![attention_pane(1, Some(state), false)]);
            assert_eq!(
                project_attention_dot_color(&project, project_attention(&project)),
                Some(color)
            );
        }
        let unread = attention_project(1, true, vec![attention_pane(1, None, true)]);
        assert_eq!(
            project_attention_dot_color(&unread, Some(ProjectAttention::Unread)),
            Some(theme::warning())
        );
        assert_eq!(
            ProjectAttention::Blocked.label(),
            program_state_label(ProgramState::Blocked)
        );
        assert!(!ProjectAttention::Unread.label().is_empty());
        let quiet = attention_project(1, true, vec![attention_pane(1, None, false)]);
        assert_eq!(project_attention_dot_color(&quiet, None), None);
    }

    #[test]
    fn rail_keeps_only_live_projects_and_the_active_one() {
        let live = attention_project(
            1,
            true,
            vec![PaneSnapshot {
                status: PaneStatus::Live,
                ..attention_pane(1, None, false)
            }],
        );
        // 休眠（无会话）项目：只在它是活跃项目时留在 rail，否则由 “+” 菜单承载。
        let dormant = attention_project(2, true, vec![attention_pane(2, None, false)]);
        assert!(rail_shows_project(&live, Some(ProjectId(2))));
        assert!(rail_shows_project(&dormant, Some(ProjectId(2))));
        assert!(!rail_shows_project(&dormant, Some(ProjectId(1))));
        assert!(!rail_shows_project(&dormant, None));
    }
}
