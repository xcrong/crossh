//! 设置窗口：独立的 gpui 窗口（借鉴 Zed 的 `SettingsWindow`）。
//!
//! 设置值以主窗口的 `AppShell` 为准（唯一真源），本窗口只持有其弱引用：
//! 渲染时从 `AppShell` 读取，用户改动通过 `AppShell` 的既有 setter 应用并持久化。
//! 这样终端重放、i18n 全局同步、最近目录同步等副作用都仍由主窗口统一处理。

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString, Size,
    StatefulInteractiveElement, Styled, Subscription, TaskExt, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowOptions, div, px, relative,
};

use crate::features::settings::{self, SettingsSnapshot};
use crate::features::updates::{UpdateController, UpdateStatus, prompt_install_update};
use crate::features::workspace::AppShell;
use crossh_core::editor_launcher;
use crossh_core::i18n::{self, LanguagePreference};
use crossh_ui::{icons, theme};
use crossh_ui_component::{
    Button, ButtonSize, ButtonVariant, LineInput, Select, SelectOption, Stepper, ToggleSwitch,
    scroll_y,
};
use crossh_update::UpdateCandidate;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    General,
    Terminal,
    Remote,
    Updates,
    About,
}

// 设置导航宽度与非紧凑行基底:紧凑断点由这三者与内容区间距推导,
// 保证非紧凑时标签+间隙+控件能在一行内放下(旧 640 小于推导值 684,控件会被挤换行)。
const SETTINGS_NAV_WIDTH: f32 = 200.;
const SETTINGS_ROW_LABEL_BASIS: f32 = 200.;
const SETTINGS_ROW_CONTROL_BASIS: f32 = 220.;
const SETTINGS_COMPACT_WIDTH: f32 = SETTINGS_NAV_WIDTH
    + SETTINGS_ROW_LABEL_BASIS
    + SETTINGS_ROW_CONTROL_BASIS
    + theme::SPACE_4
    + theme::SPACE_6 * 2.;
const SETTINGS_CONTENT_MAX_WIDTH: f32 = 720.;
const SETTINGS_ICON_SIZE: f32 = 14.;
const SETTINGS_LOGO_SIZE: f32 = 56.;
const SETTINGS_STATUS_TEXT_MAX_WIDTH: f32 = 300.;
const UPDATE_PROGRESS_TRACK_HEIGHT: f32 = 6.;

fn uses_compact_settings_layout(width: Pixels) -> bool {
    width < px(SETTINGS_COMPACT_WIDTH)
}

fn observe_update_status<T>(updates: &Entity<UpdateController>, cx: &mut Context<T>) -> Subscription
where
    T: 'static,
{
    cx.observe(updates, |_, _, cx| cx.notify())
}

/// 设置窗口的根视图。窗口关闭即释放。
pub struct SettingsWindow {
    /// 主窗口 AppShell 的弱引用：设置值读写都委托给它。
    shell: WeakEntity<AppShell>,
    section: SettingsSection,
    scroll: gpui::ScrollHandle,
    updates: Entity<UpdateController>,
    _updates_subscription: Subscription,
    /// 外部编辑器下拉：是否展开（受控）
    editor_select_open: bool,
    compact_layout: bool,
    /// 安装更新确认框是否已打开（防重复弹）。
    update_install_confirmation_open: bool,
    /// Remote Crossh 面板的绑定列表与操作提示。
    pub(crate) remote_config: crossh_session::remote::RemoteConfig,
    pub(crate) remote_notice: Option<String>,
    /// 本机 daemon 的 LAN 监听图形化控制状态。
    pub(crate) lan_enabled: bool,
    pub(crate) lan_port: u16,
    pub(crate) lan_hosts: Vec<crossh_session::remote::LanHost>,
    pub(crate) lan_host: String,
    pub(crate) lan_host_select_open: bool,
    pub(crate) lan_pairing: Option<String>,
    pub(crate) lan_pairing_code: Option<String>,
    pub(crate) lan_pairing_code_expires_at: Option<u64>,
    pub(crate) lan_error: Option<String>,
    pub(crate) lan_busy: bool,
    pub(crate) lan_code_busy: bool,
    pub(crate) remote_code_input: Entity<LineInput>,
    pub(crate) remote_code_busy: bool,
    /// 端口转发规则编辑状态：远端选择、展开态与两个数字输入。
    pub(crate) forward_remote_select: Option<String>,
    pub(crate) forward_remote_select_open: bool,
    pub(crate) forward_local_port_input: Entity<LineInput>,
    pub(crate) forward_remote_port_input: Entity<LineInput>,
    _shell_subscription: Option<Subscription>,
}

