//! Workspace-facing abstraction over a terminal pane.
//!
//! Mirrors Zed's `terminal_view::TerminalItem` idea: the workspace talks to the
//! terminal through this trait instead of reaching into `TerminalView`'s
//! inherent API, so a workspace container never has to match on the concrete
//! view type. Only the operations the workspace actually calls are exposed;
//! terminal-internal helpers (`update_timestamp_state`,
//! `set_right_mouse_forwarded`, `take_right_mouse_down`, `handle_right_click`)
//! deliberately stay off the trait.
//!
//! The blanket impl targets `Entity<TerminalView>` because the workspace stores
//! handles, and GPUI's typed render/subscribe need the concrete entity.

use gpui::{App, Entity, SystemNotificationResponse};

use crossh_terminal::{ConnectionState, ProgramStatus, TerminalSettings};

use crate::view::TerminalView;

pub trait TerminalItem {
    fn state(&self, cx: &App) -> ConnectionState;
    fn cwd(&self, cx: &App) -> Option<String>;
    fn title(&self, cx: &App) -> Option<String>;
    /// shell marker 上报的前台命令首词；空闲时为 `None`。
    fn running_command(&self, cx: &App) -> Option<String>;
    fn tab_title(&self, cx: &App, fallback: &str) -> String;
    fn is_command_running(&self, cx: &App) -> bool;
    /// 最近一次 OSC 7501 报告的状态。
    fn program_status(&self, cx: &App) -> Option<ProgramStatus>;
    /// 用户回到该终端时停止展示 done/error 状态（展示时机由终端决定）。
    fn acknowledge_program_status(&self, cx: &mut App);
    fn show_timestamps(&self, cx: &App) -> bool;
    fn set_show_timestamps(&self, show: bool, cx: &mut App);
    fn apply_settings(&self, settings: TerminalSettings, cx: &mut App);
    fn request_focus(&self, cx: &mut App);
    fn run_command(&self, command: &str, cx: &mut App);
    fn run_command_without_focus(&self, command: &str, cx: &mut App);
    fn request_close(&self, cx: &mut App);
    fn handle_system_notification_response(
        &self,
        response: &SystemNotificationResponse,
        cx: &mut App,
    ) -> Option<bool>;
}

impl TerminalItem for Entity<TerminalView> {
    fn state(&self, cx: &App) -> ConnectionState {
        self.read(cx).state.clone()
    }

    fn cwd(&self, cx: &App) -> Option<String> {
        self.read(cx).cwd.clone()
    }

    fn title(&self, cx: &App) -> Option<String> {
        self.read(cx).title().map(str::to_owned)
    }

    fn running_command(&self, cx: &App) -> Option<String> {
        self.read(cx).running_command().map(str::to_owned)
    }

    fn tab_title(&self, cx: &App, fallback: &str) -> String {
        self.read(cx).tab_title(fallback)
    }

    fn is_command_running(&self, cx: &App) -> bool {
        self.read(cx).is_command_running(cx)
    }

    fn program_status(&self, cx: &App) -> Option<ProgramStatus> {
        self.read(cx).program_status().cloned()
    }

    fn acknowledge_program_status(&self, cx: &mut App) {
        self.update(cx, |terminal, cx| terminal.acknowledge_program_status(cx));
    }

    fn show_timestamps(&self, cx: &App) -> bool {
        self.read(cx).show_timestamps()
    }

    fn set_show_timestamps(&self, show: bool, cx: &mut App) {
        self.update(cx, |terminal, cx| terminal.set_show_timestamps(show, cx));
    }

    fn apply_settings(&self, settings: TerminalSettings, cx: &mut App) {
        self.update(cx, |terminal, cx| terminal.apply_settings(settings, cx));
    }

    fn request_focus(&self, cx: &mut App) {
        self.update(cx, |terminal, _| terminal.request_focus());
    }

    fn run_command(&self, command: &str, cx: &mut App) {
        self.update(cx, |terminal, cx| terminal.run_command(command, cx));
    }

    fn run_command_without_focus(&self, command: &str, cx: &mut App) {
        self.update(cx, |terminal, cx| {
            terminal.run_command_without_focus(command, cx)
        });
    }

    fn request_close(&self, cx: &mut App) {
        self.update(cx, |terminal, cx| terminal.request_close(cx));
    }

    fn handle_system_notification_response(
        &self,
        response: &SystemNotificationResponse,
        cx: &mut App,
    ) -> Option<bool> {
        self.update(cx, |terminal, cx| {
            terminal.handle_system_notification_response(response, cx)
        })
    }
}
