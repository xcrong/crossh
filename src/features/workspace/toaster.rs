use std::time::Duration;

use gpui::IntoElement;

pub(crate) use crossh_ui_component::ToastTone;

/// 同时在屏的最大提示数：再多就遮挡状态栏，超出时优先挤掉非 Error。
const MAX_ACTIVE_TOASTS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToastNotice {
    pub(crate) message: String,
    pub(crate) tone: ToastTone,
}

impl ToastNotice {
    pub(crate) fn new(message: impl Into<String>, tone: ToastTone) -> Self {
        Self {
            message: message.into(),
            tone,
        }
    }

    /// Error/Warning 给足读完时间，Success/Info 沿用原来的短停留。
    pub(crate) fn duration(&self) -> Duration {
        match self.tone {
            ToastTone::Error => Duration::from_secs(5),
            ToastTone::Warning => Duration::from_secs(4),
            ToastTone::Success | ToastTone::Info => Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveToast {
    pub(crate) id: u64,
    pub(crate) notice: ToastNotice,
}

#[derive(Debug, Default)]
pub(crate) struct ToasterState {
    queue: Vec<ActiveToast>,
    next_id: u64,
}

impl ToasterState {
    pub(crate) fn show(&mut self, notice: ToastNotice) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.queue.len() >= MAX_ACTIVE_TOASTS {
            // 队列满时先挤掉最旧的非 Error，避免一条错误提示被后续成功提示静默顶没。
            let evict = self
                .queue
                .iter()
                .position(|active| active.notice.tone != ToastTone::Error)
                .unwrap_or(0);
            self.queue.remove(evict);
        }
        self.queue.push(ActiveToast { id, notice });
        id
    }

    pub(crate) fn toasts(&self) -> &[ActiveToast] {
        &self.queue
    }

    pub(crate) fn dismiss(&mut self, id: u64) -> bool {
        match self.queue.iter().position(|active| active.id == id) {
            Some(index) => {
                self.queue.remove(index);
                true
            }
            None => false,
        }
    }
}

impl super::shell::AppShell {
    pub(crate) fn show_toast(&mut self, notice: ToastNotice, cx: &mut gpui::Context<Self>) {
        let duration = notice.duration();
        let toast_id = self.workspace.toaster.show(notice);
        // 每条提示各挂一个定时任务：单槽任务会随下一条到达被替换，队列里其余提示就永不自动消失。
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(duration).await;
            let _ = weak.update(cx, |this, cx| {
                if this.workspace.toaster.dismiss(toast_id) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn render_toaster(&self, cx: &mut gpui::Context<Self>) -> Option<gpui::AnyElement> {
        let toasts = self.workspace.toaster.toasts();
        if toasts.is_empty() {
            return None;
        }
        let elements = toasts
            .iter()
            .map(|active| {
                let toast_id = active.id;
                crossh_ui_component::Toast::new(active.notice.message.clone())
                    .tone(active.notice.tone)
                    .id(format!("toast-dismiss-{toast_id}"))
                    .on_dismiss(cx.listener(move |this, _ev, _window, cx| {
                        cx.stop_propagation();
                        if this.workspace.toaster.dismiss(toast_id) {
                            cx.notify();
                        }
                    }))
            })
            .collect();
        Some(crossh_ui_component::Toaster::new(elements).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{ToastNotice, ToastTone, ToasterState};

    #[test]
    fn toaster_queues_toasts_and_keeps_error_when_full() {
        let mut state = ToasterState::default();
        let error_id = state.show(ToastNotice::new("failed", ToastTone::Error));
        let success_id = state.show(ToastNotice::new("done", ToastTone::Success));
        state.show(ToastNotice::new("note", ToastTone::Info));
        // 队列满：新提示先挤掉最旧的非 Error，Error 不被静默顶没。
        state.show(ToastNotice::new("careful", ToastTone::Warning));
        let messages: Vec<_> = state
            .toasts()
            .iter()
            .map(|active| active.notice.message.as_str())
            .collect();
        assert_eq!(messages, ["failed", "note", "careful"]);
        // 被挤掉的过期 dismiss 无效。
        assert!(!state.dismiss(success_id));
        assert_eq!(state.toasts().len(), 3);
        // 存活的 Error 可按 id 关闭。
        assert!(state.dismiss(error_id));
        assert_eq!(state.toasts().len(), 2);
    }

    #[test]
    fn toast_duration_varies_by_tone() {
        assert_eq!(
            ToastNotice::new("x", ToastTone::Error).duration(),
            Duration::from_secs(5)
        );
        assert_eq!(
            ToastNotice::new("x", ToastTone::Warning).duration(),
            Duration::from_secs(4)
        );
        assert_eq!(
            ToastNotice::new("x", ToastTone::Success).duration(),
            Duration::from_secs(2)
        );
        assert_eq!(
            ToastNotice::new("x", ToastTone::Info).duration(),
            Duration::from_secs(2)
        );
    }
}