impl SettingsWindow {
    fn new(shell: WeakEntity<AppShell>, cx: &mut Context<Self>) -> Self {
        let loaded = settings::load();
        let lan = crossh_session::remote::lan_ui_state();
        let updates = shell
            .upgrade()
            .map(|shell| shell.read(cx).updates.clone())
            .unwrap_or_else(|| cx.new(|_| UpdateController::new(loaded.updates.clone())));
        let updates_subscription = observe_update_status(&updates, cx);
        let owner = cx.entity().downgrade();
        let shell_subscription = shell
            .upgrade()
            .map(|entity| cx.observe(&entity, |_, _, cx| cx.notify()));
        let owner_local_port = owner.clone();
        let forward_local_port_input = cx.new(|cx| {
            let mut input = LineInput::new("settings-forward-local-port-input", "", cx)
                .placeholder(i18n::text("settings.remote_forward_local_placeholder"))
                .fixed_width(px(88.))
                .text_size(px(12.))
                .padding_x(px(10.));
            input.set_sanitizer(Rc::new(|value| {
                value
                    .chars()
                    .filter(|ch| ch.is_ascii_digit())
                    .take(5)
                    .collect()
            }));
            input.set_on_submit(Rc::new(move |_input, _window, cx| {
                let _ = owner_local_port.update(cx, |this, cx| this.add_port_forward(cx));
            }));
            input
        });
        let owner_remote_port = owner.clone();
        let forward_remote_port_input = cx.new(|cx| {
            let mut input = LineInput::new("settings-forward-remote-port-input", "", cx)
                .placeholder(i18n::text("settings.remote_forward_remote_placeholder"))
                .fixed_width(px(88.))
                .text_size(px(12.))
                .padding_x(px(10.));
            input.set_sanitizer(Rc::new(|value| {
                value
                    .chars()
                    .filter(|ch| ch.is_ascii_digit())
                    .take(5)
                    .collect()
            }));
            input.set_on_submit(Rc::new(move |_input, _window, cx| {
                let _ = owner_remote_port.update(cx, |this, cx| this.add_port_forward(cx));
            }));
            input
        });
        let remote_code_input = cx.new(|cx| {
            let mut input = LineInput::new("settings-remote-code-input", "", cx)
                .placeholder(i18n::text("settings.remote_code_placeholder"))
                .fixed_width(px(92.))
                .text_size(px(12.))
                .padding_x(px(10.));
            input.set_sanitizer(Rc::new(|value| {
                value
                    .chars()
                    .filter(|ch| ch.is_ascii_digit())
                    .take(4)
                    .collect()
            }));
            input.set_on_submit(Rc::new(move |_input, _window, cx| {
                let _ = owner.update(cx, |this, cx| this.redeem_code(cx));
            }));
            input
        });
        Self {
            shell,
            section: SettingsSection::General,
            scroll: gpui::ScrollHandle::new(),
            updates,
            _updates_subscription: updates_subscription,
            editor_select_open: false,
            compact_layout: false,
            update_install_confirmation_open: false,
            remote_config: crossh_session::remote::load_config().unwrap_or_default(),
            remote_notice: None,
            lan_enabled: lan.enabled,
            lan_port: lan.port,
            lan_hosts: lan.hosts,
            lan_host: lan.selected_host,
            lan_host_select_open: false,
            lan_pairing: lan.pairing,
            lan_pairing_code: None,
            lan_pairing_code_expires_at: None,
            lan_error: lan.error,
            lan_busy: false,
            lan_code_busy: false,
            remote_code_input,
            remote_code_busy: false,
            forward_remote_select: None,
            forward_remote_select_open: false,
            forward_local_port_input,
            forward_remote_port_input,
            _shell_subscription: shell_subscription,
        }
    }

    fn shell_settings(&self, cx: &App) -> SettingsSnapshot {
        match self.shell.upgrade() {
            Some(shell) => {
                let shell = shell.read(cx);
                SettingsSnapshot {
                    language: shell.language_preference,
                    terminal: shell.terminal_settings.clone(),
                    updates: shell.update_settings.clone(),
                    workspace: shell.workspace_settings.clone(),
                }
            }
            None => settings::load(),
        }
    }

    pub(crate) fn port_forward_status(
        &self,
        remote: &str,
        rule: &crossh_session::remote::PortForwardRule,
        cx: &App,
    ) -> Option<crate::features::workspace::shell::port_forward::PortForwardStatus> {
        let shell = self.shell.upgrade()?;
        let shell = shell.read(cx);
        shell
            .port_forward_status
            .get(&(remote.to_string(), rule.clone()))
            .cloned()
    }

