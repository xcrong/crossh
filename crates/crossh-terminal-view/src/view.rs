//! Crossh's thin host for the Zed terminal-view foundation.
//!
//! The terminal emulator, PTY lifecycle, resize protocol, mouse handling,
//! selection, IME, scrolling, and painting are owned by Zed's terminal crate
//! plus the local terminal element fork. This module only supplies the host
//! entity and focus/event wiring for the workspace.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    Action, AnyElement, App, AppContext, Bounds, ClipboardEntry, Context, Div, Entity, EntityId,
    EventEmitter, FocusHandle, Hsla, InteractiveElement, IntoElement, KeyDownEvent, Keystroke,
    MouseButton, ParentElement, Pixels, Render, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Subscription, SystemNotification, SystemNotificationResponse, Task, Window, div, point,
    px, size,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use terminal as zed_terminal;
use terminal::shell::Shell;
use terminal::terminal_settings::CursorShape;
use terminal::theme::CrosshTheme;

use crossh_session::workspace::TermSize;
use crossh_ui::{icons, theme};

use crate::daemon_link::{DaemonLink, LinkCmd, LinkMode, LinkTarget, UiMsg};
use crate::text;
use crossh_core::terminal::{
    ShellCommandMarker, ShellPromptMarker, command_marker_from_title, local_terminal_tab_title,
    local_terminal_title, prompt_marker_from_title, strip_shell_host_prefix,
};
use crossh_terminal::{
    ConnectionState, ProgramState, ProgramStatus, TerminalEvent, TerminalSettings,
};

#[path = "zed_view/terminal_element.rs"]
mod terminal_element;
use terminal_element::TerminalElement;

/// Sends the specified text directly to the terminal.
///
/// Mirrors Zed's `terminal::SendText` action, which its default keymap uses
/// for word-wise navigation and word deletion (e.g. `alt-left` sends `\x1bb`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Action)]
#[action(namespace = terminal)]
pub struct SendText(pub String);

/// Sends a keystroke sequence to the terminal.
///
/// Mirrors Zed's `terminal::SendKeystroke` action used by its default keymap
/// for line editing conveniences (e.g. `cmd-backspace` sends `ctrl-u`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Action)]
#[action(namespace = terminal)]
pub struct SendKeystroke(pub String);

const INITIAL_COLUMNS: usize = 100;
const INITIAL_ROWS: usize = 30;
const DEFAULT_CELL_WIDTH: f32 = 8.0;
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);
/// Minimum gap between audible bells from the same terminal. `bell_pending`
/// already coalesces BELs within a frame; this drops machine-gun `\x07`
/// floods across frames.
const BELL_SOUND_MIN_INTERVAL: Duration = Duration::from_secs(2);
/// Minimum gap between notification cards from the same terminal. Linux
/// neither replaces nor dismisses them, so each post is another card in
/// the shade without this.
const BELL_NOTIFICATION_MIN_INTERVAL: Duration = Duration::from_secs(10);
const TERMINAL_NOTIFICATION_TAG_PREFIX: &str = "crossh-terminal";

fn terminal_notification_tag(entity_id: EntityId) -> String {
    format!("{TERMINAL_NOTIFICATION_TAG_PREFIX}-{entity_id}-bell")
}

fn terminal_notification_tag_matches(entity_id: EntityId, tag: &str) -> bool {
    tag == terminal_notification_tag(entity_id)
}

fn bell_interval_elapsed(last: Option<Instant>, now: Instant, interval: Duration) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last) >= interval,
    }
}

fn should_show_terminal_notification(enabled: bool, focused: bool) -> bool {
    enabled && !focused
}

fn terminal_bounds_for_grid(
    columns: usize,
    rows: usize,
    cell_width: Pixels,
    line_height: Pixels,
) -> zed_terminal::TerminalBounds {
    zed_terminal::TerminalBounds::new(
        line_height.max(px(1.)),
        cell_width.max(px(1.)),
        Bounds {
            origin: point(px(0.), px(0.)),
            size: size(
                cell_width.max(px(1.)) * columns as f32,
                line_height.max(px(1.)) * rows as f32,
            ),
        },
    )
}

/// 右键应复制（true）还是粘贴（false）：仅当存在非空选中文本时复制。
fn has_copyable_selection(has_selection: bool, selection_text: Option<&str>) -> bool {
    has_selection && selection_text.is_some_and(|text| !text.is_empty())
}

fn shell_lifecycle_markers(
    event: &zed_terminal::Event,
    breadcrumb: &str,
) -> (Option<ShellCommandMarker>, Option<ShellPromptMarker>) {
    if !matches!(event, zed_terminal::Event::BreadcrumbsChanged) {
        return (None, None);
    }

    (
        command_marker_from_title(breadcrumb),
        prompt_marker_from_title(breadcrumb),
    )
}

/// 前台命令在 tab 显示用的候选上限（字符数）。
const MAX_RUNNING_COMMAND_LEN: usize = 32;

/// 从 shell marker 的完整命令里提取 tab 候选：取首词、去引号、截 32 字符。
/// 空命令返回 `None`，调用方回落到 cwd。
fn extract_running_command(command: &str) -> Option<String> {
    let token = command.split_whitespace().next()?;
    let token = token.trim_matches(|c| c == '\'' || c == '"' || c == '`');
    if token.is_empty() {
        return None;
    }
    if token.chars().count() > MAX_RUNNING_COMMAND_LEN {
        Some(token.chars().take(MAX_RUNNING_COMMAND_LEN).collect())
    } else {
        Some(token.to_owned())
    }
}

/// `CommandStarted` 存首词；空命令保持 `None` 以便回落 cwd。
fn store_running_command(slot: &mut Option<String>, raw_command: &str) {
    *slot = extract_running_command(raw_command);
}

/// `CommandFinished` / `PromptReached` 清空，退出回 cwd。
fn clear_running_command(slot: &mut Option<String>) {
    *slot = None;
}

fn open_navigation_target(
    target: &zed_terminal::MaybeNavigationTarget,
    kind: zed_terminal::LinkOpenKind,
    cx: &mut App,
) {
    if let zed_terminal::MaybeNavigationTarget::Url(url) = target {
        match kind {
            // 生态惯例：cmd/ctrl+点击直达外部浏览器，不经应用层拦截。
            zed_terminal::LinkOpenKind::External => cx.open_url(url),
            // shift+点击走应用层：mac/Win 进内置预览，Linux/非 http(s) 回退外部。
            zed_terminal::LinkOpenKind::Preview => crate::link_opener::open_link(url, cx),
        }
    }
}

