//! 应用外壳：项目侧栏 + tab 条 + daemon 工作区 + 终端视图。
//!
//! 布局归 daemon 所有：外壳只读快照、把用户操作翻译成 `WorkspaceOp`，
//! 并按 `PaneId` 持有终端视图。渲染与连接的拆分见兄弟模块。

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyBinding,
    KeyDownEvent, ParentElement, PathPromptOptions, Pixels, Point, Render, Styled, Subscription,
    Task, TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, px, size,
};

use crate::features::settings::{self, SettingsSnapshot};
use crate::features::updates::{UpdateController, UpdateNotice, UpdateSettings};
use crate::features::workspace::command_palette::CommandPaletteState;
use crate::features::workspace::modal_editor::{DefaultCommandEditor, RenameEditor};
use crate::features::workspace::registry::WorkspaceState;
use crate::features::workspace::settings::WorkspaceSettings;
use crate::features::workspace::sidebar::{render_sidebar, render_sidebar_rail};
use crate::features::workspace::toaster::{ToastNotice, ToastTone};
use crate::features::workspace::view::{
    render_default_command_editor, render_main, render_rename_editor, render_workspace_status_bar,
};
use crossh_core::editor_launcher;
/// 工作区侧栏/状态栏复用 core 的同步操作类型（唯一定义见 `crossh_core::git`），
/// `view.rs` 经本模块路径引用，保持调用点不动。
pub(crate) use crossh_core::git::GitSyncOperation;
use crossh_core::i18n::{self, LanguagePreference};
use crossh_core::system_stats::{SystemMonitorState, SystemSampler};
use crossh_core::text_editing::{EditingKeystroke, TextEditingState, handle_text_editing_key};
use crossh_session::DataTarget;
use crossh_session::port_forward::ForwardPlan;
use crossh_session::remote::PortForwardRule;
use crossh_session::workspace::{OpErrorKind, PaneId, ProjectId, TabId, WorkspaceOp};
use crossh_shortcuts::global as shortcuts;
use crossh_terminal::TerminalSettings;
use crossh_terminal_view::{TerminalItem as _, TerminalView};
use crossh_ui::context_menu::ShellMenuAction;
use crossh_ui::theme;
use crossh_ui_component::context_menu::{ContextMenuState, MenuEntry, render_context_menu};
use crossh_ui_component::{TextPointerEvent, TextPointerPhase};

use super::git_cache::{GitStatusCache, GitStatusKey};
use super::local_paths::{current_local_cwd, normalize_local_cwd};

mod compose;
#[cfg(any(target_os = "macos", windows))]
#[path = "link_preview.rs"]
pub(crate) mod link_preview;
#[cfg(not(any(target_os = "macos", windows)))]
#[path = "link_preview_unsupported.rs"]
pub(crate) mod link_preview;
mod notifications;
pub(crate) mod port_forward;
mod quit;
pub(crate) mod scratch;
mod settings_actions;
mod shell_input;
mod shell_render;
mod split;
mod tabs;
mod update_indicator;
mod workspace_connection;
pub(crate) mod workspaces;
pub(crate) use workspaces::WorkspaceKey;

actions!(
    shell,
    [
        CycleNextTab,
        CyclePrevTab,
        SwitchToTab1,
        SwitchToTab2,
        SwitchToTab3,
        SwitchToTab4,
        SwitchToTab5,
        SwitchToTab6,
        SwitchToTab7,
        SwitchToTab8,
        SwitchToTab9,
        SplitTerminalHorizontal,
        SplitTerminalVertical,
        CloseFocusedPane,
        FocusSplitLeft,
        FocusSplitRight,
        FocusSplitUp,
        FocusSplitDown,
        ResizeSplitLeft,
        ResizeSplitRight,
        ResizeSplitUp,
        ResizeSplitDown,
    ]
);

/// 注册声明式快捷键：chord 与平台标签统一由 `crossh-shortcuts` 提供。
pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(
            shortcuts::CYCLE_NEXT_TAB.chord(),
            CycleNextTab,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::CYCLE_PREV_TAB.chord(),
            CyclePrevTab,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_1.chord(),
            SwitchToTab1,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_2.chord(),
            SwitchToTab2,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_3.chord(),
            SwitchToTab3,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_4.chord(),
            SwitchToTab4,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_5.chord(),
            SwitchToTab5,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_6.chord(),
            SwitchToTab6,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_7.chord(),
            SwitchToTab7,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_8.chord(),
            SwitchToTab8,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SWITCH_TAB_9.chord(),
            SwitchToTab9,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::TOGGLE_SIDEBAR.chord(),
            crate::ToggleHostSidebar,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SPLIT_HORIZONTAL.chord(),
            SplitTerminalHorizontal,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::SPLIT_VERTICAL.chord(),
            SplitTerminalVertical,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::CLOSE_PANE.chord(),
            CloseFocusedPane,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::FOCUS_SPLIT_LEFT.chord(),
            FocusSplitLeft,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::FOCUS_SPLIT_RIGHT.chord(),
            FocusSplitRight,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::FOCUS_SPLIT_UP.chord(),
            FocusSplitUp,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::FOCUS_SPLIT_DOWN.chord(),
            FocusSplitDown,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::RESIZE_SPLIT_LEFT.chord(),
            ResizeSplitLeft,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::RESIZE_SPLIT_RIGHT.chord(),
            ResizeSplitRight,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::RESIZE_SPLIT_UP.chord(),
            ResizeSplitUp,
            Some("AppShell"),
        ),
        KeyBinding::new(
            shortcuts::RESIZE_SPLIT_DOWN.chord(),
            ResizeSplitDown,
            Some("AppShell"),
        ),
    ]);
}

/// ponytail: 15s 足够——每次 tick 都要 fork 一次 git 子进程，5s 太密是 idle CPU 主来源之一。
const GIT_STATUS_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
/// 后台 fetch 节拍：15s 轮询 × 20 = 约 5min fetch 一次，更新 behind 计数。
const GIT_FETCH_EVERY_TICKS: u64 = 20;
/// 聚焦刷新合并窗口：窗口来回切换只刷一次 `RefreshAvailability`，消除 `is_dir` stat 风暴。
pub(crate) const AVAILABILITY_REFRESH_THROTTLE: Duration = Duration::from_secs(2);

