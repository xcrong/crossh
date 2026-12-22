//! 状态栏更新指示器（检查 → 下载 → 重启）的外壳侧行为。
//!
//! 状态与网络行为归 `features::updates`；本模块只把指示器点击翻译成动作，
//! 并在用户主动发起的检查 / 下载落地时补一次 toast。

use gpui::{Context, Window};

use crate::features::updates::{UpdateNoticeKind, UpdateStatus, prompt_install_update};
use crate::features::workspace::toaster::{ToastNotice, ToastTone};
use crossh_core::i18n;

use super::AppShell;

impl AppShell {
    /// 指示器点击：按当前状态检查 / 下载 / 重启安装。
    pub(crate) fn activate_update_indicator(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let status = self
            .updates
            .read_with(cx, |updates, _app| updates.status().clone());
        match status {
            // 进行中：按钮同时是 disabled，这里只做防御。
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } => {}
            UpdateStatus::Available(_) => {
                self.update_notice.request(UpdateNoticeKind::Downloaded);
                self.updates.update(cx, |updates, cx| updates.download(cx));
            }
            UpdateStatus::Ready { .. } => self.request_install_downloaded_update(window, cx),
            UpdateStatus::Idle | UpdateStatus::UpToDate | UpdateStatus::Failed(_) => {
                self.update_notice.request(UpdateNoticeKind::UpToDate);
                self.updates.update(cx, |updates, cx| updates.check(cx));
            }
        }
    }

    /// 更新状态变化：刷新外壳（状态栏指示器），并结算用户主动操作的提示。
    pub(crate) fn sync_update_status(&mut self, cx: &mut Context<Self>) {
        let status = self
            .updates
            .read_with(cx, |updates, _app| updates.status().clone());
        if let UpdateStatus::Available(candidate) = &status {
            // 发现新版本只靠状态栏图标颜色太容易错过：按版本在本会话提示一次。
            let version = candidate.version.to_string();
            if self.update_available_notified.as_deref() != Some(version.as_str()) {
                self.update_available_notified = Some(version.clone());
                self.show_toast(
                    ToastNotice::new(
                        rust_i18n::t!("settings.updates_available", version = version).to_string(),
                        ToastTone::Info,
                    ),
                    cx,
                );
            }
        }
        let notice = self.update_notice.resolve(&status);
        let toast = match notice {
            Some(UpdateNoticeKind::UpToDate) => Some(ToastNotice::new(
                i18n::text("settings.updates_up_to_date"),
                ToastTone::Success,
            )),
            Some(UpdateNoticeKind::Downloaded) => Some(ToastNotice::new(
                i18n::text("toast.update_downloaded"),
                ToastTone::Success,
            )),
            None => None,
        };
        if let Some(toast) = toast {
            self.show_toast(toast, cx);
        }
        cx.notify();
    }

    /// 安装前确认：安装会退出应用终止所有会话，一次误点不该直接杀掉正在跑的任务。
    pub(crate) fn request_install_downloaded_update(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.update_install_confirmation_open || self.shutdown_in_progress {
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
                    this.install_downloaded_update(cx);
                }
            });
        })
        .detach();
    }

    /// 安装已下载的更新并退出，由 updater 子进程替换应用本体。
    fn install_downloaded_update(&mut self, cx: &mut Context<Self>) {
        match self.updates.update(cx, |updates, _cx| updates.install()) {
            Ok(()) => self.quit_for_update(cx),
            Err(error) => {
                self.updates
                    .update(cx, |updates, _cx| updates.set_failed(error));
                cx.notify();
            }
        }
    }
}
