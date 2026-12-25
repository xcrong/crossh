//! AppShell 设置分发（S-9）：将 `shell.rs` 中 8+ 个 `toggle_*/set_*/adjust_*`
//! 模板方法抽为独立组件，使 `shell.rs` 聚焦会话与布局。

use gpui::Context;

use crossh_core::i18n::LanguagePreference;
use crossh_terminal::{
    MAX_FONT_SIZE, MAX_SCROLLBACK, MIN_FONT_SIZE, MIN_SCROLLBACK, TerminalSettings,
};
use crossh_terminal_view::TerminalItem as _;

use super::super::settings::WorkspaceSettings;
use super::AppShell;

impl AppShell {
    pub(crate) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        crate::features::settings::toggle_settings(cx.weak_entity(), cx);
        cx.notify();
    }

    pub(crate) fn set_language(&mut self, preference: LanguagePreference, cx: &mut Context<Self>) {
        if self.language_preference == preference {
            cx.notify();
            return;
        }
        crossh_core::i18n::set_locale(preference);
        crate::infrastructure::app_menu::refresh(cx);
        self.language_preference = preference;
        self.persist_settings(cx);
        cx.notify();
    }

    pub(crate) fn toggle_host_sidebar(&mut self, cx: &mut Context<Self>) {
        self.set_host_sidebar(!self.workspace_settings.show_host_sidebar, cx);
    }

    pub(crate) fn set_host_sidebar(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.workspace_settings.show_host_sidebar == enabled {
            return;
        }
        self.workspace_settings.show_host_sidebar = enabled;
        self.persist_settings(cx);
        cx.notify();
    }

    pub(crate) fn toggle_focus_follows_mouse(&mut self, cx: &mut Context<Self>) {
        self.set_focus_follows_mouse(!self.workspace_settings.focus_follows_mouse, cx);
    }

    pub(crate) fn set_focus_follows_mouse(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.workspace_settings.focus_follows_mouse == enabled {
            return;
        }
        self.workspace_settings.focus_follows_mouse = enabled;
        self.persist_settings(cx);
        cx.notify();
    }

    pub(crate) fn set_reduce_motion(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.workspace_settings.reduce_motion == enabled {
            return;
        }
        self.workspace_settings.reduce_motion = enabled;
        // GPUI 不跟随系统偏好：必须显式同步 App 级标志，动画组件才据此跳过播放。
        cx.set_reduce_motion(enabled);
        self.persist_settings(cx);
        cx.notify();
    }

    pub(crate) fn toggle_terminal_notifications(&mut self, cx: &mut Context<Self>) {
        self.set_terminal_notifications(!self.terminal_settings.notifications_enabled, cx);
    }

    pub(crate) fn set_terminal_notifications(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let mut terminal = self.terminal_settings.clone();
        terminal.notifications_enabled = enabled;
        self.apply_terminal_settings(terminal, cx);
    }

    /// 恢复「通用」节默认值：只重置该节字段，更新设置不在范围内。
    pub(crate) fn reset_general_settings(&mut self, cx: &mut Context<Self>) {
        let defaults = WorkspaceSettings::default();
        self.set_language(LanguagePreference::default(), cx);
        self.set_host_sidebar(defaults.show_host_sidebar, cx);
        self.set_focus_follows_mouse(defaults.focus_follows_mouse, cx);
        self.set_reduce_motion(defaults.reduce_motion, cx);
        self.set_editor_command(None, cx);
    }

    /// 恢复「终端」节默认值：整份默认经广播一次应用（字体/缓冲/通知）。
    pub(crate) fn reset_terminal_settings(&mut self, cx: &mut Context<Self>) {
        self.apply_terminal_settings(TerminalSettings::default(), cx);
    }

    pub(crate) fn set_update_check_on_startup(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.update_settings.check_on_startup == enabled {
            return;
        }
        self.update_settings.check_on_startup = enabled;
        self.persist_settings(cx);
        cx.notify();
    }

    pub(crate) fn adjust_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let mut terminal = self.terminal_settings.clone();
        terminal.font_size = (terminal.font_size + delta)
            .round()
            .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        self.apply_terminal_settings(terminal, cx);
    }

    pub(crate) fn set_scrollback(&mut self, scrollback: usize, cx: &mut Context<Self>) {
        let mut terminal = self.terminal_settings.clone();
        terminal.scrollback = scrollback.clamp(MIN_SCROLLBACK, MAX_SCROLLBACK);
        self.apply_terminal_settings(terminal, cx);
    }

    /// 设置显式编辑器命令；`None`/空白清除覆盖并回退自动检测。
    pub(crate) fn set_editor_command(&mut self, command: Option<String>, cx: &mut Context<Self>) {
        let mut workspace = self.workspace_settings.clone();
        workspace.editor_command = command;
        self.workspace_settings = workspace.normalized();
        self.persist_settings(cx);
        cx.notify();
    }

    pub(crate) fn apply_terminal_settings(
        &mut self,
        settings: TerminalSettings,
        cx: &mut Context<Self>,
    ) {
        let settings = settings.normalized();
        if self.terminal_settings == settings {
            return;
        }

        crossh_terminal_view::TerminalView::apply_zed_settings(&settings, cx);

        for view in self.workspace.pane_views.values() {
            view.apply_settings(settings.clone(), cx);
        }
        for slot in &self.workspaces {
            if let Some(parked) = &slot.parked {
                for view in parked.state.pane_views.values() {
                    view.apply_settings(settings.clone(), cx);
                }
            }
        }
        if let Some(scratch) = &self.scratch_terminal {
            scratch.apply_settings(settings.clone(), cx);
        }

        self.terminal_settings = settings;
        self.persist_settings(cx);
        cx.notify();
    }
}