/// 纯逻辑：上次刷新是否已超出合并窗口。`None`（首次聚焦）直接放行；
/// 边界取 `>=`：恰好 2s 即放行，避免浮点/调度抖动把临界聚焦再压一个窗口。
/// 供单测锁定节流边界（见 `should_refresh_availability_*`）。
pub(crate) fn should_refresh_availability(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    last.is_none_or(|last| now.duration_since(last) >= AVAILABILITY_REFRESH_THROTTLE)
}

/// 侧栏展开时主区至少保留的宽度：最小窗口（700px，见 `open_main_window`）下，
/// 360px 的侧栏上限会把主区压到 340px——不足双分屏最小宽度（160×2+手柄，
/// 见 `view.rs` 的 `terminal_split_available`），故取 360（双分屏下限 + 余量）。
const SIDEBAR_MAIN_MIN_WIDTH: f32 = 360.;

/// 视口约束后的侧栏最大宽度：保证主区不低于 [`SIDEBAR_MAIN_MIN_WIDTH`]；
/// 视口极小时无法两全时保侧栏最小宽度（216）不破其下限契约。
pub(crate) fn effective_sidebar_max_width(viewport_width: f32) -> f32 {
    crossh_ui_component::clamp_panel_width(
        viewport_width - SIDEBAR_MAIN_MIN_WIDTH,
        theme::SIDEBAR_MIN_WIDTH,
        theme::SIDEBAR_MAX_WIDTH,
    )
}

/// 实际生效的侧栏宽度：先按 216–360 钳制存储值，再按视口上限收紧。
/// 存储值（拖拽结果）不回写，放大窗口后自动恢复。
pub(crate) fn effective_sidebar_width(stored: f32, viewport_width: f32) -> f32 {
    let clamped = crossh_ui_component::clamp_panel_width(
        stored,
        theme::SIDEBAR_MIN_WIDTH,
        theme::SIDEBAR_MAX_WIDTH,
    );
    clamped.min(effective_sidebar_max_width(viewport_width))
}

/// 状态栏 Git 同步操作的一次进行/错误状态；按 pane 独立记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitSyncState {
    pub operation: GitSyncOperation,
    pub running: bool,
    pub error: Option<String>,
}

pub struct AppShell {
    pub(crate) workspace: WorkspaceState,
    pub(crate) status: Option<String>,
    /// 侧栏搜索状态；与 Git/Note 筛选条同一编辑语义。
    pub(crate) search_query: TextEditingState,
    pub(crate) search_focus: FocusHandle,
    /// 应用外壳根焦点。
    pub(crate) shell_focus: FocusHandle,
    /// 每个窗口实例各自认领一次根焦点（模态期间焦点短暂为 None 不抢回）。
    shell_focus_claimed: bool,
    /// 原生项目目录选择器任务。
    _project_picker: Option<Task<()>>,
    pub(crate) language_preference: LanguagePreference,
    pub(crate) context_menu: Option<ContextMenuState<ShellMenuAction>>,
    pub(crate) terminal_settings: TerminalSettings,
    pub(crate) update_settings: UpdateSettings,
    pub(crate) updates: Entity<UpdateController>,
    update_notice: UpdateNotice,
    _updates_subscription: Subscription,
    pub(crate) workspace_settings: WorkspaceSettings,
    pub(crate) sidebar_width: Rc<Cell<f32>>,
    pub(crate) sidebar_dragging: Rc<Cell<bool>>,
    pub(crate) sidebar_scroll: gpui::ScrollHandle,
    pub(crate) sidebar_rail_scroll: gpui::ScrollHandle,
    pub(crate) tab_scroll: gpui::ScrollHandle,
    pub(crate) rename_editor: Option<RenameEditor>,
    pub(crate) default_command_editor: Option<DefaultCommandEditor>,
    pub(crate) command_palette: Option<CommandPaletteState>,
    pub(crate) compose_focus: FocusHandle,
    pub(crate) compose_scroll: gpui::ScrollHandle,
    _git_status_refresh_task: Option<Task<()>>,
    _git_cache_subscription: Option<Subscription>,
    /// 最近一次状态栏 Git 同步操作的进行/错误状态，按 pane 独立记录。
    pub(crate) git_sync: BTreeMap<PaneId, GitSyncState>,
    git_fetching: HashSet<PaneId>,
    pub(crate) system_monitor: SystemMonitorState,
    system_sampler: Option<SystemSampler>,
    _system_monitor_task: Option<Task<()>>,
    pub(crate) scratch_visible: bool,
    pub(crate) scratch_terminal: Option<Entity<TerminalView>>,
    /// 当前临时终端所属目标身份（本地或远端绑定名+指纹）。
    scratch_target: Option<DataTarget>,
    pub(crate) scratch_height: Rc<Cell<f32>>,
    pub(crate) scratch_dragging: Rc<Cell<bool>>,
    scratch_subscription: Option<Subscription>,
    pub(crate) link_preview: Option<link_preview::LinkPreview>,
    pub(crate) link_preview_visible: bool,
    /// Inbox 悬浮层开关与按需拉取任务（任务取消由 drop 完成）。
    pub(crate) inbox_visible: bool,
    pub(crate) inbox_task: Option<Task<()>>,
    pub(crate) inbox_scroll: gpui::ScrollHandle,
    /// 窗口级 focus：程序状态通知只在窗口失焦时打扰。
    pub(crate) window_active: bool,
    shutdown_in_progress: bool,
    pub(crate) tab_close_confirmation_open: bool,
    /// 安装更新确认框是否已打开（防重复弹）。
    pub(crate) update_install_confirmation_open: bool,
    /// 上次设置落盘是否失败：失败连发只弹一次 Error，成功后复位。
    settings_save_failed: bool,
    /// 本会话已提示过「有新版本」的版本号，按版本去重。
    update_available_notified: Option<String>,
    /// 多 daemon 工作区槽位：本机固定下标 0，其余为远端绑定。
    pub(crate) workspaces: Vec<workspaces::WorkspaceSlot>,
    pub(crate) active_workspace: usize,
    /// 首次 attach 成功后才允许写 settings（旧设置迁移由 daemon 负责）。
    workspace_ready: bool,
    _activation_subscription: Option<Subscription>,
    /// 聚焦刷新的上次发送时刻：2s 内重复聚焦合并，消除 `is_dir` stat 风暴。
    last_availability_refresh: Option<std::time::Instant>,
    /// 聚焦触发 git status 刷新的上次时刻：复用 2s 合并窗口，避免来回切换 fork 风暴。
    last_git_status_activation_refresh: Option<std::time::Instant>,
    /// 空状态「显示全部」展开位；只影响最近项目列表的渲染上限。
    pub(crate) empty_state_show_all: bool,
    /// 当前是否接入远端 daemon：跳过本地路径校验并隐藏纯本地能力。
    pub(crate) remote_mode: bool,
    /// 远端端口转发：监督器计划通道、后台任务与当前任务/状态表。
    forward_plan_tx: Option<tokio::sync::mpsc::UnboundedSender<ForwardPlan>>,
    _forward_supervisor_task: Option<tokio::task::JoinHandle<()>>,
    _forward_event_task: Option<Task<()>>,
    forward_next_id: u64,
    forward_jobs: Vec<port_forward::ForwardJobSpec>,
    pub(crate) port_forward_status:
        BTreeMap<(String, PortForwardRule), port_forward::PortForwardStatus>,
}

