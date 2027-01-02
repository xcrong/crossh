//! 设置窗口的 Remote Crossh 面板：本机 daemon 的 LAN 开关/配对串与远端绑定管理。

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement, Styled,
    div, px,
};

use crate::features::workspace::shell::port_forward::PortForwardStatus;
use crossh_core::i18n;
use crossh_session::pairing_service::{
    PairingServiceError, is_valid_pair_code, publish_pairing_code, redeem_pairing_code,
};
use crossh_session::remote::{self, Pairing, PortForwardRule, RemoteBinding, RemoteConfig};
use crossh_ui::{icons, theme};
use crossh_ui_component::{
    Button, ButtonSize, ButtonVariant, Select, SelectOption, Stepper, ToggleSwitch,
};

use super::window::{SettingsWindow, settings_heading};

fn render_binding_row(
    binding: &RemoteBinding,
    is_active: bool,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let name = binding.name.clone();
    let use_name = name.clone();
    let remove_name = name.clone();
    let badge = if is_active {
        i18n::text("settings.remote_active")
    } else {
        i18n::text("settings.remote_use")
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .rounded(px(theme::RADIUS_MD))
        .bg(theme::raised())
        .px_3()
        .py_2()
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(div().text_color(theme::text()).child(name.clone()))
                .child(
                    div()
                        .text_color(theme::muted_text())
                        .text_size(px(12.))
                        .child(format!("{}:{}", binding.host, binding.port)),
                ),
        )
        .child(
            Button::new(format!("settings-remote-use-{name}"))
                .size(ButtonSize::Small)
                .variant(if is_active {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .label(badge)
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.use_remote(Some(use_name.clone()), cx);
                })),
        )
        .child(
            Button::new(format!("settings-remote-remove-{name}"))
                .size(ButtonSize::Small)
                .variant(ButtonVariant::Ghost)
                .label(i18n::text("settings.remote_remove"))
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.remove_remote(&remove_name, cx);
                })),
        )
        .into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForwardPortParseError {
    InvalidPort,
}

/// 解析设置页端口输入：仅接受 1..=65535 的十进制数字。
pub(crate) fn parse_forward_port(text: &str) -> Result<u16, ForwardPortParseError> {
    let port = text
        .trim()
        .parse::<u16>()
        .map_err(|_| ForwardPortParseError::InvalidPort)?;
    if port == 0 {
        return Err(ForwardPortParseError::InvalidPort);
    }
    Ok(port)
}

fn selected_forward_remote_name(cfg: &RemoteConfig, selected: &Option<String>) -> Option<String> {
    let exists = |name: &&String| cfg.remotes.iter().any(|binding| &binding.name == *name);
    selected
        .as_ref()
        .filter(exists)
        .cloned()
        .or_else(|| cfg.active.as_ref().filter(exists).cloned())
        .or_else(|| cfg.remotes.first().map(|binding| binding.name.clone()))
}

pub(crate) fn forward_status_text(status: &PortForwardStatus) -> String {
    match status {
        PortForwardStatus::WaitingForCapability => {
            i18n::text("settings.remote_forward_status_waiting")
        }
        PortForwardStatus::Unsupported => i18n::text("settings.remote_forward_status_unsupported"),
        PortForwardStatus::Starting => i18n::text("settings.remote_forward_status_starting"),
        PortForwardStatus::Running {
            local_addr,
            last_error,
        } => {
            let base = format!(
                "{} {local_addr}",
                i18n::text("settings.remote_forward_status_running")
            );
            match last_error {
                Some(error) => format!(
                    "{base} · {}",
                    rust_i18n::t!("settings.remote_forward_last_error", error = error.as_str())
                ),
                None => base,
            }
        }
        PortForwardStatus::Error(message) => format!(
            "{}: {message}",
            i18n::text("settings.remote_forward_status_error")
        ),
        PortForwardStatus::Invalid(message) => format!(
            "{}: {message}",
            i18n::text("settings.remote_forward_status_invalid")
        ),
    }
}

impl SettingsWindow {
    fn selected_forward_remote(&self) -> Option<String> {
        selected_forward_remote_name(&self.remote_config, &self.forward_remote_select)
    }