    pub(crate) fn write_to_shell(
        &self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut AppShell, &mut Context<AppShell>),
    ) {
        let _ = self.shell.update(cx, update);
    }

    /// 布尔设置行控件：内层 ToggleSwitch 以提交值 `on` 写入，外层命中区以
    /// 渲染时的 `!on` 写入；内层先 stop_propagation，避免点一次翻转两次。
    fn settings_toggle(
        &self,
        id: &'static str,
        hit_id: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        set: fn(&mut AppShell, bool, &mut Context<AppShell>),
    ) -> AnyElement {
        let entity = cx.entity();
        let inner = ToggleSwitch::new(id)
            .on(on)
            .on_toggle(move |value, _ev, _window, cx| {
                cx.stop_propagation();
                entity.update(cx, |this, cx| {
                    this.write_to_shell(cx, |shell, cx| set(shell, value, cx));
                });
            });
        toggle_hit_area(
            hit_id,
            inner,
            cx.listener(move |this, _ev, _window, cx| {
                this.write_to_shell(cx, |shell, cx| set(shell, !on, cx));
            }),
        )
    }

    fn select_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        if section == SettingsSection::Remote {
            self.remote_config = crossh_session::remote::load_config().unwrap_or_default();
            if self
                .forward_remote_select
                .as_deref()
                .is_some_and(|name| self.remote_config.find(name).is_none())
            {
                self.forward_remote_select = None;
            }
            self.forward_remote_select_open = false;
            self.refresh_lan_state();
        }
        self.section = section;
        self.scroll.set_offset(gpui::Point::new(px(0.), px(0.)));
        cx.notify();
    }

    fn render_general_settings(
        &self,
        settings: &SettingsSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact_layout = self.compact_layout;
        let mut languages = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .gap_2()
            .flex_wrap()
            .justify_end();
        for preference in LanguagePreference::ALL {
            let selected = preference == settings.language;
            languages = languages.child(settings_choice(
                format!("settings-language-{preference:?}"),
                i18n::preference_label(preference),
                selected,
                cx.listener(move |this, _ev, _window, cx| {
                    this.write_to_shell(cx, |shell, cx| shell.set_language(preference, cx));
                }),
            ));
        }

        div()
            .id("settings-general")
            .w_full()
            .flex()
            .flex_col()
            .child(settings_heading("settings.general"))
            .child(responsive_settings_row(
                i18n::text("settings.language"),
                i18n::text("settings.language_description"),
                languages.into_any_element(),
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.show_host_sidebar"),
                i18n::text("settings.show_host_sidebar_description"),
                self.settings_toggle(
                    "settings-general-host-sidebar-toggle",
                    "settings-general-host-sidebar-toggle-hit",
                    settings.workspace.show_host_sidebar,
                    cx,
                    AppShell::set_host_sidebar,
                ),
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.focus_follows_mouse"),
                i18n::text("settings.focus_follows_mouse_description"),
                self.settings_toggle(
                    "settings-general-focus-follows-mouse-toggle",
                    "settings-general-focus-follows-mouse-toggle-hit",
                    settings.workspace.focus_follows_mouse,
                    cx,
                    AppShell::set_focus_follows_mouse,
                ),
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.reduce_motion"),
                i18n::text("settings.reduce_motion_description"),
                self.settings_toggle(
                    "settings-general-reduce-motion-toggle",
                    "settings-general-reduce-motion-toggle-hit",
                    settings.workspace.reduce_motion,
                    cx,
                    AppShell::set_reduce_motion,
                ),
                compact_layout,
            ))
            .child(self.render_editor_settings_rows(settings, cx))
            .child(responsive_settings_row(
                i18n::text("settings.restore_general_defaults"),
                i18n::text("settings.restore_general_defaults_description"),
                restore_defaults_button(
                    "settings-general-restore-defaults",
                    "settings.restore_general_defaults",
                    cx,
                    AppShell::reset_general_settings,
                ),
                compact_layout,
            ))
            .into_any_element()
    }

    /// 外部编辑器设置：下拉选择框，选项来自自动检测的已安装编辑器。
    /// 点击展开时实时检测并生成菜单；「自动检测」清除覆盖，其余选项写入
    /// `editor_command`。
    fn render_editor_settings_rows(
        &self,
        settings: &SettingsSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact_layout = self.compact_layout;
        let configured = settings.workspace.editor_command.clone();
        let path_env = editor_launcher::effective_path();
        let detected =
            editor_launcher::detect_editors(&path_env, editor_launcher::executable_exists);

        let mut ids: Vec<String> = Vec::new();
        let mut options: Vec<SelectOption> = Vec::new();
        ids.push("auto".into());
        options.push(SelectOption::new(
            "auto",
            i18n::text("settings.editor_auto"),
        ));
        let mut seen = std::collections::HashSet::new();
        for path in detected {
            seen.insert(path.clone());
            ids.push(path.clone());
            options.push(SelectOption::new(
                path.clone(),
                editor_launcher::command_display_name(&path),
            ));
        }
        if let Some(cfg) = &configured
            && !seen.contains(cfg)
        {
            ids.push(cfg.clone());
            options.push(SelectOption::new(
                cfg.clone(),
                editor_launcher::command_display_name(cfg),
            ));
        }
        let selected_index = if configured.is_none() {
            Some(0)
        } else {
            configured
                .as_deref()
                .and_then(|c| ids.iter().position(|id| id == c))
        };

        let is_open = self.editor_select_open;
        let entity = cx.entity();
        let ids_for_select = ids.clone();
        let select = Select::new("settings-editor-select")
            .options(options)
            .selected(selected_index)
            .placeholder(i18n::text("settings.editor_auto"))
            .is_open(is_open)
            .on_toggle(cx.listener(|this, _ev, _window, cx| {
                this.editor_select_open = !this.editor_select_open;
                cx.notify();
            }))
            // on_select 只在提交（点击/Enter）时触发：方向键只移动高亮，不写设置。
            .on_select(move |idx, _window, cx| {
                entity.update(cx, |this, cx| {
                    this.editor_select_open = false;
                    if let Some(id) = ids_for_select.get(idx) {
                        if id == "auto" {
                            this.write_to_shell(cx, |shell, cx| shell.set_editor_command(None, cx));
                        } else {
                            let cmd = id.clone();
                            this.write_to_shell(cx, move |shell, cx| {
                                shell.set_editor_command(Some(cmd), cx);
                            });
                        }
                    }
                    cx.notify();
                });
            })
            .into_any_element();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(responsive_settings_row(
                i18n::text("settings.editor_command"),
                i18n::text("settings.editor_command_description"),
                select,
                compact_layout,
            ))
            .into_any_element()
    }

    fn render_terminal_settings(
        &self,
        settings: &SettingsSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact_layout = self.compact_layout;
        let entity = cx.entity();
        let notifications_toggle = ToggleSwitch::new("settings-terminal-notifications-toggle")
            .on(settings.terminal.notifications_enabled)
            .on_toggle(move |_on, _ev, _window, cx| {
                // 外层命中区 wrapper 挂了同一切换:阻止冒泡,避免点一次翻转两次。
                cx.stop_propagation();
                entity.update(cx, |this, cx| {
                    this.write_to_shell(cx, |shell, cx| shell.toggle_terminal_notifications(cx));
                });
            });
        let notifications = toggle_hit_area(
            "settings-terminal-notifications-toggle-hit",
            notifications_toggle,
            cx.listener(|this, _ev, _window, cx| {
                this.write_to_shell(cx, |shell, cx| shell.toggle_terminal_notifications(cx));
            }),
        );

        let font_size = settings.terminal.font_size.round() as u32;
        let font_control = Stepper::new("settings-font")
            .value(rust_i18n::t!("settings.pixels", value = font_size))
            .tooltips(
                i18n::text("settings.font_size"),
                i18n::text("settings.font_size"),
            )
            .on_decrease(cx.listener(|this, _ev, _window, cx| {
                this.write_to_shell(cx, |shell, cx| shell.adjust_font_size(-1.0, cx));
            }))
            .on_increase(cx.listener(|this, _ev, _window, cx| {
                this.write_to_shell(cx, |shell, cx| shell.adjust_font_size(1.0, cx));
            }));

        let scrollback_values = [500usize, 1000, 5000, 10000];
        let mut scrollback = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .gap_2()
            .flex_wrap()
            .justify_end();
        for value in scrollback_values {
            let selected = value == settings.terminal.scrollback;
            scrollback = scrollback.child(settings_choice(
                format!("settings-scrollback-{value}"),
                rust_i18n::t!("settings.lines", value = value).to_string(),
                selected,
                cx.listener(move |this, _ev, _window, cx| {
                    this.write_to_shell(cx, |shell, cx| shell.set_scrollback(value, cx));
                }),
            ));
        }

        div()
            .id("settings-terminal")
            .w_full()
            .flex()
            .flex_col()
            .child(settings_heading("settings.terminal"))
            .child(responsive_settings_row(
                i18n::text("settings.notifications"),
                i18n::text("settings.notifications_description"),
                notifications,
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.font_size"),
                i18n::text("settings.font_size_description"),
                font_control.into_any_element(),
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.scrollback"),
                i18n::text("settings.scrollback_description"),
                scrollback.into_any_element(),
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.restore_terminal_defaults"),
                i18n::text("settings.restore_terminal_defaults_description"),
                restore_defaults_button(
                    "settings-terminal-restore-defaults",
                    "settings.restore_terminal_defaults",
                    cx,
                    AppShell::reset_terminal_settings,
                ),
                compact_layout,
            ))
            .into_any_element()
    }

    fn render_updates_settings(
        &mut self,
        settings: &SettingsSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact_layout = self.compact_layout;
        self.updates.update(cx, |updates, _cx| {
            updates.set_settings(settings.updates.clone())
        });
        let status = self
            .updates
            .read_with(cx, |updates, _app| updates.status().clone());

        let entity = cx.entity();
        let startup_on = settings.updates.check_on_startup;
        let startup_toggle_inner = ToggleSwitch::new("settings-updates-startup-toggle")
            .on(startup_on)
            .on_toggle(move |on, _ev, _window, cx| {
                // 外层命中区 wrapper 挂了同一切换:阻止冒泡,避免点一次翻转两次。
                cx.stop_propagation();
                // 原实现读取 `!this.shell_settings(cx).updates.check_on_startup`;
                // 快照与 shell 状态在渲染时一致,新状态 `on` 与之等价,直接使用即可。
                entity.update(cx, |this, cx| {
                    this.write_to_shell(cx, |shell, cx| shell.set_update_check_on_startup(on, cx));
                });
            });
        let startup_toggle = toggle_hit_area(
            "settings-updates-startup-toggle-hit",
            startup_toggle_inner,
            cx.listener(move |this, _ev, _window, cx| {
                this.write_to_shell(cx, |shell, cx| {
                    shell.set_update_check_on_startup(!startup_on, cx)
                });
            }),
        );

        let (status_text, status_color) = update_status_presentation(&status);
        // 检查/下载中禁用刷新按钮:控制器 check() 本就会忽略这类点击,此处仅让禁用态可见。
        let check_disabled = matches!(
            status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. }
        );
        let status_control = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .max_w(px(SETTINGS_STATUS_TEXT_MAX_WIDTH))
                    .text_xs()
                    .text_color(status_color)
                    .child(SharedString::from(status_text)),
            )
            .child(settings_icon_button(
                "settings-updates-check",
                icons::IconName::RefreshCw,
                ButtonVariant::Secondary,
                check_disabled,
                i18n::text("settings.updates_check_now"),
                cx.listener(|this, _ev, _window, cx| {
                    this.updates.update(cx, |updates, cx| updates.check(cx));
                }),
            ));

        let mut content = div()
            .id("settings-updates")
            .w_full()
            .flex()
            .flex_col()
            .child(settings_heading("settings.updates"))
            .child(responsive_settings_row(
                i18n::text("settings.updates_check_on_startup"),
                i18n::text("settings.updates_check_on_startup_description"),
                startup_toggle,
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.updates_status"),
                i18n::text("settings.updates_status_description"),
                status_control.into_any_element(),
                compact_layout,
            ));

        match status {
            UpdateStatus::Available(candidate) => {
                content = content.child(render_update_available_row(candidate, compact_layout, cx));
            }
            UpdateStatus::Downloading {
                candidate,
                downloaded,
                total,
            } => {
                content = content.child(render_update_downloading_row(
                    candidate,
                    downloaded,
                    total,
                    compact_layout,
                ));
            }
            UpdateStatus::Ready { candidate, package } => {
                content = content.child(render_update_ready_row(
                    candidate,
                    package,
                    compact_layout,
                    cx,
                ));
            }
            _ => {}
        }

        content.into_any_element()
    }

    /// 安装前确认：安装即退出应用，一次误点不该直接终止所有会话。
    fn install_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_install_confirmation_open {
            return;
        }
        self.update_install_confirmation_open = true;
        let impact = self
            .updates
            .read_with(cx, |updates, _app| updates.daemon_impact());
        let answer = prompt_install_update(window, cx, impact);
        cx.spawn(async move |this, cx| {
            let confirmed = answer.await == Ok(0);
            let _ = this.update(cx, |this, cx| {
                this.update_install_confirmation_open = false;
                if confirmed {
                    this.install_update_now(cx);
                }
            });
        })
        .detach();
    }

    fn install_update_now(&mut self, cx: &mut Context<Self>) {
        match self.updates.update(cx, |updates, _cx| updates.install()) {
            Ok(()) => self.write_to_shell(cx, |shell, cx| shell.quit_for_update(cx)),
            Err(error) => {
                self.updates
                    .update(cx, |updates, _cx| updates.set_failed(error));
                cx.notify();
            }
        }
    }

    fn render_about_settings(&self) -> AnyElement {
        let compact_layout = self.compact_layout;
        let version = div()
            .text_sm()
            .text_color(theme::text())
            .child(SharedString::from(format!(
                "v{}",
                env!("CARGO_PKG_VERSION")
            )));
        let source = settings_link_button(
            "settings-about-source",
            i18n::text("settings.about_source_open"),
            |_, _window, cx| cx.open_url("https://github.com/xcrong/crossh"),
        );
        let license = settings_link_button(
            "settings-about-license",
            i18n::text("settings.about_license_open"),
            |_, _window, cx| cx.open_url("https://github.com/xcrong/crossh/blob/main/LICENSE"),
        );

        div()
            .id("settings-about")
            .w_full()
            .flex()
            .flex_col()
            .child(settings_heading("settings.about"))
            .child(
                div()
                    .w_full()
                    .py_3()
                    .flex()
                    .items_center()
                    .gap_4()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .w(px(SETTINGS_LOGO_SIZE))
                            .h(px(SETTINGS_LOGO_SIZE))
                            .flex_shrink_0()
                            .rounded(px(theme::RADIUS_MD))
                            .overflow_hidden()
                            .child(icons::logo(SETTINGS_LOGO_SIZE)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(SharedString::from("Crossh")),
                            )
                            .child(div().text_sm().text_color(theme::muted_text()).child(
                                SharedString::from(i18n::text("settings.about_description")),
                            )),
                    ),
            )
            .child(responsive_settings_row(
                i18n::text("settings.about_version"),
                i18n::text("settings.about_version_description"),
                version.into_any_element(),
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.about_source"),
                i18n::text("settings.about_source_description"),
                source,
                compact_layout,
            ))
            .child(responsive_settings_row(
                i18n::text("settings.about_license"),
                i18n::text("settings.about_license_description"),
                license,
                compact_layout,
            ))
            .into_any_element()
    }
}