impl AppShell {
    /// 主区可用尺寸：渲染与命令能力判断共用，避免按整窗或重复公式估算。
    pub(crate) fn available_main_size(&self, window: &Window) -> (Pixels, Pixels) {
        let viewport = window.viewport_size();
        let sidebar_width = if self.workspace_settings.show_host_sidebar {
            effective_sidebar_width(self.sidebar_width.get(), viewport.width.as_f32())
        } else {
            theme::SIDEBAR_RAIL_WIDTH
        };
        let width =
            crossh_ui_component::panel_available_main_width(viewport.width, sidebar_width, 0.);
        let height = crossh_ui_component::panel_available_main_height(
            viewport.height,
            theme::TAB_HEIGHT + theme::STATUS_BAR_HEIGHT,
            120.,
        );
        (width, height)
    }

    /// 构造外壳：只读设置，连接 daemon 后由快照驱动布局。
    pub fn new(cx: &mut App) -> Entity<Self> {
        let snapshot = settings::load();
        let language_preference = snapshot.language;
        let terminal_settings = snapshot.terminal;
        TerminalView::apply_zed_settings(&terminal_settings, cx);
        let update_settings = snapshot.updates;
        let workspace_settings = snapshot.workspace;
        let updates = cx.new(|_| UpdateController::new(update_settings.clone()));

        let shell = cx.new(|cx| {
            let updates_subscription = cx.observe(
                &updates,
                |this: &mut Self, _updates, cx: &mut Context<Self>| {
                    this.sync_update_status(cx);
                },
            );
            let (workspaces, active_workspace) = workspaces::initial_workspace_slots();
            let remote_mode = workspaces
                .get(active_workspace)
                .is_some_and(|slot| slot.binding.is_some());
            let forward_runtime = port_forward::spawn_forward_runtime(cx);
            Self {
                workspace: WorkspaceState::new(),
                status: None,
                search_query: TextEditingState::new(String::new()),
                search_focus: cx.focus_handle(),
                shell_focus: cx.focus_handle(),
                shell_focus_claimed: false,
                _project_picker: None,
                language_preference,
                context_menu: None,
                terminal_settings,
                update_settings,
                updates: updates.clone(),
                update_notice: UpdateNotice::default(),
                _updates_subscription: updates_subscription,
                workspace_settings,
                sidebar_width: Rc::new(Cell::new(theme::SIDEBAR_WIDTH)),
                sidebar_dragging: Rc::new(Cell::new(false)),
                sidebar_scroll: gpui::ScrollHandle::new(),
                sidebar_rail_scroll: gpui::ScrollHandle::new(),
                tab_scroll: gpui::ScrollHandle::new(),
                rename_editor: None,
                default_command_editor: None,
                command_palette: None,
                compose_focus: cx.focus_handle(),
                compose_scroll: gpui::ScrollHandle::new(),
                _git_status_refresh_task: None,
                _git_cache_subscription: None,
                git_sync: BTreeMap::new(),
                git_fetching: HashSet::new(),
                system_monitor: SystemMonitorState::new(),
                system_sampler: None,
                _system_monitor_task: None,
                scratch_visible: false,
                scratch_terminal: None,
                scratch_target: None,
                scratch_height: Rc::new(Cell::new(0.)),
                scratch_dragging: Rc::new(Cell::new(false)),
                scratch_subscription: None,
                link_preview: None,
                link_preview_visible: false,
                inbox_visible: false,
                inbox_task: None,
                inbox_scroll: gpui::ScrollHandle::new(),
                window_active: true,
                shutdown_in_progress: false,
                tab_close_confirmation_open: false,
                update_install_confirmation_open: false,
                settings_save_failed: false,
                update_available_notified: None,
                workspaces,
                active_workspace,
                workspace_ready: false,
                _activation_subscription: None,
                last_availability_refresh: None,
                last_git_status_activation_refresh: None,
                empty_state_show_all: false,
                remote_mode,
                forward_plan_tx: forward_runtime.plan_tx,
                _forward_supervisor_task: forward_runtime.supervisor,
                _forward_event_task: forward_runtime.event_task,
                forward_next_id: 1,
                forward_jobs: Vec::new(),
                port_forward_status: BTreeMap::new(),
            }
        });
        updates.update(cx, |updates, cx| updates.start_startup_check(cx));
        shell.update(cx, |shell, cx| {
            shell.start_all_workspace_connections(cx);
            shell.observe_git_cache(cx);
            shell.ensure_git_status_refresh_task(cx);
            shell.reconcile_port_forwards(cx);
        });
        shell
    }

