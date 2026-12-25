//! 设置窗口的 Remote Crossh 面板：本机 daemon 的 LAN 开关/配对串与远端绑定管理。

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement, Styled,
    div, px,
};

use crossh_core::i18n;
use crossh_session::remote::{self, Pairing, RemoteBinding, RemoteConfig};
use crossh_ui::{icons, theme};
use crossh_ui_component::{Button, ButtonSize, ButtonVariant, Stepper, ToggleSwitch};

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

impl SettingsWindow {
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
            .into_any_element()
    }

    /// daemon 所在设备的图形化控制：开关、端口与复制配对串。
    fn render_lan_host_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = self.lan_error.clone().unwrap_or_else(|| {
            if self.lan_busy {
                i18n::text("settings.remote_lan_pending")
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
            .child(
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
                    })),
            )
            .child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(theme::muted_text())
                    .child(status),
            )
            .into_any_element()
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

    fn refresh_lan_state(&mut self) {
        let state = remote::lan_ui_state();
        self.lan_enabled = state.enabled;
        self.lan_port = state.port;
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
        self.remote_config = cfg;
        self.remote_notice = notice;
        self.write_to_shell(cx, |shell, cx| {
            shell.sync_remote_workspaces(cx);
        });
        cx.notify();
    }
}