#[path = "render.rs"]
mod render;

fn nav_button(
    id: &'static str,
    icon: icons::IconName,
    label: String,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    // 用共享 Button:自带键盘焦点环与 Enter/Space 触发,Ghost 无容器边框贴合侧栏列表。
    let icon_color = if selected {
        theme::accent()
    } else {
        theme::muted_text()
    };
    Button::new(id)
        .variant(ButtonVariant::Ghost)
        .size(ButtonSize::Medium)
        .selected(selected)
        .icon(
            icons::icon(icon, SETTINGS_ICON_SIZE)
                .text_color(icon_color)
                .hover(move |s| {
                    s.text_color(if selected {
                        theme::accent()
                    } else {
                        theme::text()
                    })
                }),
        )
        .label(label)
        .on_click(on_click)
        .into_any_element()
}

/// 设置页分段选择项：选中用 accent_soft 底 + accent 边，未选中 surface 底 + 细边。
fn settings_choice(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    // 用共享 Button:选中走 accent_soft/accent,未选中 surface 底 + 细边,自带焦点环。
    Button::new(id)
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Medium)
        .selected(selected)
        .label(label)
        .on_click(on_click)
        .into_any_element()
}

/// 「恢复默认」按钮：点击经主窗口对应 reset 方法写默认值并落盘（不触碰其他节）。
fn restore_defaults_button(
    id: &'static str,
    label_key: &'static str,
    cx: &mut Context<SettingsWindow>,
    reset: fn(&mut AppShell, &mut Context<AppShell>),
) -> AnyElement {
    Button::new(id)
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Medium)
        .label(i18n::text(label_key))
        .on_click(cx.listener(move |this, _ev, _window, cx| {
            this.write_to_shell(cx, reset);
        }))
        .into_any_element()
}