    fn dispatch_shell_menu_action(
        &mut self,
        action: ShellMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ShellMenuAction::ChooseLocalProject => self.choose_project_directory(cx),
            ShellMenuAction::ActivateProject(project_id) => {
                self.send_workspace_op(
                    WorkspaceOp::ActivateProject {
                        project_id: ProjectId(project_id),
                    },
                    cx,
                );
            }
            // 收起 rail 最近项目入口：复用打开语义，保证空项目补 tab。
            ShellMenuAction::OpenProjectEntry(project_id) => {
                self.open_project_entry(ProjectId(project_id), cx);
            }
            ShellMenuAction::ActivateTab(tab_id) => {
                self.activate_tab(TabId(tab_id), cx);
            }
            ShellMenuAction::CreateTab(project_id) => {
                self.create_tab(Some(ProjectId(project_id)), cx);
            }
            ShellMenuAction::CloseTab(tab_id) => {
                self.request_close_tab(TabId(tab_id), window, cx);
            }
            ShellMenuAction::ClosePane(pane_id) => {
                self.request_close_pane(PaneId(pane_id), window, cx);
            }
            ShellMenuAction::CloseOtherTabs { project_id, keep } => {
                self.close_other_tabs(ProjectId(project_id), TabId(keep), cx);
            }
            ShellMenuAction::StopProject(project_id) => {
                self.send_workspace_op(
                    WorkspaceOp::StopProject {
                        project_id: Some(ProjectId(project_id)),
                    },
                    cx,
                );
            }
            ShellMenuAction::ForgetProject(project_id) => {
                self.send_workspace_op(
                    WorkspaceOp::ForgetProject {
                        project_id: Some(ProjectId(project_id)),
                    },
                    cx,
                );
            }
            ShellMenuAction::RenameTab(tab_id) => {
                self.open_rename_tab(TabId(tab_id), window, cx);
            }
            ShellMenuAction::EditDefaultCommand(tab_id) => {
                self.open_default_command_editor(TabId(tab_id), window, cx);
            }
            ShellMenuAction::ReloadDefaultCommand(tab_id) => {
                self.reload_default_command(TabId(tab_id), cx);
            }
            ShellMenuAction::ClearDefaultCommand(tab_id) => {
                self.set_tab_command(TabId(tab_id), None, cx);
            }
            ShellMenuAction::RetryPaneSession(pane_id) => {
                self.ensure_pane_session(PaneId(pane_id), cx);
            }
            ShellMenuAction::AcknowledgeProgramStatus(pane_ids) => {
                for pane_id in pane_ids {
                    self.acknowledge_pane_program_status(PaneId(pane_id), cx);
                }
            }
            ShellMenuAction::CopyText(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
            ShellMenuAction::RevealInFinder(path) => {
                crossh_core::process::reveal_in_finder(&path);
            }
            ShellMenuAction::OpenProjectTerminal(project_id) => {
                let project_id = ProjectId(project_id);
                self.send_workspace_op(WorkspaceOp::ActivateProject { project_id }, cx);
                self.create_tab(Some(project_id), cx);
            }
            ShellMenuAction::SwitchWorkspace(index) => {
                self.switch_workspace(index, cx);
            }
            ShellMenuAction::ManageRemoteWorkspaces => {
                let shell = cx.weak_entity();
                crate::features::settings::open_settings_section(
                    shell,
                    crate::features::settings::SettingsSection::Remote,
                    cx,
                );
            }
        }
        self.close_context_menu(cx);
    }

