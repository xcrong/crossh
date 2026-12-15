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

    pub(crate) fn toggle_timestamps(&mut self, cx: &mut Context<Self>) {
        // 按终端独立：仅切换当前焦点终端（分屏时为聚焦侧），非全局广播。
        // 新建终端的默认值仍跟随全局 `terminal_settings.show_timestamps`，此处同步更新
        // 该默认值并落盘，但不广播到其他已存在终端。
        let Some(pane_id) = self.workspace.focused_pane() else {
            return;
        };
        let Some(terminal) = self.workspace.pane_view(pane_id).cloned() else {
            return;
        };
        let next = !terminal.show_timestamps(cx);
        terminal.set_show_timestamps(next, cx);
        if self.terminal_settings.show_timestamps != next {
            self.terminal_settings.show_timestamps = next;
            self.persist_settings(cx);
        }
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

    /// 设置页时间戳开关语义：改全局默认并广播到全部已存在终端（经 `apply_terminal_settings`），
    /// 与状态栏单终端 `toggle_timestamps` 不同——后者只动焦点终端。
    pub(crate) fn set_timestamps(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let mut terminal = self.terminal_settings.clone();
        terminal.show_timestamps = enabled;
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

    /// 恢复「终端」节默认值：整份默认经广播一次应用（字体/缓冲/时间戳/通知）。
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
        if let Some(scratch) = &self.scratch_terminal {
            scratch.apply_settings(settings.clone(), cx);
        }

        self.terminal_settings = settings;
        self.persist_settings(cx);
        cx.notify();
    }
}