pub(crate) fn settings_heading(key: &str) -> AnyElement {
    div()
        .pb_3()
        .text_lg()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text())
        .child(SharedString::from(i18n::text(key)))
        .into_any_element()
}

fn render_update_available_row(
    candidate: UpdateCandidate,
    compact_layout: bool,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let version = candidate.version.to_string();
    let download = settings_icon_button(
        "settings-updates-download",
        icons::IconName::Download,
        ButtonVariant::Primary,
        false,
        i18n::text("settings.updates_download"),
        cx.listener(|this, _ev, _window, cx| {
            this.updates.update(cx, |updates, cx| updates.download(cx));
        }),
    );
    let mut actions = div().flex().items_center().gap_1().child(download);
    if let Some(release_url) = candidate.release_url.clone() {
        actions = actions.child(settings_icon_button(
            "settings-updates-release",
            icons::IconName::Link,
            ButtonVariant::Ghost,
            false,
            i18n::text("settings.updates_release"),
            move |_ev, _window, cx| cx.open_url(&release_url),
        ));
    }
    responsive_settings_row(
        rust_i18n::t!("settings.updates_available", version = version).to_string(),
        if candidate.notes.is_empty() {
            i18n::text("settings.updates_available_description")
        } else {
            candidate.notes
        },
        actions.into_any_element(),
        compact_layout,
    )
}