    fn handle_shell_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Esc 优先级（自上而下）：上下文菜单 > 命令面板（先清查询再关，
        // 见 handle_command_palette_key）> 模态编辑器（各自处理）> 链接预览
        // > scratch 终端。任一浮层打开时吞掉全部按键，不让字符漏进背后的终端；
        // 动作绑定（Cmd+Q 等）在元素监听之前派发，不受 stop_propagation 影响。
        if self.context_menu.is_some() {
            if ev.keystroke.key == "escape" {
                self.close_context_menu(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.command_palette.is_some() {
            self.handle_command_palette_key(ev, window, cx);
            cx.stop_propagation();
            return;
        }
        if self.rename_editor.is_some() || self.default_command_editor.is_some() {
            cx.stop_propagation();
            return;
        }
        if self.inbox_visible {
            if ev.keystroke.key == "escape" {
                self.close_inbox(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.link_preview_visible && ev.keystroke.key == "escape" {
            self.hide_link_preview(cx);
            cx.stop_propagation();
            return;
        }
        if self.scratch_visible && ev.keystroke.key == "escape" {
            self.hide_scratch_terminal(cx);
            cx.stop_propagation();
        }
    }

    fn open_query(&mut self, cx: &mut Context<Self>) {
        let query = self.search_query.value.trim().to_string();
        if query.is_empty() {
            return;
        }

        let query_lower = query.to_ascii_lowercase();
        if matches!(query_lower.as_str(), "project" | "projects" | "项目") {
            self.choose_project_directory(cx);
            return;
        }
        if matches!(query_lower.as_str(), "local" | "本地") {
            self.switch_workspace_by_key(&WorkspaceKey::Local, cx);
            self.open_project_root(current_local_cwd(), cx);
            return;
        }

        if let Some(root) = self.workspace.snapshot.projects.iter().find_map(|project| {
            project
                .root
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains(&query_lower)
                .then(|| project.root.clone())
        }) {
            self.open_project_root(root, cx);
            return;
        }

        self.search_query.clear();
        self.show_toast(
            ToastNotice::new(i18n::text("toast.search_no_match"), ToastTone::Info),
            cx,
        );
    }

    /// 通过原生目录选择器打开/激活项目；实际落点由 daemon 的 `OpenProject` 决定。
    pub(crate) fn choose_project_directory(&mut self, cx: &mut Context<Self>) {
        let paths_receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(i18n::text("project.choose_directory").into()),
        });
        let task = cx.spawn(async move |weak, cx| {
            let Ok(Ok(Some(paths))) = paths_receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = weak.update(cx, |this, cx| {
                this.search_query.clear();
                this.open_project_root(path, cx);
            });
        });
        self._project_picker = Some(task);
    }

    pub(crate) fn handle_search_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &ev.keystroke;
        match ks.key.as_str() {
            "enter" | "return" => self.open_query(cx),
            "escape" => {
                self.search_query.clear();
                cx.notify();
            }
            "tab" => {
                self.search_focus.focus(window, cx);
            }
            _ => {
                let primary = ks.modifiers.control || ks.modifiers.platform;
                let paste_text = if primary && ks.key == "v" {
                    cx.read_from_clipboard()
                        .and_then(|item| item.text().map(|s| s.to_string()))
                } else {
                    None
                };
                let editing_ks = EditingKeystroke {
                    key: ks.key.clone(),
                    key_char: ks.key_char.clone(),
                    control: ks.modifiers.control,
                    platform: ks.modifiers.platform,
                    shift: ks.modifiers.shift,
                };
                let result = handle_text_editing_key(
                    &mut self.search_query,
                    &editing_ks,
                    paste_text.as_deref(),
                );
                if let Some(text) = result.copy_text {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
                if result.handled {
                    cx.notify();
                    cx.stop_propagation();
                }
            }
        }
    }

    /// 侧栏搜索框的鼠标选区：文本不变，只更新光标/选区，无需重跑过滤。
    pub(crate) fn handle_search_pointer(
        &mut self,
        event: &TextPointerEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = match event.phase {
            TextPointerPhase::Down => {
                self.search_query
                    .pointer_down(event.byte_offset, event.extend, event.click_count)
            }
            TextPointerPhase::Drag => self.search_query.pointer_drag(event.byte_offset),
            TextPointerPhase::Up => self.search_query.pointer_up(),
        };
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        entries: Vec<MenuEntry<ShellMenuAction>>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(ContextMenuState { position, entries });
        cx.notify();
    }

    pub(crate) fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn open_project_in_editor(&mut self, directory: &Path, cx: &mut Context<Self>) {
        let path_env = editor_launcher::effective_path();
        self.open_project_in_editor_with_path_env(directory, path_env, cx);
    }

    pub(crate) fn open_project_in_editor_with_path_env(
        &mut self,
        directory: &Path,
        path_env: std::ffi::OsString,
        cx: &mut Context<Self>,
    ) {
        let editor = editor_launcher::resolve_editor(
            self.workspace_settings.editor_command.as_deref(),
            &path_env,
            editor_launcher::executable_exists,
        );
        let Some(binary) = editor else {
            self.show_toast(
                ToastNotice::new(i18n::text("toast.editor_not_found"), ToastTone::Error),
                cx,
            );
            return;
        };
        let mut process = editor_launcher::editor_process_command(&binary, directory);
        if let Err(error) = process.spawn() {
            log::warn!("failed to spawn editor {binary}: {error}");
            self.show_toast(
                ToastNotice::new(i18n::text("toast.editor_spawn_failed"), ToastTone::Error),
                cx,
            );
        }
    }

    /// 聚焦当前活动 pane 的终端；没有视图时回到外壳焦点。
    pub(crate) fn refocus_active_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(pane_id) = self.workspace.focused_pane() else {
            return;
        };
        if let Some(terminal) = self.workspace.pane_view(pane_id).cloned() {
            terminal.request_focus(cx);
        }
    }

    fn pane_cwd(&self, pane_id: PaneId) -> Option<PathBuf> {
        self.workspace.pane(pane_id).map(|pane| pane.cwd.clone())
    }

    /// daemon 快照删 pane 时同步清理外壳侧的 pane 键状态，避免已删 pane 的
    /// 同步/抓取标记泄漏。唯一入口：生产代码只调这里，不直调 `WorkspaceState::retain_panes`。
    pub(crate) fn retain_live_panes(&mut self, live: &BTreeSet<PaneId>) {
        self.workspace.retain_panes(live);
        self.git_sync.retain(|pane_id, _| live.contains(pane_id));
        self.git_fetching.retain(|pane_id| live.contains(pane_id));
    }

    /// 订阅进程级 Git 共享缓存：别的窗口完成同 cwd 的 `inspect` 后扇出到本窗。
    fn observe_git_cache(&mut self, cx: &mut Context<Self>) {
        if self._git_cache_subscription.is_some() {
            return;
        }
        GitStatusCache::ensure(cx);
        self._git_cache_subscription =
            Some(cx.observe_global::<GitStatusCache>(|this, cx| this.apply_git_cache(cx)));
    }

    /// 把共享缓存落到本窗同目标同路径的所有 pane；无变化不 `notify`。
    /// 查询失败保留最近一次成功状态并显示错误。
    fn apply_git_cache(&mut self, cx: &mut Context<Self>) {
        let target = self.active_slot_target();
        let mut changed = false;
        for pane_id in self.workspace.live_panes() {
            let Some(cwd) = self.pane_cwd(pane_id) else {
                continue;
            };
            let path = cwd.to_string_lossy();
            let key = GitStatusCache::key(&target, &path);
            let Some(cached) = GitStatusCache::cached(cx, &key) else {
                continue;
            };
            let status_changed = self.workspace.git_status.get(&pane_id) != cached.status.as_ref();
            let error_changed =
                self.workspace.git_status_error.get(&pane_id) != cached.error.as_ref();
            if status_changed {
                match cached.status.as_ref() {
                    Some(status) => {
                        self.workspace.git_status.insert(pane_id, status.clone());
                    }
                    None => {
                        self.workspace.git_status.remove(&pane_id);
                    }
                }
            }
            if error_changed {
                match cached.error {
                    Some(error) => {
                        self.workspace.git_status_error.insert(pane_id, error);
                    }
                    None => {
                        self.workspace.git_status_error.remove(&pane_id);
                    }
                }
            }
            if status_changed || error_changed {
                self.reconcile_git_sync_error(pane_id);
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn refresh_git_status(&mut self, pane_id: PaneId, clear_stale: bool, cx: &mut Context<Self>) {
        if !self.active_slot_supports_git() {
            return;
        }
        let Some(cwd) = self.pane_cwd(pane_id) else {
            return;
        };
        let target = self.active_slot_target();
        let path = cwd.to_string_lossy().into_owned();
        let key: GitStatusKey = GitStatusCache::key(&target, &path);
        let active = self.active_workspace;
        let Some(backend) = self.slot_git_backend(active) else {
            return;
        };
        // `CwdChanged` 只清本 pane 旧值，不碰共享缓存（其余同仓 pane 仍有效）。
        let status_cleared = clear_stale
            && (self.workspace.git_status.remove(&pane_id).is_some()
                || self.workspace.git_status_error.remove(&pane_id).is_some());
        // 同目标同路径已有在途请求（本窗另一 pane 或别的窗口）：等广播，不再查询。
        if GitStatusCache::is_in_flight(cx, &key) {
            if status_cleared {
                cx.notify();
            }
            return;
        }
        let refresh = self.workspace.git_refresh.entry(pane_id).or_default();
        if !refresh.request() {
            if status_cleared {
                cx.notify();
            }
            return;
        }
        if !GitStatusCache::try_start(cx, key.clone()) {
            // 输掉竞态：撤销本 pane 预占，等赢家的广播。
            if let Some(refresh) = self.workspace.git_refresh.get_mut(&pane_id) {
                refresh.finish();
            }
            if status_cleared {
                cx.notify();
            }
            return;
        }

        let workspace_key = self.active_workspace_key();
        let cwd_for_log = cwd.clone();
        cx.spawn(async move |weak, cx| {
            let started = std::time::Instant::now();
            let path_for_log = cwd_for_log.clone();
            let result = cx
                .background_executor()
                .spawn(async move { backend.status(&path) })
                .await;
            let elapsed = started.elapsed();
            if elapsed > Duration::from_secs(1) {
                log::warn!(
                    "git status inspection for {} took {}ms",
                    path_for_log.display(),
                    elapsed.as_millis()
                );
            }
            let _ = weak.update(cx, |this, cx| {
                // 全局缓存必须无条件完成，切走工作区时也不能遗留 in-flight。
                GitStatusCache::complete(cx, &key, result);
                if this.active_workspace_key() != workspace_key {
                    return;
                }
                let cwd_unchanged =
                    this.pane_cwd(pane_id).as_deref() == Some(cwd_for_log.as_path());
                this.apply_git_cache(cx);
                let refresh_again = this
                    .workspace
                    .git_refresh
                    .get_mut(&pane_id)
                    .is_some_and(|refresh| refresh.finish());
                this.reconcile_git_sync_error(pane_id);
                if refresh_again {
                    this.refresh_git_status(pane_id, !cwd_unchanged, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_git_sync(
        &mut self,
        pane_id: PaneId,
        operation: GitSyncOperation,
        cx: &mut Context<Self>,
    ) {
        if !self.active_slot_supports_git() {
            return;
        }
        let Some(cwd) = self.pane_cwd(pane_id) else {
            return;
        };
        let path = cwd.to_string_lossy().into_owned();
        let active = self.active_workspace;
        let Some(backend) = self.slot_git_backend(active) else {
            return;
        };
        if self
            .git_sync
            .get(&pane_id)
            .is_some_and(|state| state.running)
        {
            return;
        }
        self.git_sync.insert(
            pane_id,
            GitSyncState {
                operation,
                running: true,
                error: None,
            },
        );
        cx.notify();

        let workspace_key = self.active_workspace_key();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.execute_sync(&path, operation) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.active_workspace_key() != workspace_key {
                    return;
                }
                match result {
                    Ok(()) => {
                        this.git_sync.remove(&pane_id);
                        this.show_toast(
                            ToastNotice::new(
                                i18n::text(match operation {
                                    GitSyncOperation::Push => "git.push_success",
                                    GitSyncOperation::Pull => "git.pull_success",
                                }),
                                ToastTone::Success,
                            ),
                            cx,
                        );
                    }
                    Err(error) => {
                        let Some(state) = this.git_sync.get_mut(&pane_id) else {
                            return;
                        };
                        state.running = false;
                        state.error = Some(error.to_string());
                        this.show_toast(
                            ToastNotice::new(
                                i18n::text(match operation {
                                    GitSyncOperation::Push => "git.push_failed",
                                    GitSyncOperation::Pull => "git.pull_failed",
                                }),
                                ToastTone::Error,
                            ),
                            cx,
                        );
                    }
                }
                this.refresh_git_status(pane_id, false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn reconcile_git_sync_error(&mut self, pane_id: PaneId) {
        let Some(state) = self.git_sync.get(&pane_id) else {
            return;
        };
        if state.error.is_none() {
            return;
        }
        let Some(status) = self.workspace.git_status.get(&pane_id) else {
            return;
        };
        let resolved = match state.operation {
            GitSyncOperation::Pull => status.behind == 0,
            GitSyncOperation::Push => status.ahead == 0,
        };
        if resolved {
            self.git_sync.remove(&pane_id);
        }
    }

    fn fetch_then_refresh_git_status(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        if !self.active_slot_supports_git() {
            return;
        }
        let Some(cwd) = self.pane_cwd(pane_id) else {
            return;
        };
        let path = cwd.to_string_lossy().into_owned();
        let active = self.active_workspace;
        let Some(backend) = self.slot_git_backend(active) else {
            return;
        };
        if self
            .git_sync
            .get(&pane_id)
            .is_some_and(|state| state.running)
        {
            self.refresh_git_status(pane_id, false, cx);
            return;
        }
        if !self.git_fetching.insert(pane_id) {
            self.refresh_git_status(pane_id, false, cx);
            return;
        }
        // ponytail: 按 distinct (target, path) 调度（见 refresh_all_panes），同仓一次 fetch 即可。
        let workspace_key = self.active_workspace_key();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.fetch_all_remotes(&path) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.active_workspace_key() != workspace_key {
                    return;
                }
                this.git_fetching.remove(&pane_id);
                if let Err(error) = result {
                    log::debug!("background git fetch failed: {error}");
                }
                this.refresh_git_status(pane_id, false, cx);
            });
        })
        .detach();
    }

    /// 轮询本窗所有存活 pane：按 canonical cwd 去重，同仓多分屏只刷一次；
    /// 跨窗口靠共享缓存的在途合并收敛（tick 相位差可接受）。
    fn refresh_all_panes(&mut self, fetch: bool, cx: &mut Context<Self>) {
        if !self.active_slot_supports_git() {
            return;
        }
        let target = self.active_slot_target();
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for pane_id in self.workspace.live_panes() {
            let Some(cwd) = self.pane_cwd(pane_id) else {
                continue;
            };
            let path = cwd.to_string_lossy().into_owned();
            if seen.insert(GitStatusCache::key(&target, &path)) {
                targets.push(pane_id);
            }
        }
        for pane_id in targets {
            if fetch {
                self.fetch_then_refresh_git_status(pane_id, cx);
            } else {
                self.refresh_git_status(pane_id, false, cx);
            }
        }
    }

    fn ensure_git_status_refresh_task(&mut self, cx: &mut Context<Self>) {
        if self._git_status_refresh_task.is_some() {
            return;
        }

        self._git_status_refresh_task = Some(cx.spawn(async move |weak, cx| {
            let mut tick = 0u64;
            loop {
                cx.background_executor()
                    .timer(GIT_STATUS_REFRESH_INTERVAL)
                    .await;
                tick += 1;

                if weak
                    .update(cx, |this, cx| {
                        this.refresh_all_panes(tick.is_multiple_of(GIT_FETCH_EVERY_TICKS), cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(crate) fn toggle_system_monitor(&mut self, cx: &mut Context<Self>) {
        self.system_monitor.toggle();
        if self.system_monitor.visible {
            self.system_sampler = Some(SystemSampler::new());
            self.start_system_monitor_task(cx);
        } else {
            self.system_sampler = None;
            self._system_monitor_task.take();
        }
        cx.notify();
    }

    fn start_system_monitor_task(&mut self, cx: &mut Context<Self>) {
        self._system_monitor_task.take();
        let expected_generation = self.system_monitor.generation;
        self._system_monitor_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let now = std::time::Instant::now();
                let should_continue = weak
                    .update(cx, |this, cx| {
                        if this.system_monitor.generation != expected_generation
                            || !this.system_monitor.visible
                        {
                            return false;
                        }
                        if let Some(sampler) = this.system_sampler.as_mut() {
                            let snapshot = sampler.sample(now);
                            // ponytail: 快照不变就不 notify，避免每 2s 强制重绘整个 AppShell。
                            if this.system_monitor.snapshot.as_ref() != Some(&snapshot) {
                                this.system_monitor
                                    .apply_snapshot(snapshot, expected_generation);
                                cx.notify();
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !should_continue {
                    break;
                }
            }
        }));
        let now = std::time::Instant::now();
        if let Some(sampler) = self.system_sampler.as_mut() {
            let snapshot = sampler.sample(now);
            let generation = self.system_monitor.generation;
            self.system_monitor.apply_snapshot(snapshot, generation);
        }
    }

    /// 只写设置全局状态与磁盘，不重放终端设置。首次 attach 前不写，避免抢在
    /// daemon 迁移旧设置之前重写文件。
    pub(crate) fn persist_settings(&mut self, cx: &mut Context<Self>) {
        if !self.workspace_ready {
            return;
        }
        let snapshot = SettingsSnapshot {
            language: self.language_preference,
            terminal: self.terminal_settings.clone(),
            updates: self.update_settings.clone(),
            workspace: self.workspace_settings.clone(),
        };
        match settings::save(&snapshot) {
            Ok(()) => self.settings_save_failed = false,
            Err(error) => {
                log::warn!("failed to save settings: {error}");
                // 即时生效的设置落盘失败时 UI 会显示新值、重启后回退：必须让用户看见。
                // 连续失败只弹一次，后续每次改动都弹会刷屏。
                if !self.settings_save_failed {
                    self.settings_save_failed = true;
                    self.show_toast(
                        ToastNotice::new(
                            i18n::text("toast.settings_save_failed"),
                            ToastTone::Error,
                        ),
                        cx,
                    );
                }
            }
        }
    }

    pub(crate) fn quit_for_update(&mut self, cx: &mut Context<Self>) {
        if self.shutdown_in_progress {
            return;
        }
        // 与正常退出同语义：发过 scratch `Close` 则宽限 1.5s 等 daemon 回执。
        let needs_grace = self.begin_shutdown(cx);
        self.quit_now_or_after_grace(cx, needs_grace);
    }

    /// 发送布局操作；断开期间禁用并提示重连状态。
    /// 聚焦 2s 合并：窗口来回切换只刷一次 `RefreshAvailability`，消除 stat 风暴；
    /// daemon 侧 `RefreshAvailability` 不推 revision（`workspace_actor.rs:307-310` 直接回包，
    /// `reply_refresh_availability` 只重发快照；同 revision 快照见 `revision` 不变断言），
    /// 2s 内重复聚焦无布局新信息；运行时字段变化（程序状态/cwd 可用性）仍经快照下发，
    /// 最多延迟一个窗口，不丢信息（最小改动，不做 project_ids 增量）。
    fn maybe_refresh_availability(&mut self, cx: &mut Context<Self>) {
        if !self.workspace.is_connected() {
            return;
        }
        let now = std::time::Instant::now();
        if !should_refresh_availability(self.last_availability_refresh, now) {
            return;
        }
        self.last_availability_refresh = Some(now);
        self.send_workspace_op(WorkspaceOp::RefreshAvailability, cx);
    }

    /// 聚焦触发 git status 刷新：复用 `should_refresh_availability` 的 2s 合并窗口，
    /// 避免来回切换窗口频繁 fork `git status`；刷新走 `refresh_all_panes` 的 cwd 去重与在途合并。
    fn maybe_refresh_git_status_on_activation(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        if !should_refresh_availability(self.last_git_status_activation_refresh, now) {
            return;
        }
        self.last_git_status_activation_refresh = Some(now);
        self.refresh_all_panes(false, cx);
    }

    pub(crate) fn send_workspace_op(&mut self, op: WorkspaceOp, cx: &mut Context<Self>) {
        if !self.workspace.is_connected() {
            self.show_toast(
                ToastNotice::new(i18n::text("workspace.disconnected"), ToastTone::Info),
                cx,
            );
            return;
        }
        let Some(connection) = self.active_connection() else {
            self.show_toast(
                ToastNotice::new(i18n::text("workspace.disconnected"), ToastTone::Info),
                cx,
            );
            return;
        };
        let target_key = self
            .workspaces
            .get(self.active_workspace)
            .map(|slot| slot.key.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        crate::app::bootstrap::runtime().spawn(async move {
            let _ = tx.send(connection.mutate(op, None).await);
        });
        cx.spawn(async move |weak, cx| {
            let Some(result) = rx.recv().await else {
                return;
            };
            let _ = weak.update(cx, |this, cx| {
                this.handle_mutate_result(target_key.clone(), result, cx)
            });
        })
        .detach();
    }

    fn handle_mutate_result(
        &mut self,
        target_key: Option<WorkspaceKey>,
        result: std::io::Result<crossh_session::protocol::WorkspaceMutateReply>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(reply) => {
                if let Some(error) = reply.error {
                    let message = match error.code {
                        OpErrorKind::PaneLimit => i18n::text("tooltip.split_tab_full"),
                        _ => error.message,
                    };
                    self.show_toast(ToastNotice::new(message, ToastTone::Error), cx);
                }
            }
            Err(error) => {
                let message = error.to_string();
                let status = rust_i18n::t!("workspace.connection_failed", error = message.as_str())
                    .to_string();
                if let Some(key) = target_key {
                    self.set_slot_connection_state(
                        &key,
                        crossh_terminal::ConnectionState::Error(message),
                        Some(status),
                        cx,
                    );
                } else {
                    self.workspace.connection = crossh_terminal::ConnectionState::Error(message);
                    self.status = Some(status);
                    cx.notify();
                }
            }
        }
    }
}

/// 打开主窗口。在 main.rs 中调用。
pub fn open_main_window(cx: &mut App) {
    open_main_window_with(cx, |_, _| {});
}

/// 同 [`open_main_window`]；`then` 在新窗口建成后的同一前台任务里、拿到
/// `AppShell` 后调用（设置页等“没窗口要先重建再落地”的请求用它）。
pub fn open_main_window_with(
    cx: &mut App,
    then: impl FnOnce(Entity<AppShell>, &mut App) + 'static,
) {
    let bounds = gpui::Bounds::centered(None, size(px(1100.), px(720.)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("crossh".into()),
                ..Default::default()
            }),
            window_min_size: Some(gpui::Size {
                width: px(700.),
                height: px(420.),
            }),
            app_id: Some("me.xcrong.crossh".into()),
            ..Default::default()
        },
        |window, cx| {
            let shell = AppShell::new(cx);
            let weak = shell.downgrade();
            let notification_weak = shell.downgrade();
            let window_handle = window.window_handle();
            {
                let opener_shell = weak.clone();
                crossh_terminal_view::set_link_opener(
                    crossh_terminal_view::LinkOpener(std::rc::Rc::new(move |url, cx| {
                        window_handle
                            .update(cx, |_, window, cx| {
                                opener_shell
                                    .update(cx, |shell, cx| {
                                        if shell.remote_mode {
                                            return false;
                                        }
                                        shell.open_link_preview(url, window, cx)
                                    })
                                    .unwrap_or(false)
                            })
                            .unwrap_or(false)
                    })),
                    cx,
                );
            }
            cx.on_system_notification_response(move |response, cx| {
                let handled = notification_weak
                    .update(cx, |shell, cx| {
                        shell.handle_system_notification_response(response, cx)
                    })
                    .unwrap_or(false);
                if handled {
                    let _ = window_handle.update(cx, |_, window, _| window.activate_window());
                }
            });
            let activation = shell.update(cx, |_shell, cx| {
                cx.observe_window_activation(window, move |shell, window, cx| {
                    shell.window_active = window.is_window_active();
                    shell.maybe_refresh_availability(cx);
                    shell.maybe_refresh_git_status_on_activation(cx);
                    cx.notify();
                })
            });
            shell.update(cx, |shell, _| {
                shell._activation_subscription = Some(activation);
            });
            window.on_window_should_close(cx, move |_window, cx| {
                weak.update(cx, |shell, cx| shell.should_close_window(cx))
                    .unwrap_or(true)
            });
            shell
        },
    );
    cx.spawn(async move |cx| {
        let window = match opening.await {
            Ok(window) => window,
            Err(error) => {
                // 无显示或系统资源不足时 open_window 会失败：启动路径不应 panic。
                log::error!("打开主窗口失败: {error}");
                return;
            }
        };
        cx.update(|cx| {
            cx.activate(true);
            let _ = window.update(cx, |_, window, _| window.activate_window());
            if let Ok(shell) = window.entity(cx) {
                then(shell, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod availability_tests {
    use super::*;

    #[test]
    fn should_refresh_availability_first_focus_passes() {
        // 首次聚焦无上次时刻，直接放行。
        let now = std::time::Instant::now();
        assert!(should_refresh_availability(None, now));
    }

    #[test]
    fn should_refresh_availability_throttles_within_window() {
        // 窗口内重复聚焦合并：2s 未满不刷，恰好 2s 与超窗放行。
        let base = std::time::Instant::now();
        assert!(!should_refresh_availability(
            Some(base),
            base + Duration::from_millis(1999)
        ));
        assert!(should_refresh_availability(
            Some(base),
            base + AVAILABILITY_REFRESH_THROTTLE
        ));
        assert!(should_refresh_availability(
            Some(base),
            base + AVAILABILITY_REFRESH_THROTTLE + Duration::from_millis(1)
        ));
    }
}

#[cfg(test)]
mod sidebar_width_tests {
    use super::*;

    #[test]
    fn effective_sidebar_width_respects_viewport_at_minimum_window() {
        // 最小窗口 700px：存储上限 360 必须收紧到 340，主区保住 360。
        assert_eq!(
            effective_sidebar_max_width(700.),
            700. - SIDEBAR_MAIN_MIN_WIDTH
        );
        assert_eq!(
            effective_sidebar_width(theme::SIDEBAR_MAX_WIDTH, 700.),
            340.
        );
        assert_eq!(
            700. - effective_sidebar_width(theme::SIDEBAR_MAX_WIDTH, 700.),
            SIDEBAR_MAIN_MIN_WIDTH
        );
        // 存储值在上限内且窗口足够宽时不收紧（标准窗口行为不变）。
        assert_eq!(effective_sidebar_width(300., 1400.), 300.);
        assert_eq!(
            effective_sidebar_width(theme::SIDEBAR_MAX_WIDTH, 1400.),
            360.
        );
        // 恰在断点：视口 = 上限 + 主区最小值时恰好放行上限。
        assert_eq!(
            effective_sidebar_width(
                theme::SIDEBAR_MAX_WIDTH,
                theme::SIDEBAR_MAX_WIDTH + SIDEBAR_MAIN_MIN_WIDTH
            ),
            theme::SIDEBAR_MAX_WIDTH
        );
    }

    #[test]
    fn effective_sidebar_width_keeps_minimum_and_clamps_stored() {
        // 存储下限仍生效；极窄视口保 216 下限不破契约；NaN 回落下限。
        assert_eq!(effective_sidebar_width(0., 1400.), theme::SIDEBAR_MIN_WIDTH);
        assert_eq!(
            effective_sidebar_width(360., 400.),
            theme::SIDEBAR_MIN_WIDTH
        );
        assert_eq!(
            effective_sidebar_width(f32::NAN, 1400.),
            theme::SIDEBAR_MIN_WIDTH
        );
        assert_eq!(
            effective_sidebar_width(500., 1400.),
            theme::SIDEBAR_MAX_WIDTH
        );
    }
}