impl EventEmitter<TerminalEvent> for TerminalView {}

pub struct TerminalView {
    /// The display-only entity is replaced by the PTY-backed entity once the
    /// Zed builder finishes. The element reads this field directly.
    pub(crate) zed_terminal: Entity<zed_terminal::Terminal>,
    blink_task: Option<Task<()>>,
    terminal_subscription: Option<Subscription>,
    focus: FocusHandle,
    focus_in_subscription: Option<Subscription>,
    focus_out_subscription: Option<Subscription>,
    focused_once: bool,
    focused: bool,
    cursor_blink_on: bool,
    cursor_blink_pause_until: Instant,
    blinking_terminal_enabled: bool,
    cursor_shape: CursorShape,
    pub state: ConnectionState,
    pub cwd: Option<String>,
    title: Option<String>,
    /// shell marker 上报的前台命令首词（`CommandStarted` 存、`PromptReached` 清）。
    /// 终端标题 OSC0 被 marker 通道占用时，tab 回落到它而不是旧 cwd。
    current_command: Option<String>,
    /// 最近一次 OSC 7501 报告的状态，随 `ProgramStatusChanged` 事件同步。
    program_status: Option<ProgramStatus>,
    ime_marked_text: String,
    /// Set when the terminal emitted a bell since the last frame; consumed by
    /// the renderer so the system bell fires exactly once per scheduled ring.
    bell_pending: bool,
    /// Last time an audible bell was scheduled; BELs within
    /// `BELL_SOUND_MIN_INTERVAL` are dropped.
    last_bell_ring: Option<Instant>,
    /// Whether the current right-button press was forwarded to the PTY.
    right_mouse_down: bool,
    notifications_enabled: bool,
    /// Last time a bell notification card was posted; cards within
    /// `BELL_NOTIFICATION_MIN_INTERVAL` are dropped.
    last_bell_notification: Option<Instant>,
    /// daemon 接入链路（`None` = 未建立/已结束）。
    daemon_link: Option<DaemonLink>,
    /// 是否持有输入权（`false` 显示只读标记；旧 daemon 下不上报尺寸）。
    has_input_rights: bool,
    /// 已上报的目标尺寸（去重避免每帧 Resize）。
    last_reported_size: Option<(u16, u16)>,
    /// 双方协商 `smallest-size-v1`：按 daemon 权威几何渲染，observer 也上报目标尺寸。
    fit_smallest: bool,
    /// daemon 下发的会话权威几何（`fit_smallest` 时有效）。
    authoritative_size: Option<TermSize>,
}

impl TerminalView {
    /// Apply the small Crossh settings surface to the forked terminal settings.
    ///
    /// The renderer reads the global `terminal::terminal_settings::TerminalSettings`
    /// exactly as Zed's TerminalElement did, so there is one font / scrollback
    /// configuration path.
    pub fn apply_zed_settings(settings: &TerminalSettings, cx: &mut App) {
        let zed_settings = terminal::terminal_settings::TerminalSettings::from_crossh(settings);
        cx.set_global(zed_settings);
    }

    /// 新建 daemon 会话并接入（替代本地 spawn PTY）。
    pub fn from_daemon_create(
        cwd: PathBuf,
        settings: TerminalSettings,
        cx: &mut App,
    ) -> Entity<Self> {
        let mode = LinkMode::Create {
            cwd: cwd.clone(),
            cols: INITIAL_COLUMNS as u16,
            rows: INITIAL_ROWS as u16,
        };
        Self::from_daemon(
            LinkTarget::Local,
            mode,
            Some(cwd.to_string_lossy().into_owned()),
            settings,
            cx,
        )
    }

    /// 在远端 daemon 新建临时交互 shell（scratch）：不向远端发送本机主目录、
    /// 工作目录或环境，初始 cwd 以 daemon 回报为准。
    pub fn from_daemon_create_remote(
        addr: crossh_session::DaemonAddr,
        settings: TerminalSettings,
        cx: &mut App,
    ) -> Entity<Self> {
        let mode = LinkMode::CreateScratch {
            cols: INITIAL_COLUMNS as u16,
            rows: INITIAL_ROWS as u16,
        };
        Self::from_daemon(LinkTarget::Address(addr), mode, None, settings, cx)
    }

    /// 接入既有 daemon 会话（固定标签按 id 恢复），addr 指向所属 daemon。
    pub fn from_daemon_attach(
        addr: crossh_session::DaemonAddr,
        session_id: String,
        cwd: PathBuf,
        settings: TerminalSettings,
        cx: &mut App,
    ) -> Entity<Self> {
        let mode = LinkMode::Attach { id: session_id };
        Self::from_daemon(
            LinkTarget::Address(addr),
            mode,
            Some(cwd.to_string_lossy().into_owned()),
            settings,
            cx,
        )
    }

    fn from_daemon(
        target: LinkTarget,
        mode: LinkMode,
        initial_cwd: Option<String>,
        settings: TerminalSettings,
        cx: &mut App,
    ) -> Entity<Self> {
        let settings = settings.normalized();
        Self::apply_zed_settings(&settings, cx);
        let zed_settings = terminal::terminal_settings::TerminalSettings::get_global(cx).clone();

        // 先建 Remote VT 占位（无本地 PTY）；出向经 channel 交接入链路。
        let (tx, out_rx) = async_channel::unbounded();
        let display_builder = zed_terminal::TerminalBuilder::new_remote_with_bounds(
            zed_settings.cursor_shape,
            zed_settings.alternate_scroll,
            Some(settings.scrollback),
            0,
            cx.background_executor(),
            zed_terminal::paths::PathStyle::local(),
            terminal_bounds_for_grid(
                INITIAL_COLUMNS,
                INITIAL_ROWS,
                px(DEFAULT_CELL_WIDTH),
                px(settings.font_size * zed_settings.line_height.value()),
            ),
            tx,
        );

        let entity =
            Self::new_daemon_entity(display_builder, &settings, &zed_settings, initial_cwd, cx);

        // 接入链路 + 服务端事件转发。
        let (ui_tx, ui_rx) = tokio::sync::mpsc::unbounded_channel::<UiMsg>();
        let link = DaemonLink::spawn(target, mode, out_rx, ui_tx);
        entity.update(cx, |this, _| {
            this.daemon_link = Some(link);
        });
        Self::spawn_daemon_ui_loop(&entity, ui_rx, cx);

        // 光标闪烁。
        let blink_task = Self::spawn_cursor_blink(&entity, cx);
        entity.update(cx, |this, _| {
            this.blink_task = Some(blink_task);
        });
        entity
    }