fn render_update_downloading_row(
    candidate: UpdateCandidate,
    downloaded: u64,
    total: u64,
    compact_layout: bool,
) -> AnyElement {
    let fraction = if total == 0 {
        0.
    } else {
        (downloaded as f32 / total as f32).clamp(0., 1.)
    };
    let title = rust_i18n::t!(
        "settings.updates_downloading",
        version = candidate.version.to_string()
    )
    .to_string();
    // ponytail:普通 div 进度条即可,无需 Progress widget。
    let bar = div().w_full().child(
        div()
            .w_full()
            .h(px(UPDATE_PROGRESS_TRACK_HEIGHT))
            .rounded_full()
            .bg(theme::raised())
            .child(
                div()
                    .h_full()
                    .w(relative(fraction))
                    .rounded_full()
                    .bg(theme::accent()),
            ),
    );
    let numbers = format!(
        "{} / {} · {:.0}%",
        format_update_bytes(downloaded),
        format_update_bytes(total),
        fraction * 100.
    );
    responsive_settings_row(
        title,
        i18n::text("settings.updates_downloading_description"),
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(bar)
            .child(
                div()
                    .text_xs()
                    .text_color(theme::muted_text())
                    .child(SharedString::from(numbers)),
            )
            .into_any_element(),
        compact_layout,
    )
}