    fn render_forward_add_row(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.remote_config.remotes.is_empty() {
            return div()
                .w_full()
                .text_size(px(12.))
                .text_color(theme::muted_text())
                .child(i18n::text("settings.remote_forward_no_remote"))
                .into_any_element();
        }
        let selected = self.selected_forward_remote();
        let selected_index = selected.as_ref().and_then(|name| {
            self.remote_config
                .remotes
                .iter()
                .position(|b| &b.name == name)
        });
        let names: Vec<String> = self
            .remote_config
            .remotes
            .iter()
            .map(|binding| binding.name.clone())
            .collect();
        let options: Vec<SelectOption> = names
            .iter()
            .map(|name| SelectOption::new(name.clone(), name.clone()))
            .collect();
        let entity = cx.entity();
        let select = Select::new("settings-forward-remote-select")
            .options(options)
            .selected(selected_index)
            .placeholder(i18n::text("settings.remote_forward_remote"))
            .is_open(self.forward_remote_select_open)
            .on_toggle(cx.listener(|this, _ev, _window, cx| {
                this.forward_remote_select_open = !this.forward_remote_select_open;
                cx.notify();
            }))
            .on_select(move |idx, _window, cx| {
                let Some(name) = names.get(idx).cloned() else {
                    return;
                };
                entity.update(cx, |this, cx| {
                    this.forward_remote_select_open = false;
                    this.forward_remote_select = Some(name);
                    cx.notify();
                });
            });
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(select)
            .child(self.forward_local_port_input.clone())
            .child(self.forward_remote_port_input.clone())
            .child(
                Button::new("settings-forward-add")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Secondary)
                    .label(i18n::text("settings.remote_forward_add"))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.add_port_forward(cx);
                    })),
            )
            .into_any_element()
    }

    fn render_forward_rule_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div().w_full().flex().flex_col().gap_2();
        for binding in &self.remote_config.remotes {
            for rule in self.remote_config.forwards_for(&binding.name) {
                let name = binding.name.clone();
                let local_port = rule.local_port;
                let status = self
                    .port_forward_status(&name, rule, cx)
                    .unwrap_or(PortForwardStatus::WaitingForCapability);
                let status_color = match &status {
                    PortForwardStatus::Running { .. } => theme::accent(),
                    PortForwardStatus::Error(_) | PortForwardStatus::Invalid(_) => theme::danger(),
                    _ => theme::muted_text(),
                };
                let rule_text = rust_i18n::t!(
                    "settings.remote_forward_rule",
                    remote = name.as_str(),
                    local = rule.local_port,
                    remote_port = rule.remote_port
                )
                .to_string();
                let status_text = forward_status_text(&status);
                let remove_name = name.clone();
                rows = rows.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .rounded(px(theme::RADIUS_MD))
                        .bg(theme::raised())
                        .px_3()
                        .py_2()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_color(theme::text())
                                        .text_size(px(12.))
                                        .child(rule_text),
                                )
                                .child(
                                    div()
                                        .text_color(status_color)
                                        .text_size(px(11.))
                                        .child(status_text),
                                ),
                        )
                        .child(
                            Button::new(format!("settings-forward-remove-{name}-{local_port}"))
                                .size(ButtonSize::Small)
                                .variant(ButtonVariant::Ghost)
                                .label(i18n::text("settings.remote_forward_remove"))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.remove_port_forward(&remove_name, local_port, cx);
                                })),
                        ),
                );
            }
        }
        rows.into_any_element()
    }

    fn render_forward_errors(&self) -> Option<AnyElement> {
        if self.remote_config.port_forward_errors.is_empty() {
            return None;
        }
        let mut error_rows = div().w_full().flex().flex_col().gap_1();
        for error in &self.remote_config.port_forward_errors {
            let status = PortForwardStatus::Invalid(error.message.clone());
            let mut text = forward_status_text(&status);
            if let Some(remote) = &error.remote {
                text = format!("{remote}: {text}");
            }
            error_rows = error_rows.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::danger())
                    .child(text),
            );
        }
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text())
                        .child(i18n::text("settings.remote_forward_errors_title")),
                )
                .child(error_rows)
                .into_any_element(),
        )
    }

    fn render_port_forward_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("settings-remote-forward")
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::raised())
            .px_3()
            .py_3()
            .child(
                div()
                    .text_color(theme::text())
                    .child(i18n::text("settings.remote_forward_title")),
            )
            .child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(theme::muted_text())
                    .child(i18n::text("settings.remote_forward_hint")),
            )
            .child(self.render_forward_add_row(cx))
            .child(self.render_forward_rule_rows(cx))
            .children(self.render_forward_errors())
            .into_any_element()
    }

    pub(crate) fn add_port_forward(&mut self, cx: &mut Context<Self>) {
        let Some(remote_name) = self.selected_forward_remote() else {
            self.remote_notice = Some(i18n::text("settings.remote_forward_no_remote"));
            cx.notify();
            return;
        };
        let local_text = self.forward_local_port_input.read(cx).text();
        let remote_text = self.forward_remote_port_input.read(cx).text();
        let (Ok(local_port), Ok(remote_port)) = (
            parse_forward_port(&local_text),
            parse_forward_port(&remote_text),
        ) else {
            self.remote_notice = Some(i18n::text("settings.remote_forward_invalid_port"));
            cx.notify();
            return;
        };
        let mut cfg = remote::load_config().unwrap_or_default();
        if cfg.find(&remote_name).is_none() {
            self.remote_notice = Some(i18n::text("settings.remote_forward_no_remote"));
            cx.notify();
            return;
        }
        if cfg
            .forwards_for(&remote_name)
            .iter()
            .any(|rule| rule.local_port == local_port)
        {
            self.remote_notice = Some(i18n::text("settings.remote_forward_duplicate_port"));
            cx.notify();
            return;
        }
        let rule = PortForwardRule {
            local_port,
            remote_port,
        };
        if let Err(error) = cfg.add_port_forward(&remote_name, rule) {
            self.remote_notice = Some(error);
            cx.notify();
            return;
        }
        self.forward_local_port_input
            .update(cx, |input, cx| input.clear(cx));
        self.forward_remote_port_input
            .update(cx, |input, cx| input.clear(cx));
        self.forward_remote_select = Some(remote_name);
        self.persist_remote_config(cfg, Some(i18n::text("settings.remote_forward_added")), cx);
    }

    fn remove_port_forward(&mut self, name: &str, local_port: u16, cx: &mut Context<Self>) {
        let mut cfg = remote::load_config().unwrap_or_default();
        if !cfg.remove_port_forward(name, local_port) {
            cx.notify();
            return;
        }
        self.persist_remote_config(cfg, Some(i18n::text("settings.remote_forward_removed")), cx);
    }

    pub(crate) fn render_remote_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = &self.remote_config;
        let active = cfg.active.as_deref();
        let mut list = div().w_full().flex().flex_col().gap_2();
        for binding in &cfg.remotes {
            list = list.child(render_binding_row(
                binding,
                active == Some(binding.name.as_str()),
                cx,
            ));
        }

        div()
            .id("settings-remote")
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(settings_heading("settings.remote"))
            .child(self.render_lan_host_controls(cx))
            .child(self.render_remote_client_controls(cx))
            .children(self.remote_notice.clone().map(|notice| {
                div()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(theme::muted_text())
                    .child(notice)
            }))
            .child(list)
            .child(self.render_port_forward_controls(cx))
            .into_any_element()
    }

    /// daemon 所在设备的图形化控制：开关、端口与复制配对串。
    fn render_lan_host_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = self.lan_error.clone().unwrap_or_else(|| {
            if self.lan_busy {
                i18n::text("settings.remote_lan_pending")
            } else if self.lan_code_busy {
                i18n::text("settings.remote_code_generating")
            } else if self.lan_enabled {
                i18n::text("settings.remote_lan_on")
            } else {
                i18n::text("settings.remote_lan_off")
            }
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::raised())
            .px_3()
            .py_3()
            .child(
                div()
                    .text_color(theme::text())
                    .child(i18n::text("settings.remote_host_title")),
            )
            .child(
                div()
                    .w_full()
                    .text_color(theme::muted_text())
                    .child(i18n::text("settings.remote_host_hint")),
            )
            .child(self.render_lan_host_selector(cx))
            .child(self.render_lan_host_actions(cx))
            .children(self.render_lan_code_row(cx))
            .child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(theme::muted_text())
                    .child(status),
            )
            .into_any_element()
    }

    fn render_lan_host_selector(&self, cx: &mut Context<Self>) -> AnyElement {
        let options: Vec<SelectOption> = self
            .lan_hosts
            .iter()
            .map(|host| {
                let label = if host.interface.is_empty() {
                    host.host.clone()
                } else {
                    format!("{} ({})", host.host, host.interface)
                };
                SelectOption::new(host.host.clone(), label)
            })
            .collect();
        let selected_index = self
            .lan_hosts
            .iter()
            .position(|host| host.host == self.lan_host);
        let hosts = self.lan_hosts.clone();
        let entity = cx.entity();
        let select = Select::new("settings-remote-host-select")
            .options(options)
            .selected(selected_index)
            .placeholder(i18n::text("settings.remote_host_address"))
            .is_open(self.lan_host_select_open)
            .on_toggle(cx.listener(|this, _ev, _window, cx| {
                this.lan_host_select_open = !this.lan_host_select_open;
                cx.notify();
            }))
            .on_select(move |idx, _window, cx| {
                let Some(host) = hosts.get(idx).map(|h| h.host.clone()) else {
                    return;
                };
                entity.update(cx, |this, cx| {
                    this.lan_host_select_open = false;
                    if let Err(error) = remote::save_lan_host_selection(&host) {
                        this.lan_error = Some(error.to_string());
                    } else {
                        this.refresh_lan_state();
                    }
                    cx.notify();
                });
            });
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_color(theme::muted_text())
                    .text_size(px(12.))
                    .child(i18n::text("settings.remote_host_address")),
            )
            .child(select)
            .into_any_element()
    }

    fn render_lan_host_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                ToggleSwitch::new("settings-remote-lan-toggle")
                    .on(self.lan_enabled)
                    .on_toggle({
                        let entity = cx.entity();
                        move |value, _ev, _window, cx| {
                            entity.update(cx, |this, cx| this.toggle_lan(value, cx));
                        }
                    }),
            )
            .child(
                div()
                    .text_color(theme::text())
                    .child(i18n::text("settings.remote_lan_enable")),
            )
            .child(
                Stepper::new("settings-remote-lan-port")
                    .value(format!("{}", self.lan_port))
                    .on_decrease(cx.listener(|this, _ev, _window, cx| {
                        this.adjust_port(-1, cx);
                    }))
                    .on_increase(cx.listener(|this, _ev, _window, cx| {
                        this.adjust_port(1, cx);
                    })),
            )
            .children(self.lan_pairing.clone().map(|_| {
                Button::new("settings-remote-copy-pairing")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Secondary)
                    .icon(icons::icon(icons::IconName::Copy, 13.))
                    .label(i18n::text("settings.remote_copy_pairing"))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.copy_pairing(cx);
                    }))
            }))
            .children(self.lan_pairing.clone().map(|_| {
                Button::new("settings-remote-generate-code")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Secondary)
                    .label(i18n::text("settings.remote_generate_code"))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.generate_code(cx);
                    }))
            }))
            .into_any_element()
    }

    fn render_lan_code_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let code = self.active_pairing_code()?;
        Some(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_color(theme::accent())
                        .text_size(px(18.))
                        .child(code),
                )
                .child(
                    div()
                        .text_color(theme::muted_text())
                        .text_size(px(12.))
                        .child(i18n::text("settings.remote_code_valid")),
                )
                .child(
                    Button::new("settings-remote-copy-code")
                        .size(ButtonSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .icon(icons::icon(icons::IconName::Copy, 13.))
                        .label(i18n::text("settings.remote_copy_code"))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.copy_pairing_code(cx);
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_remote_client_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.remote_config.active.as_deref();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_color(theme::text())
                    .child(i18n::text("settings.remote_client_title")),
            )
            .child(
                div()
                    .w_full()
                    .text_color(theme::muted_text())
                    .child(i18n::text("settings.remote_hint")),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(self.remote_code_input.clone())
                    .child(
                        Button::new("settings-remote-use-code")
                            .size(ButtonSize::Small)
                            .variant(ButtonVariant::Secondary)
                            .label(i18n::text("settings.remote_use_code"))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.redeem_code(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("settings-remote-paste")
                            .size(ButtonSize::Small)
                            .variant(ButtonVariant::Secondary)
                            .icon(icons::icon(icons::IconName::Copy, 13.))
                            .label(i18n::text("settings.remote_paste"))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.import_pairing(cx);
                            })),
                    )
                    .child(
                        Button::new("settings-remote-local")
                            .size(ButtonSize::Small)
                            .variant(if active.is_none() {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            })
                            .label(i18n::text("settings.remote_use_local"))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.use_remote(None, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn refresh_lan_state(&mut self) {
        let state = remote::lan_ui_state();
        self.lan_enabled = state.enabled;
        self.lan_port = state.port;
        self.lan_hosts = state.hosts;
        self.lan_host = state.selected_host;
        if self.lan_pairing != state.pairing {
            self.lan_pairing_code = None;
            self.lan_pairing_code_expires_at = None;
        }
        self.lan_pairing = state.pairing;
        self.lan_error = state.error;
    }

    fn adjust_port(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.lan_busy || self.lan_enabled {
            return;
        }
        let next = (self.lan_port as i32 + delta).clamp(1024, u16::MAX as i32) as u16;
        self.lan_port = next;
        cx.notify();
    }

    /// 图形化切换本机 daemon 的 LAN 监听与配对凭证（复用 CLI 同款文件通道）。
    fn toggle_lan(&mut self, enable: bool, cx: &mut Context<Self>) {
        if self.lan_busy || enable == self.lan_enabled {
            return;
        }
        self.lan_busy = true;
        self.lan_error = None;
        self.lan_pairing_code = None;
        self.lan_pairing_code_expires_at = None;
        cx.notify();
        let port = self.lan_port;
        let task = crate::app::bootstrap::runtime().spawn(async move {
            let deadline = Instant::now() + Duration::from_secs(6);
            if enable {
                if let Err(error) = crossh_session::ensure_daemon().await {
                    return Err(error.to_string());
                }
                let cred = remote::generate_credentials(port).map_err(|e| e.to_string())?;
                let fingerprint = cred.fingerprint().map_err(|e| e.to_string())?;
                remote::clear_remote_error();
                remote::save_daemon_credentials(&cred).map_err(|e| e.to_string())?;
                loop {
                    if let Some(root) = crossh_core::config::config_root() {
                        if let Some(error) = remote::load_remote_error_in(&root) {
                            return Err(error);
                        }
                        if remote::load_active_lan_in(&root)
                            .is_some_and(|a| a.port == port && a.fingerprint == fingerprint)
                        {
                            return Ok(());
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err(i18n::text("settings.remote_lan_timeout"));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            } else {
                remote::clear_daemon_credentials().map_err(|e| e.to_string())?;
                loop {
                    let gone = crossh_core::config::config_root()
                        .map(|root| remote::load_active_lan_in(&root).is_none())
                        .unwrap_or(true);
                    if gone {
                        return Ok(());
                    }
                    if Instant::now() >= deadline {
                        return Err(i18n::text("settings.remote_lan_timeout"));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.lan_busy = false;
                this.refresh_lan_state();
                if let Err(message) = result {
                    this.lan_error = Some(message);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_pairing(&mut self, cx: &mut Context<Self>) {
        if let Some(uri) = self.lan_pairing.clone() {
            cx.write_to_clipboard(ClipboardItem::new_string(uri));
            self.remote_notice = Some(i18n::text("settings.remote_pairing_copied"));
            cx.notify();
        }
    }

    fn active_pairing_code(&self) -> Option<String> {
        let expires_at = self.lan_pairing_code_expires_at?;
        if unix_ms_now() >= expires_at {
            return None;
        }
        self.lan_pairing_code.clone()
    }

    fn copy_pairing_code(&mut self, cx: &mut Context<Self>) {
        match self.active_pairing_code() {
            Some(code) => {
                cx.write_to_clipboard(ClipboardItem::new_string(code));
                self.remote_notice = Some(i18n::text("settings.remote_code_copied"));
            }
            None if self.lan_pairing_code.is_some() => {
                self.lan_pairing_code = None;
                self.lan_pairing_code_expires_at = None;
                self.remote_notice = Some(i18n::text("settings.remote_code_expired"));
            }
            None => {}
        }
        cx.notify();
    }

    fn generate_code(&mut self, cx: &mut Context<Self>) {
        if self.lan_code_busy || self.lan_busy {
            return;
        }
        let Some(uri) = self.lan_pairing.clone() else {
            return;
        };
        self.lan_code_busy = true;
        self.lan_error = None;
        cx.notify();
        let task =
            crate::app::bootstrap::runtime().spawn(async move { publish_pairing_code(&uri).await });
        cx.spawn(async move |this, cx| {
            let result = task
                .await
                .unwrap_or_else(|error| Err(PairingServiceError::Network(error.to_string())));
            let expiry = result.as_ref().ok().map(|code| {
                let wait_ms = code.expires_at_unix_ms.saturating_sub(unix_ms_now());
                (code.code.clone(), Duration::from_millis(wait_ms))
            });
            let _ = this.update(cx, |this, cx| {
                this.lan_code_busy = false;
                match result {
                    Ok(code) => {
                        this.lan_pairing_code = Some(code.code);
                        this.lan_pairing_code_expires_at = Some(code.expires_at_unix_ms);
                        this.lan_error = None;
                    }
                    Err(error) => {
                        this.lan_error = Some(pairing_error_text(&error));
                    }
                }
                cx.notify();
            });
            if let Some((code_value, wait)) = expiry {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    if this.lan_pairing_code.as_deref() == Some(code_value.as_str()) {
                        this.lan_pairing_code = None;
                        this.lan_pairing_code_expires_at = None;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn redeem_code(&mut self, cx: &mut Context<Self>) {
        if self.remote_code_busy {
            return;
        }
        let code = self.remote_code_input.read(cx).text();
        if !is_valid_pair_code(&code) {
            self.remote_notice = Some(i18n::text("settings.remote_code_invalid"));
            cx.notify();
            return;
        }
        self.remote_code_busy = true;
        self.remote_notice = Some(i18n::text("settings.remote_code_redeeming"));
        cx.notify();
        let task =
            crate::app::bootstrap::runtime().spawn(async move { redeem_pairing_code(&code).await });
        cx.spawn(async move |this, cx| {
            let result = task
                .await
                .unwrap_or_else(|error| Err(PairingServiceError::Network(error.to_string())));
            let _ = this.update(cx, |this, cx| {
                this.remote_code_busy = false;
                match result {
                    Ok(pairing) => {
                        let name = pairing.host.clone();
                        let mut cfg = remote::load_config().unwrap_or_default();
                        cfg.add(RemoteBinding::from_pairing(name.clone(), &pairing));
                        cfg.active = Some(name.clone());
                        if let Err(error) = remote::save_config(&cfg) {
                            this.remote_notice = Some(error.to_string());
                            cx.notify();
                            return;
                        }
                        this.remote_config = cfg;
                        this.remote_code_input
                            .update(cx, |input, cx| input.clear(cx));
                        this.remote_notice = Some(i18n::text("settings.remote_imported"));
                        this.write_to_shell(cx, |shell, cx| {
                            shell.sync_remote_workspaces(cx);
                        });
                        let key = crate::features::workspace::shell::WorkspaceKey::Remote(name);
                        this.write_to_shell(cx, |shell, cx| {
                            shell.switch_workspace_by_key(&key, cx);
                        });
                    }
                    Err(error) => {
                        this.remote_notice = Some(pairing_error_text(&error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_pairing(&mut self, cx: &mut Context<Self>) {
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text().map(|s| s.to_string()))
            .unwrap_or_default();
        let pairing = match Pairing::parse(text.trim()) {
            Ok(pairing) => pairing,
            Err(_) => {
                let key = if text.trim().is_empty() {
                    "settings.remote_clipboard_empty"
                } else {
                    "settings.remote_invalid_pairing"
                };
                self.remote_notice = Some(i18n::text(key));
                cx.notify();
                return;
            }
        };
        let name = pairing.host.clone();
        let mut cfg = remote::load_config().unwrap_or_default();
        cfg.add(RemoteBinding::from_pairing(name.clone(), &pairing));
        cfg.active = Some(name.clone());
        self.persist_remote_config(cfg, Some(i18n::text("settings.remote_imported")), cx);
        let key = crate::features::workspace::shell::WorkspaceKey::Remote(name);
        self.write_to_shell(cx, |shell, cx| {
            shell.switch_workspace_by_key(&key, cx);
        });
    }

    fn use_remote(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let mut cfg = remote::load_config().unwrap_or_default();
        let name = name.filter(|name| cfg.remotes.iter().any(|r| &r.name == name));
        cfg.active = name.clone();
        let key = match &name {
            Some(name) => crate::features::workspace::shell::WorkspaceKey::Remote(name.clone()),
            None => crate::features::workspace::shell::WorkspaceKey::Local,
        };
        self.persist_remote_config(cfg, Some(i18n::text("settings.remote_saved")), cx);
        self.write_to_shell(cx, |shell, cx| {
            shell.switch_workspace_by_key(&key, cx);
        });
    }

    fn remove_remote(&mut self, name: &str, cx: &mut Context<Self>) {
        let mut cfg = remote::load_config().unwrap_or_default();
        cfg.remove(name);
        self.persist_remote_config(cfg, Some(i18n::text("settings.remote_saved")), cx);
    }

    fn persist_remote_config(
        &mut self,
        cfg: RemoteConfig,
        notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = remote::save_config(&cfg) {
            self.remote_notice = Some(error.to_string());
            cx.notify();
            return;
        }
        // 重新加载以清空旧配置诊断并保持界面与磁盘一致。
        self.remote_config = remote::load_config().unwrap_or(cfg);
        self.remote_notice = notice;
        self.write_to_shell(cx, |shell, cx| {
            shell.sync_remote_workspaces(cx);
        });
        cx.notify();
    }
}

fn pairing_error_text(error: &PairingServiceError) -> String {
    match error {
        PairingServiceError::InvalidCode => i18n::text("settings.remote_code_invalid"),
        PairingServiceError::NotFound => i18n::text("settings.remote_code_not_found"),
        PairingServiceError::RateLimited => i18n::text("settings.remote_code_rate_limited"),
        PairingServiceError::InvalidUri(_)
        | PairingServiceError::InvalidRequest(_)
        | PairingServiceError::Unavailable
        | PairingServiceError::Http(_)
        | PairingServiceError::Network(_)
        | PairingServiceError::Storage(_)
        | PairingServiceError::InvalidResponse(_) => {
            i18n::text("settings.remote_code_service_error")
        }
    }
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    #[test]
    fn forward_port_input_validation_rejects_zero_overflow_and_garbage() {
        assert_eq!(parse_forward_port("1"), Ok(1));
        assert_eq!(parse_forward_port(" 3417 "), Ok(3417));
        assert_eq!(parse_forward_port("65535"), Ok(65535));
        for bad in ["", "0", "65536", "99999", "abc", "12x", "-1"] {
            assert_eq!(
                parse_forward_port(bad),
                Err(ForwardPortParseError::InvalidPort),
                "input {bad:?}"
            );
        }
    }

    #[test]
    fn forward_status_text_covers_all_gui_states() {
        let local_addr = SocketAddr::from(([127, 0, 0, 1], 3417));
        for status in [
            PortForwardStatus::WaitingForCapability,
            PortForwardStatus::Unsupported,
            PortForwardStatus::Starting,
            PortForwardStatus::Running {
                local_addr,
                last_error: None,
            },
            PortForwardStatus::Running {
                local_addr,
                last_error: Some("remote refused".into()),
            },
            PortForwardStatus::Error("address in use".into()),
            PortForwardStatus::Invalid("bad rule".into()),
        ] {
            let text = forward_status_text(&status);
            assert!(!text.is_empty(), "status text empty for {status:?}");
        }
        let running = forward_status_text(&PortForwardStatus::Running {
            local_addr,
            last_error: Some("remote refused".into()),
        });
        assert!(running.contains("127.0.0.1:3417"));
        assert!(running.contains("remote refused"));
    }

    #[test]
    fn selected_forward_remote_falls_back_to_active_then_first() {
        let mut cfg = RemoteConfig::default();
        let mac = RemoteBinding {
            name: "mac".into(),
            host: "192.168.0.101".into(),
            port: 42731,
            fingerprint: "f".repeat(64),
            token: "t".repeat(64),
        };
        let linux = RemoteBinding {
            name: "linux".into(),
            ..mac.clone()
        };
        cfg.add(mac);
        cfg.add(linux);
        assert_eq!(
            selected_forward_remote_name(&cfg, &None).as_deref(),
            Some("mac")
        );
        cfg.active = Some("linux".into());
        assert_eq!(
            selected_forward_remote_name(&cfg, &None).as_deref(),
            Some("linux")
        );
        assert_eq!(
            selected_forward_remote_name(&cfg, &Some("mac".into())).as_deref(),
            Some("mac")
        );
        assert_eq!(
            selected_forward_remote_name(&cfg, &Some("gone".into())).as_deref(),
            Some("linux")
        );
    }
}