    /// 创建 Remote VT 占位实体（无本地 PTY）并接好终端事件订阅。
    fn new_daemon_entity(
        display_builder: zed_terminal::TerminalBuilder,
        settings: &TerminalSettings,
        zed_settings: &terminal::terminal_settings::TerminalSettings,
        initial_cwd: Option<String>,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let remote = cx.new(|terminal_cx| display_builder.subscribe(terminal_cx));
            let mut this = Self {
                zed_terminal: remote.clone(),
                blink_task: None,
                terminal_subscription: None,
                focus: cx.focus_handle(),
                focus_in_subscription: None,
                focus_out_subscription: None,
                focused_once: false,
                focused: false,
                cursor_blink_on: true,
                cursor_blink_pause_until: Instant::now(),
                blinking_terminal_enabled: false,
                cursor_shape: zed_settings.cursor_shape,
                state: ConnectionState::Connecting,
                cwd: initial_cwd,
                title: None,
                current_command: None,
                program_status: None,
                ime_marked_text: String::new(),
                bell_pending: false,
                last_bell_ring: None,
                right_mouse_down: false,
                notifications_enabled: settings.notifications_enabled,
                last_bell_notification: None,
                daemon_link: None,
                has_input_rights: true,
                last_reported_size: None,
                fit_smallest: false,
                authoritative_size: None,
            };
            this.attach_terminal(remote, cx);
            this.state = ConnectionState::Connecting;
            this
        })
    }

    /// 处理一条 daemon UI 消息；返回 `true` 表示结束 UI 循环。
    fn handle_ui_message(&mut self, msg: UiMsg, cx: &mut Context<Self>) -> bool {
        match msg {
            UiMsg::Attached {
                has_input,
                cwd,
                reattach_nudge: _,
                fit_smallest,
                size,
            } => {
                self.has_input_rights = has_input;
                self.fit_smallest = fit_smallest;
                self.authoritative_size = if fit_smallest { size } else { None };
                self.last_reported_size = None;
                // 回放开始：抑制重放字节触发的副作用回写。
                self.zed_terminal.update(cx, |terminal, _| {
                    terminal.set_remote_replaying(true);
                });
                // 权威几何必须在回放字节喂入前同步应用到本地 VT。
                self.apply_authoritative_size(self.authoritative_size, cx);
                self.apply_daemon_cwd(cwd.as_deref(), cx);
                self.state = ConnectionState::Connected;
                cx.emit(TerminalEvent::SessionAttached);
                cx.notify();
                false
            }
            UiMsg::Bytes(bytes) => {
                log::debug!("gui-recv {}B", bytes.len());
                self.zed_terminal
                    .update(cx, |terminal, cx| terminal.write_remote_output(&bytes, cx));
                false
            }
            UiMsg::ReplayDone => {
                // 回放喂完：恢复查询应答等副作用回写。
                // 自愈看能力 `reattach-nudge-v1`：新+新走 daemon nudge，
                // 新 GUI+旧 daemon 单流显示且不抖（无自愈，需按键）；
                // 两种都不再双 `Resize` 抖动。
                self.zed_terminal.update(cx, |terminal, _| {
                    terminal.set_remote_replaying(false);
                });
                debug_assert!(!crate::daemon_link::replay_done_needs_resize());
                false
            }
            UiMsg::Exited => {
                // 自然结束：本地标记 + 上报，workspace 侧关闭标签。
                self.daemon_link = None;
                self.state = ConnectionState::Closed;
                cx.emit(TerminalEvent::Closed);
                cx.notify();
                true
            }
            UiMsg::Size(size) => {
                if self.fit_smallest && self.authoritative_size != Some(size) {
                    self.authoritative_size = Some(size);
                    self.apply_authoritative_size(Some(size), cx);
                    cx.notify();
                }
                false
            }
            UiMsg::Meta {
                has_input,
                cwd,
                reassert,
            } => {
                let gained = has_input && !self.has_input_rights;
                if self.has_input_rights != has_input {
                    self.has_input_rights = has_input;
                    cx.notify();
                }
                // 旧 daemon 无 `smallest-size-v1`：重新获得输入权时重报当前尺寸。
                if !self.fit_smallest && has_input && (gained || reassert) {
                    self.last_reported_size = None;
                    cx.notify();
                }
                if let Some(cwd) = cwd.as_deref() {
                    self.apply_daemon_cwd(Some(cwd), cx);
                }
                false
            }
            UiMsg::Dead(reason) => {
                // 链路已死：释放接入句柄，错误态保留在视图上；临时终端下次
                // 打开时由 workspace 按当前目标重建。
                self.daemon_link = None;
                self.state = ConnectionState::Error(reason);
                cx.notify();
                true
            }
        }
    }

    /// 把 daemon 链路事件转发进视图，直到链路结束或实体释放。
    fn spawn_daemon_ui_loop(
        entity: &Entity<Self>,
        mut ui_rx: tokio::sync::mpsc::UnboundedReceiver<UiMsg>,
        cx: &mut App,
    ) {
        entity.update(cx, |_, cx| {
            cx.spawn(async move |this, cx| {
                while let Some(msg) = ui_rx.recv().await {
                    let end = this
                        .update(cx, |this, cx| this.handle_ui_message(msg, cx))
                        .unwrap_or(true);
                    if end {
                        break;
                    }
                }
            })
            .detach();
        });
    }

    /// 启动光标闪烁任务（跟随焦点、终端闪烁开关与暂停窗口）。
    fn spawn_cursor_blink(entity: &Entity<Self>, cx: &mut App) -> Task<()> {
        let weak = entity.downgrade();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(CURSOR_BLINK_INTERVAL).await;
                if weak
                    .update(cx, |this, cx| {
                        let next = if this.focused
                            && this.blinking_terminal_enabled
                            && Instant::now() >= this.cursor_blink_pause_until
                        {
                            !this.cursor_blink_on
                        } else {
                            true
                        };
                        if this.cursor_blink_on != next {
                            this.cursor_blink_on = next;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    /// daemon 下发 cwd：同步到终端实体与视图状态。
    fn apply_daemon_cwd(&mut self, cwd: Option<&str>, cx: &mut Context<Self>) {
        let cwd = cwd.map(str::to_string);
        if self.cwd == cwd {
            return;
        }
        self.cwd = cwd.clone();
        self.zed_terminal.update(cx, |terminal, _| {
            terminal.set_remote_working_directory(cwd.map(PathBuf::from));
        });
        cx.emit(TerminalEvent::CwdChanged);
        cx.notify();
    }

    /// 视口目标尺寸上报 daemon。协商 `smallest-size-v1` 后所有客户端（含
    /// observer）都参与逐维最小；旧 daemon 只在持有输入权时上报。
    pub(crate) fn note_viewport(&mut self, cols: u16, rows: u16) {
        if self.state != ConnectionState::Connected {
            return;
        }
        if !self.fit_smallest && !self.has_input_rights {
            return;
        }
        if self.last_reported_size == Some((cols, rows)) {
            return;
        }
        self.last_reported_size = Some((cols, rows));
        if let Some(link) = &self.daemon_link {
            link.send(LinkCmd::Resize(cols, rows));
        }
    }

    /// 当前会话权威几何（仅协商 `smallest-size-v1` 且已收到时返回）。
    pub(crate) fn authoritative_size(&self) -> Option<(u16, u16)> {
        if !self.fit_smallest {
            return None;
        }
        self.authoritative_size
            .map(|size| (size.cols.max(1), size.rows.max(1)))
    }

    /// 立即把本地 VT 网格同步到权威几何（在回放/实时字节处理前）。
    fn apply_authoritative_size(&mut self, grid: Option<TermSize>, cx: &mut Context<Self>) {
        let Some(grid) = grid else {
            return;
        };
        let cols = grid.cols.max(1) as f32;
        let rows = grid.rows.max(1) as f32;
        self.zed_terminal.update(cx, |terminal, cx| {
            let current = terminal.last_content().terminal_bounds;
            let bounds = Bounds {
                origin: current.bounds.origin,
                size: size(current.cell_width * cols, current.line_height * rows),
            };
            let next =
                zed_terminal::TerminalBounds::new(current.line_height, current.cell_width, bounds);
            terminal.resize_for_remote(next, cx);
        });
    }

    fn attach_terminal(
        &mut self,
        terminal: Entity<zed_terminal::Terminal>,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe(&terminal, |this, terminal, event, cx| {
            let (title, cwd, breadcrumb) = {
                let terminal = terminal.read(cx);
                (
                    terminal.title(false),
                    terminal
                        .working_directory()
                        .map(|path| path.to_string_lossy().into_owned()),
                    terminal.breadcrumb_text.clone(),
                )
            };

            let (command_marker, prompt_marker) = shell_lifecycle_markers(event, &breadcrumb);
            let internal_marker = command_marker.is_some() || prompt_marker.is_some();

            if !internal_marker && this.title.as_deref() != Some(title.as_str()) {
                this.title = Some(title);
                cx.emit(TerminalEvent::TitleChanged);
            }

            let reported_cwd = command_marker
                .as_ref()
                .map(|marker| &marker.cwd)
                .or_else(|| prompt_marker.as_ref().map(|marker| &marker.cwd))
                .or(cwd.as_ref());
            if let Some(cwd) = reported_cwd
                && this.cwd.as_deref() != Some(cwd.as_str())
            {
                this.cwd = Some(cwd.clone());
                cx.emit(TerminalEvent::CwdChanged);
            }

            if let Some(marker) = command_marker {
                store_running_command(&mut this.current_command, &marker.command);
                cx.emit(TerminalEvent::CommandStarted {
                    command: marker.command,
                    cwd: Some(marker.cwd),
                });
            }
            if let Some(marker) = prompt_marker {
                clear_running_command(&mut this.current_command);
                cx.emit(TerminalEvent::CommandFinished {
                    status: Some(marker.status),
                });
                cx.emit(TerminalEvent::PromptReached);
            }

            match event {
                zed_terminal::Event::CloseTerminal => {
                    if this.state != ConnectionState::Closed {
                        this.state = ConnectionState::Closed;
                        cx.emit(TerminalEvent::Closed);
                    }
                }
                zed_terminal::Event::Bell => {
                    this.schedule_bell_sound();
                    this.notify_bell(cx);
                }
                zed_terminal::Event::TitleChanged | zed_terminal::Event::BreadcrumbsChanged => {
                    if !internal_marker {
                        cx.emit(TerminalEvent::TitleChanged);
                    }
                }
                zed_terminal::Event::ProgramStatusChanged => {
                    this.program_status = terminal.read(cx).program_status().cloned();
                    cx.emit(TerminalEvent::ProgramStatusChanged);
                }
                zed_terminal::Event::BlinkChanged(blinking) => {
                    this.blinking_terminal_enabled = *blinking;
                    if !*blinking {
                        this.cursor_blink_on = true;
                    }
                }
                zed_terminal::Event::Wakeup => {}
                zed_terminal::Event::Open(target, kind) => {
                    open_navigation_target(target, *kind, cx)
                }
                zed_terminal::Event::SelectionsChanged
                | zed_terminal::Event::NewNavigationTarget(_) => {}
            }
            cx.notify();
        });

        self.title = Some(terminal.read(cx).title(false));
        self.zed_terminal = terminal;
        self.terminal_subscription = Some(subscription);
        self.focused_once = false;
        self.state = ConnectionState::Connected;
    }

    fn process_keystroke(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let (handled, vi_mode_enabled) = self.zed_terminal.update(cx, |terminal, cx| {
            (
                terminal.try_keystroke(
                    keystroke,
                    terminal::terminal_settings::TerminalSettings::get_global(cx).option_as_meta,
                ),
                terminal.vi_mode_enabled(),
            )
        });
        if handled && vi_mode_enabled {
            cx.notify();
        }
        handled
    }

    fn clear(&mut self, _: &zed_terminal::Clear, _: &mut Window, cx: &mut Context<Self>) {
        self.zed_terminal.update(cx, |terminal, _| terminal.clear());
        cx.notify();
    }

    fn copy(&mut self, _: &zed_terminal::Copy, _: &mut Window, cx: &mut Context<Self>) {
        // 先看选区：copy 后选区状态可能已变，键盘复制与右键复制共用同一反馈。
        let has_selection = {
            let terminal = self.zed_terminal.read(cx);
            let content = terminal.last_content();
            has_copyable_selection(
                content.selection.is_some(),
                content.selection_text.as_deref(),
            )
        };
        self.copy_selection(cx);
        if has_selection {
            cx.emit(TerminalEvent::ClipboardCopied);
        }
        cx.notify();
    }

    fn paste(&mut self, _: &zed_terminal::Paste, _: &mut Window, cx: &mut Context<Self>) {
        let _ = self.paste_clipboard(cx);
    }

    fn paste_text(&mut self, _: &zed_terminal::PasteText, _: &mut Window, cx: &mut Context<Self>) {
        let _ = self.paste_text_clipboard(cx);
    }

    fn select_all(&mut self, _: &zed_terminal::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all_terminal(cx);
        cx.notify();
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        self.zed_terminal
            .update(cx, |terminal, _| terminal.copy(None));
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(clipboard) = cx.read_from_clipboard() else {
            return false;
        };

        match clipboard.entries().first() {
            Some(ClipboardEntry::Image(image)) if !image.bytes.is_empty() => {
                self.forward_ctrl_v(cx);
                true
            }
            Some(ClipboardEntry::ExternalPaths(paths)) => {
                self.add_paths_to_terminal(paths.paths(), cx)
            }
            _ => self.paste_text_clipboard(cx),
        }
    }

    /// Pastes only the textual representation of the clipboard, mirroring
    /// Zed's `PasteText` action. Unlike `paste_clipboard`, images and
    /// external paths are ignored.
    fn paste_text_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(clipboard) = cx.read_from_clipboard() else {
            return false;
        };
        if let Some(text) = clipboard.text()
            && !text.is_empty()
        {
            self.zed_terminal
                .update(cx, |terminal, _| terminal.paste(&text));
            return true;
        }
        false
    }

    /// Emits a raw Ctrl+V so TUI agents can read the OS clipboard directly
    /// and attach images using their native workflows.
    fn forward_ctrl_v(&mut self, cx: &mut Context<Self>) {
        self.zed_terminal
            .update(cx, |terminal, _| terminal.input(vec![0x16]));
    }

    /// Pastes external file paths as shell-quoted arguments, mirroring Zed's
    /// terminal view behavior.
    fn add_paths_to_terminal(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) -> bool {
        let mut text = paths
            .iter()
            .filter_map(|path| Some(format!(" {}", shlex::try_quote(path.to_str()?).ok()?)))
            .collect::<String>();
        if text.is_empty() {
            return false;
        }
        text.push(' ');
        self.zed_terminal
            .update(cx, |terminal, _| terminal.paste(&text));
        true
    }

    fn send_text(&mut self, text: &SendText, _: &mut Window, cx: &mut Context<Self>) {
        self.send_input(text.0.clone().into_bytes(), cx);
    }

    fn send_keystroke(&mut self, text: &SendKeystroke, _: &mut Window, cx: &mut Context<Self>) {
        if let Ok(keystroke) = Keystroke::parse_with_os(&text.0, cx.platform_info().os) {
            self.process_keystroke(&keystroke, cx);
        }
    }

    fn select_all_terminal(&mut self, cx: &mut Context<Self>) {
        self.zed_terminal
            .update(cx, |terminal, _| terminal.select_all());
    }

    fn scroll_line_up(
        &mut self,
        _: &zed_terminal::ScrollLineUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_alt_screen(cx) {
            cx.propagate();
            return;
        }
        self.zed_terminal
            .update(cx, |terminal, _| terminal.scroll_line_up());
        cx.notify();
    }

    fn scroll_line_down(
        &mut self,
        _: &zed_terminal::ScrollLineDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_alt_screen(cx) {
            cx.propagate();
            return;
        }
        self.zed_terminal
            .update(cx, |terminal, _| terminal.scroll_line_down());
        cx.notify();
    }

    fn scroll_page_up(
        &mut self,
        _: &zed_terminal::ScrollPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_alt_screen(cx) {
            cx.propagate();
            return;
        }
        self.zed_terminal
            .update(cx, |terminal, _| terminal.scroll_page_up());
        cx.notify();
    }

    fn scroll_page_down(
        &mut self,
        _: &zed_terminal::ScrollPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_alt_screen(cx) {
            cx.propagate();
            return;
        }
        self.zed_terminal
            .update(cx, |terminal, _| terminal.scroll_page_down());
        cx.notify();
    }

    fn scroll_to_top(
        &mut self,
        _: &zed_terminal::ScrollToTop,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_alt_screen(cx) {
            cx.propagate();
            return;
        }
        self.zed_terminal
            .update(cx, |terminal, _| terminal.scroll_to_top());
        cx.notify();
    }

    fn scroll_to_bottom(
        &mut self,
        _: &zed_terminal::ScrollToBottom,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_alt_screen(cx) {
            cx.propagate();
            return;
        }
        self.zed_terminal
            .update(cx, |terminal, _| terminal.scroll_to_bottom());
        cx.notify();
    }

    fn toggle_vi_mode(
        &mut self,
        _: &zed_terminal::ToggleViMode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.zed_terminal
            .update(cx, |terminal, _| terminal.toggle_vi_mode());
        cx.notify();
    }

    fn is_alt_screen(&self, cx: &App) -> bool {
        self.zed_terminal
            .read(cx)
            .last_content()
            .mode
            .contains(zed_terminal::Modes::ALT_SCREEN)
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor_blink_on = true;
        self.cursor_blink_pause_until = Instant::now() + Duration::from_millis(500);
        if self.process_keystroke(&event.keystroke, cx) {
            cx.stop_propagation();
        }
        window.refresh();
    }

    fn focus_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focused = true;
        self.cursor_blink_on = true;
        self.cursor_blink_pause_until = Instant::now() + Duration::from_millis(500);
        self.zed_terminal.update(cx, |terminal, _| {
            terminal.set_cursor_shape(self.cursor_shape);
            terminal.focus_in();
        });
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn focus_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focused = false;
        self.cursor_blink_on = true;
        self.right_mouse_down = false;
        self.zed_terminal.update(cx, |terminal, _| {
            terminal.focus_out();
            terminal.set_cursor_shape(CursorShape::Hollow);
        });
        window.invalidate_character_coordinates();
        cx.notify();
    }

    /// Audible bell, throttled across frames.
    fn schedule_bell_sound(&mut self) {
        let now = Instant::now();
        if bell_interval_elapsed(self.last_bell_ring, now, BELL_SOUND_MIN_INTERVAL) {
            self.last_bell_ring = Some(now);
            self.bell_pending = true;
        }
    }

    fn notify_bell(&mut self, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::Notification);
        if !should_show_terminal_notification(self.notifications_enabled, self.focused) {
            return;
        }
        // Stable tag so platforms with replacement support swap the card
        // instead of stacking; throttled on top because Linux does neither
        // replacement nor dismiss.
        let now = Instant::now();
        if !bell_interval_elapsed(
            self.last_bell_notification,
            now,
            BELL_NOTIFICATION_MIN_INTERVAL,
        ) {
            return;
        }
        self.last_bell_notification = Some(now);
        cx.show_system_notification(SystemNotification {
            tag: terminal_notification_tag(cx.entity_id()).into(),
            title: self.tab_title("Terminal").into(),
            body: text::text("terminal.bell").into(),
            actions: Vec::new(),
        });
    }

    pub fn request_focus(&mut self) {
        self.focused_once = false;
    }

    fn send_input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() {
            return;
        }
        self.zed_terminal
            .update(cx, |terminal, _| terminal.input(bytes));
    }

    pub fn run_command(&mut self, command: &str, cx: &mut Context<Self>) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        self.ime_marked_text.clear();
        self.send_input(format!("{command}\r").into_bytes(), cx);
        self.request_focus();
    }

    pub fn run_command_without_focus(&mut self, command: &str, cx: &mut Context<Self>) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        self.ime_marked_text.clear();
        self.send_input(format!("{command}\r").into_bytes(), cx);
        // 不请求焦点，保持独立输入栏持有焦点
    }

    /// 显式结束会话：向 daemon 发 Close（关窗口/退出 GUI 不走这里，
    /// 只 detach；自然退出走 `UiMsg::Exited`）。
    pub fn request_close(&mut self, cx: &mut Context<Self>) {
        if self.state == ConnectionState::Closed {
            return;
        }
        if let Some(link) = &self.daemon_link {
            link.send(LinkCmd::Close);
        }
        self.state = ConnectionState::Closed;
        cx.notify();
    }

    pub fn apply_settings(&mut self, settings: TerminalSettings, cx: &mut Context<Self>) {
        self.notifications_enabled = settings.notifications_enabled;
        // The workspace updates Zed's global font/scrollback settings before
        // calling this method. Host-only settings are applied above.
        cx.notify();
    }

    /// 记录当前右键按下是否已转发给 PTY（应用接管鼠标时），供对称的弹起处理消费。
    pub(crate) fn set_right_mouse_forwarded(&mut self, forwarded: bool) {
        self.right_mouse_down = forwarded;
    }

    pub(crate) fn take_right_mouse_down(&mut self) -> bool {
        let forwarded = self.right_mouse_down;
        self.right_mouse_down = false;
        forwarded
    }

    /// Windows Terminal 风格右键：有选区则复制，无选区则粘贴。
    /// 不弹菜单，也不会为凑复制条件而合成词选中。
    pub(crate) fn handle_right_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_selection = {
            let terminal = self.zed_terminal.read(cx);
            let content = terminal.last_content();
            has_copyable_selection(
                content.selection.is_some(),
                content.selection_text.as_deref(),
            )
        };
        if has_selection {
            self.copy_selection(cx);
            cx.emit(TerminalEvent::ClipboardCopied);
        } else if self.state == ConnectionState::Connected && self.paste_clipboard(cx) {
            cx.emit(TerminalEvent::ClipboardPasted);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn is_command_running(&self, cx: &App) -> bool {
        self.state == ConnectionState::Connected
            && self
                .zed_terminal
                .read(cx)
                .last_content()
                .mode
                .contains(zed_terminal::Modes::ALT_SCREEN)
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// 前台命令首词（`opencode …` → `opencode`）；空闲时为 `None`。
    pub fn running_command(&self) -> Option<&str> {
        self.current_command
            .as_deref()
            .filter(|command| !command.trim().is_empty())
    }

    /// 最近一次 OSC 7501 报告的状态（供 tab 状态点等 UI 消费）。
    pub fn program_status(&self) -> Option<&ProgramStatus> {
        self.program_status.as_ref()
    }

    /// 用户回到该终端时停止展示 done/error 状态；working/blocked 照常显示。
    /// 本地即时清（`Terminal` 记录树同步清），远端另由 `AcknowledgeProgramStatus` 回写 daemon。
    pub fn acknowledge_program_status(&mut self, cx: &mut Context<Self>) {
        let changed = self
            .zed_terminal
            .update(cx, |terminal, _| terminal.acknowledge_program_status());
        if changed {
            self.program_status = self.zed_terminal.read(cx).program_status().cloned();
            cx.emit(TerminalEvent::ProgramStatusChanged);
        } else {
            // 视图缓存兜底：底层无变化但缓存仍为 done/error（历史快照）时清掉
            let acknowledged = matches!(
                self.program_status.as_ref().map(|s| s.state),
                Some(ProgramState::Done | ProgramState::Error)
            );
            if acknowledged {
                self.program_status = None;
                cx.emit(TerminalEvent::ProgramStatusChanged);
            }
        }
    }

    pub fn tab_title(&self, fallback: &str) -> String {
        if let Some(title) = self.title().filter(|title| !title.trim().is_empty()) {
            let title = strip_shell_host_prefix(title);
            return local_terminal_tab_title(title, self.cwd.as_deref());
        }

        let title = local_terminal_title(
            self.cwd.as_deref(),
            None,
            Some(Shell::default().program().as_str()),
        );
        if title != "Terminal" {
            return title;
        }

        fallback.to_owned()
    }

    pub fn handle_system_notification_response(
        &mut self,
        response: &SystemNotificationResponse,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        if !terminal_notification_tag_matches(cx.entity_id(), response.tag.as_ref()) {
            return None;
        }
        cx.dismiss_system_notification(response.tag.as_ref())
            .detach();
        Some(true)
    }

    /// 首次渲染时注册焦点订阅，并在允许的状态下领取一次焦点。
    fn ensure_focus_subscriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_in_subscription.is_none() {
            let focus = self.focus.clone();
            self.focus_in_subscription =
                Some(cx.on_focus_in(&focus, window, |this, window, cx| {
                    this.focus_in(window, cx);
                }));
            let focus = self.focus.clone();
            self.focus_out_subscription =
                Some(cx.on_focus_out(&focus, window, |this, _event, window, cx| {
                    this.focus_out(window, cx);
                }));
        }

        if !self.focused_once
            && !matches!(
                self.state,
                ConnectionState::Error(_) | ConnectionState::Closed
            )
        {
            self.focus.focus(window, cx);
            self.focused_once = true;
        }
    }

    fn cursor_visible(&self, cx: &App) -> bool {
        let terminal = self.zed_terminal.read(cx);
        let content = terminal.last_content();
        (!self.focused || !self.blinking_terminal_enabled || self.cursor_blink_on)
            && content.mode.contains(zed_terminal::Modes::SHOW_CURSOR)
            && content.cursor.shape != zed_terminal::CursorShape::Hidden
    }

    /// 终端根容器：焦点、动作分发、点击聚焦与内边距容器。
    fn terminal_root(
        &self,
        focus: FocusHandle,
        background: Hsla,
        terminal_element: TerminalElement,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id("terminal-view")
            .size_full()
            .relative()
            .bg(background)
            .track_focus(&focus)
            .key_context("Terminal")
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::paste_text))
            .on_action(cx.listener(Self::clear))
            .on_action(cx.listener(Self::scroll_line_up))
            .on_action(cx.listener(Self::scroll_line_down))
            .on_action(cx.listener(Self::scroll_page_up))
            .on_action(cx.listener(Self::scroll_page_down))
            .on_action(cx.listener(Self::scroll_to_top))
            .on_action(cx.listener(Self::scroll_to_bottom))
            .on_action(cx.listener(Self::toggle_vi_mode))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::send_text))
            .on_action(cx.listener(Self::send_keystroke))
            .on_key_down(cx.listener(Self::key_down))
            .on_click({
                let focus = focus.clone();
                move |_event, window, cx| window.focus(&focus, cx)
            })
            .child(
                div()
                    .id("terminal-view-container")
                    .size_full()
                    .p(px(8.))
                    .child(terminal_element),
            )
    }

    /// error/closed 状态下的覆盖层文案：surface 小卡片，错误走 danger、关闭走 muted。
    fn connection_overlay(&self) -> Option<AnyElement> {
        let (message, color, icon) = match &self.state {
            ConnectionState::Error(message) => {
                (message.clone(), theme::danger(), icons::IconName::CircleX)
            }
            ConnectionState::Closed => (
                text::text("terminal.closed"),
                theme::muted_text(),
                icons::IconName::Terminal,
            ),
            ConnectionState::Connecting | ConnectionState::Connected => return None,
        };
        Some(
            div()
                .absolute()
                .top_2()
                .left_2()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .text_xs()
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border_strong())
                .shadow(theme::elevation_mid())
                .text_color(color)
                .child(icons::icon(icon, 13.).flex_shrink_0().text_color(color))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(message)),
                )
                .into_any_element(),
        )
    }

    /// 回到底部的可点击 pill：上翻后新输出不可见时给出唯一可达的回程入口；
    /// 不做可拖拽滚动条，避免与鼠标上报型 TUI 抢手势。
    fn latest_pill(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let content = self.zed_terminal.read(cx).last_content();
        if content.display_offset == 0 || content.mode.contains(zed_terminal::Modes::ALT_SCREEN) {
            return None;
        }
        Some(
            div()
                .id("terminal-jump-latest")
                .absolute()
                .bottom_2()
                .right_2()
                .flex()
                .items_center()
                .px_2()
                .py_1()
                .text_xs()
                .rounded_full()
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border_strong())
                .shadow(theme::elevation_low())
                .text_color(theme::text())
                .cursor_pointer()
                .hover(|style| style.bg(theme::accent_soft()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, cx| {
                        cx.stop_propagation();
                        this.scroll_to_bottom(&zed_terminal::ScrollToBottom, _window, cx);
                    }),
                )
                .child(text::text("terminal.jump_latest"))
                .into_any_element(),
        )
    }

    /// 失去输入权时显示只读标记（输入本身仍直达服务端并触发接管）：辅助态走 muted。
    fn readonly_badge(&self) -> Option<AnyElement> {
        if self.state != ConnectionState::Connected || self.has_input_rights {
            return None;
        }
        Some(
            div()
                .absolute()
                .top_2()
                .right_2()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .text_xs()
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border_strong())
                .shadow(theme::elevation_low())
                .text_color(theme::muted_text())
                .child(
                    icons::icon(icons::IconName::ShieldAlert, 13.)
                        .flex_shrink_0()
                        .text_color(theme::warning()),
                )
                .child(text::text("terminal.readonly"))
                .into_any_element(),
        )
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.bell_pending {
            self.bell_pending = false;
            // crossh: always play system bell for now, no Zed settings
            window.play_system_bell();
        }

        self.ensure_focus_subscriptions(window, cx);

        let cursor_visible = self.cursor_visible(cx);
        let background = CrosshTheme::get(cx).terminal_background;
        let focus = self.focus.clone();
        let terminal_element = TerminalElement::new(
            self.zed_terminal.clone(),
            cx.entity(),
            focus.clone(),
            self.focused,
            cursor_visible,
        );

        let mut root = self.terminal_root(focus, background, terminal_element, cx);

        if let Some(overlay) = self.connection_overlay() {
            root = root.child(overlay);
        }

        if let Some(badge) = self.readonly_badge() {
            root = root.child(badge);
        }

        if let Some(pill) = self.latest_pill(cx) {
            root = root.child(pill);
        }

        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_builder_quotes_task_commands() {
        use zed_terminal::shell::ShellBuilder;

        let (program, args) = ShellBuilder::new(&Shell::Program("sh".into()), false)
            .build(Some("echo".into()), &["hello world".to_string()]);
        assert_eq!(program, "sh");
        assert_eq!(args, vec!["-i", "-c", "echo 'hello world'"]);

        let (program, args) = ShellBuilder::new(&Shell::Program("powershell".into()), true)
            .build(Some("echo".into()), &["a b".to_string()]);
        assert_eq!(program, "powershell");
        assert_eq!(args, vec!["-C", "echo 'a b'"]);

        let (_, args) = ShellBuilder::new(&Shell::Program("sh".into()), false)
            .non_interactive()
            .build(Some("echo hi".into()), &[]);
        assert_eq!(args, vec!["-c", "echo hi"]);
    }
    #[test]
    fn right_click_copies_only_with_non_empty_selection() {
        assert!(has_copyable_selection(true, Some("ls -la")));
        assert!(!has_copyable_selection(false, None));
        assert!(!has_copyable_selection(false, Some("stale")));
        assert!(!has_copyable_selection(true, None));
        assert!(!has_copyable_selection(true, Some("")));
    }

    #[gpui::test]
    fn terminal_url_navigation_external_uses_platform_opener(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            open_navigation_target(
                &zed_terminal::MaybeNavigationTarget::Url("https://example.com/docs".into()),
                zed_terminal::LinkOpenKind::External,
                cx,
            );
        });

        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/docs"));
    }

    #[gpui::test]
    fn terminal_url_navigation_preview_prefers_link_opener(cx: &mut gpui::TestAppContext) {
        use std::rc::Rc;
        cx.update(|cx| {
            crate::link_opener::set_link_opener(
                crate::link_opener::LinkOpener(Rc::new(|url, _| {
                    assert_eq!(url, "https://example.com/docs");
                    true
                })),
                cx,
            );
            open_navigation_target(
                &zed_terminal::MaybeNavigationTarget::Url("https://example.com/docs".into()),
                zed_terminal::LinkOpenKind::Preview,
                cx,
            );
        });

        // 被 LinkOpener 接管后不再走系统浏览器。
        assert_eq!(cx.opened_url(), None);
    }

    #[gpui::test]
    fn terminal_path_navigation_does_not_use_url_opener(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            open_navigation_target(
                &zed_terminal::MaybeNavigationTarget::PathLike(zed_terminal::PathLikeTarget {
                    maybe_path: "/tmp/example.rs:12".into(),
                    working_directory: Some(PathBuf::from("/tmp")),
                }),
                zed_terminal::LinkOpenKind::External,
                cx,
            );
        });

        assert_eq!(cx.opened_url(), None);
    }

    #[test]
    fn lifecycle_markers_are_only_consumed_for_breadcrumb_events() {
        let breadcrumb = "crossh-command=ZWNobyBoaQ==:L3RtcA==";

        let (command, prompt) =
            shell_lifecycle_markers(&zed_terminal::Event::BreadcrumbsChanged, breadcrumb);
        assert_eq!(command.unwrap().command, "echo hi");
        assert!(prompt.is_none());

        for event in [
            zed_terminal::Event::Wakeup,
            zed_terminal::Event::Bell,
            zed_terminal::Event::BlinkChanged(true),
            zed_terminal::Event::SelectionsChanged,
            zed_terminal::Event::TitleChanged,
        ] {
            let (command, prompt) = shell_lifecycle_markers(&event, breadcrumb);
            assert!(command.is_none());
            assert!(prompt.is_none());
        }
    }

    #[test]
    fn lifecycle_markers_include_remote_working_directory() {
        let breadcrumb = "crossh-command=ZWNobyBoaQ==:L3RtcC9yZW1vdGU=";
        let (command, _) =
            shell_lifecycle_markers(&zed_terminal::Event::BreadcrumbsChanged, breadcrumb);

        assert_eq!(command.unwrap().cwd, "/tmp/remote");
    }

    #[test]
    fn terminal_notification_behavior() {
        // 通知三连合一：设开+失焦才响、tag 按源隔离、铃声按间隔节流（同一通知边界）。
        assert!(should_show_terminal_notification(true, false));
        assert!(!should_show_terminal_notification(false, false));
        assert!(!should_show_terminal_notification(true, true));
        let source = EntityId::from(7);
        let tag = terminal_notification_tag(source);
        assert_eq!(tag, format!("crossh-terminal-{source}-bell"));
        assert!(terminal_notification_tag_matches(source, &tag));
        assert!(!terminal_notification_tag_matches(EntityId::from(8), &tag));
        assert!(!terminal_notification_tag_matches(
            source,
            "crossh-terminal-7-bell-42"
        ));
        let start = Instant::now();
        assert!(bell_interval_elapsed(None, start, BELL_SOUND_MIN_INTERVAL));
        assert!(!bell_interval_elapsed(
            Some(start),
            start + Duration::from_millis(500),
            BELL_SOUND_MIN_INTERVAL,
        ));
        assert!(bell_interval_elapsed(
            Some(start),
            start + BELL_SOUND_MIN_INTERVAL,
            BELL_SOUND_MIN_INTERVAL,
        ));
        assert!(!bell_interval_elapsed(
            Some(start),
            start + BELL_SOUND_MIN_INTERVAL,
            BELL_NOTIFICATION_MIN_INTERVAL,
        ));
    }

    #[test]
    fn running_command_keeps_first_word_and_strips_quotes() {
        assert_eq!(
            extract_running_command("opencode --help"),
            Some("opencode".to_owned())
        );
        assert_eq!(
            extract_running_command("  'opencode' foo"),
            Some("opencode".to_owned())
        );
        assert_eq!(
            extract_running_command("\"vim\" file.txt"),
            Some("vim".to_owned())
        );
    }

    #[test]
    fn running_command_truncates_and_falls_back_on_empty() {
        let long = "x".repeat(40);
        assert_eq!(
            extract_running_command(&format!("{long} arg")),
            Some("x".repeat(MAX_RUNNING_COMMAND_LEN))
        );
        assert!(extract_running_command("").is_none());
        assert!(extract_running_command("   ").is_none());
        assert!(extract_running_command("''").is_none());
    }

    #[test]
    fn command_lifecycle_stores_first_word_and_clears_on_prompt() {
        let mut slot: Option<String> = None;
        // `CommandStarted` 存首词。
        store_running_command(&mut slot, "opencode --model foo");
        assert_eq!(slot.as_deref(), Some("opencode"));
        // 空命令回落：保持 `None`。
        store_running_command(&mut slot, "   ");
        assert!(slot.is_none());
        store_running_command(&mut slot, "vim file");
        // `PromptReached`（`CommandFinished` 同点）清空。
        clear_running_command(&mut slot);
        assert!(slot.is_none());
    }
}