fn render_update_ready_row(
    candidate: UpdateCandidate,
    package: PathBuf,
    compact_layout: bool,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let package_text = package.display().to_string();
    let install = settings_icon_button(
        "settings-updates-install",
        icons::IconName::RefreshCw,
        ButtonVariant::Primary,
        false,
        i18n::text("settings.updates_install"),
        cx.listener(|this, _ev, window, cx| this.install_update(window, cx)),
    );
    responsive_settings_row(
        rust_i18n::t!(
            "settings.updates_ready",
            version = candidate.version.to_string()
        )
        .to_string(),
        package_text,
        install,
        compact_layout,
    )
}

fn responsive_settings_row(
    label: String,
    description: String,
    control: AnyElement,
    compact: bool,
) -> AnyElement {
    let mut label = div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(theme::text())
                .child(SharedString::from(label)),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme::muted_text())
                .child(SharedString::from(description)),
        );
    let mut control = div()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .child(control);

    let row = if compact {
        label = label.w_full();
        control = control.w_full().justify_start();
        div()
            .w_full()
            .py_3()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .child(label)
            .child(control)
    } else {
        label = label
            .flex_basis(px(SETTINGS_ROW_LABEL_BASIS))
            .flex_grow_1()
            .flex_shrink_1();
        control = control
            .flex_basis(px(SETTINGS_ROW_CONTROL_BASIS))
            .flex_shrink_1()
            .justify_end();
        div()
            .w_full()
            .py_3()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_4()
            .child(label)
            .child(control)
    };

    row.border_b_1()
        .border_color(theme::border())
        .into_any_element()
}

fn settings_icon_button(
    id: impl Into<SharedString>,
    icon: icons::IconName,
    variant: ButtonVariant,
    disabled: bool,
    tooltip: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: SharedString = id.into();
    // Primary 底为 accent,图标须用 canvas 色才可读;禁用态用 faint 与按钮自身禁用色一致。
    let icon_color = if disabled {
        theme::faint_text()
    } else if matches!(variant, ButtonVariant::Primary) {
        theme::canvas()
    } else {
        theme::muted_text()
    };
    Button::new(id)
        .size(ButtonSize::Icon(px(theme::CONTROL_SM)))
        .variant(variant)
        .disabled(disabled)
        .icon(
            icons::icon(icon, SETTINGS_ICON_SIZE)
                .text_color(icon_color)
                .hover(move |style| {
                    style.text_color(if disabled {
                        theme::faint_text()
                    } else if matches!(variant, ButtonVariant::Primary) {
                        theme::canvas()
                    } else {
                        theme::text()
                    })
                }),
        )
        .tooltip(tooltip)
        .on_click(on_click)
        .into_any_element()
}

/// ToggleSwitch 本体只有 22px 高:外层 wrapper 补足到 CONTROL_MD 命中区并居中对齐,
/// 点击经冒泡/内层回调二选一处理(内层已 stop_propagation)。
fn toggle_hit_area(
    id: &'static str,
    toggle: ToggleSwitch,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .h(px(theme::CONTROL_MD))
        .flex()
        .items_center()
        .cursor_pointer()
        .child(toggle)
        .on_click(on_click)
        .into_any_element()
}

fn settings_link_button(
    id: &'static str,
    label: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    Button::new(id)
        .size(ButtonSize::Small)
        .variant(ButtonVariant::Link)
        .icon(icons::icon(icons::IconName::Link, SETTINGS_ICON_SIZE).text_color(theme::accent()))
        .label(label)
        .on_click(on_click)
        .into_any_element()
}

fn format_update_bytes(bytes: u64) -> String {
    const MB: f64 = 1024. * 1024.;
    const KB: f64 = 1024.;
    let value = bytes as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

fn update_status_presentation(status: &UpdateStatus) -> (String, gpui::Rgba) {
    match status {
        UpdateStatus::Idle => (
            i18n::text("settings.updates_not_checked"),
            theme::muted_text(),
        ),
        UpdateStatus::Checking => (i18n::text("settings.updates_checking"), theme::info()),
        UpdateStatus::UpToDate => (i18n::text("settings.updates_up_to_date"), theme::accent()),
        UpdateStatus::Available(candidate) => (
            rust_i18n::t!(
                "settings.updates_available_short",
                version = candidate.version.to_string()
            )
            .to_string(),
            theme::info(),
        ),
        UpdateStatus::Downloading { candidate, .. } => (
            rust_i18n::t!(
                "settings.updates_downloading_short",
                version = candidate.version.to_string()
            )
            .to_string(),
            theme::warning(),
        ),
        UpdateStatus::Ready { candidate, .. } => (
            rust_i18n::t!(
                "settings.updates_ready_short",
                version = candidate.version.to_string()
            )
            .to_string(),
            theme::accent(),
        ),
        UpdateStatus::Failed(error) => (error.summary_with_detail(), theme::danger()),
    }
}

/// 工作区切换写回 remote.toml 后，同步已打开的远端面板缓存。
pub(crate) fn refresh_remote_config_ui(cfg: &crossh_session::remote::RemoteConfig, cx: &mut App) {
    if let Some(window) = cx
        .windows()
        .iter()
        .find_map(|handle| handle.downcast::<SettingsWindow>())
    {
        let _ = window.update(cx, |settings, _window, cx| {
            settings.remote_config = cfg.clone();
            cx.notify();
        });
    }
}

/// 设置窗口当前是否打开（供侧栏按钮高亮）。
pub fn is_settings_window_open(cx: &App) -> bool {
    cx.windows()
        .iter()
        .any(|handle| handle.downcast::<SettingsWindow>().is_some())
}

/// 切换设置窗口：已存在则关闭，否则打开。
pub fn toggle_settings(shell: WeakEntity<AppShell>, cx: &mut Context<AppShell>) {
    if let Some(window) = cx
        .windows()
        .iter()
        .find_map(|handle| handle.downcast::<SettingsWindow>())
    {
        let _ = window.update(cx, |_, window, _| window.remove_window());
        cx.notify();
        return;
    }
    open_settings_section(shell, SettingsSection::General, cx);
}

/// 打开设置窗口并定位到指定页面（借鉴 Zed：复用已有窗口，否则新开独立窗口）。
/// 整体延迟到当前 effect cycle 结束：调用方可能在 AppShell 的更新回调里（如
/// 侧栏工作区菜单），立即复用已有窗口时 `shell.read(cx)` 会撞上仍持有的
/// 实体 lease 而 panic；同时避免在渲染/输入分发中途操作窗口列表。
pub fn open_settings_section(shell: WeakEntity<AppShell>, section: SettingsSection, cx: &mut App) {
    cx.defer(move |cx| {
        if let Some(window) = cx
            .windows()
            .iter()
            .find_map(|handle| handle.downcast::<SettingsWindow>())
        {
            let _ = window.update(cx, |settings, window, cx| {
                if let Some(shell) = shell.upgrade() {
                    settings.updates = shell.read(cx).updates.clone();
                }
                settings.shell = shell;
                settings.select_section(section, cx);
                window.activate_window();
            });
            return;
        }

        let bounds = Bounds::centered(
            None,
            Size {
                width: px(720.),
                height: px(540.),
            },
            cx,
        );
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from(i18n::text("settings.title"))),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(Size {
                    width: px(560.),
                    height: px(400.),
                }),
                ..Default::default()
            },
            move |window, cx| {
                let notify_shell = shell.clone();
                // 平台侧关闭（Cmd+W / 红按钮）时通知主窗口刷新按钮高亮。
                window.on_window_should_close(cx, move |_window, cx| {
                    let _ = notify_shell.update(cx, |_shell, cx| cx.notify());
                    true
                });
                cx.new(|cx| {
                    let mut settings = SettingsWindow::new(shell, cx);
                    settings.section = section;
                    settings
                })
            },
        )
        .detach_and_log_err(cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    use crate::features::updates::UpdateSettings;

    struct UpdateStatusObserver {
        _subscription: Subscription,
    }

    #[test]
    fn settings_layout_switches_at_compact_width() {
        // 断点由导航宽+标签/控件基底+间距推导并锁定数值,防止 token 漂移悄悄改变布局；
        // 最小窗口宽(560)必须落在紧凑侧。
        assert_eq!(SETTINGS_COMPACT_WIDTH, 684.);
        assert!(uses_compact_settings_layout(px(560.)));
        assert!(uses_compact_settings_layout(
            px(SETTINGS_COMPACT_WIDTH - 1.)
        ));
        assert!(!uses_compact_settings_layout(px(SETTINGS_COMPACT_WIDTH)));
    }

    #[test]
    fn update_bytes_format() {
        assert_eq!(format_update_bytes(0), "0 B");
        assert_eq!(format_update_bytes(512), "512 B");
        assert_eq!(format_update_bytes(2048), "2 KB");
        assert_eq!(format_update_bytes(7 * 1024 * 1024), "7.0 MB");
    }

    #[gpui::test]
    fn update_notifications_redraw_the_observing_view(cx: &mut gpui::TestAppContext) {
        let redraws = Rc::new(Cell::new(0));
        let (updates, observer) = cx.update(|cx| {
            let updates = cx.new(|_| UpdateController::new(UpdateSettings::default()));
            let observer = cx.new(|cx| UpdateStatusObserver {
                _subscription: observe_update_status(&updates, cx),
            });
            let redraws_for_observer = redraws.clone();
            cx.observe(&observer, move |_, _| {
                redraws_for_observer.set(redraws_for_observer.get() + 1);
            })
            .detach();

            (updates, observer)
        });
        cx.update(|cx| {
            updates.update(cx, |_, cx| cx.notify());
        });

        assert_eq!(redraws.get(), 1);
        drop(observer);
    }
}
