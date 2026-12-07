//! 工作区状态点/徽标的业务颜色映射。
//!
//! 组件库的 `StatusDot` 只消费颜色;状态到颜色的语义映射统一收敛在本模块，
//! 保证侧栏主机列表与本地标签条的状态点颜色一致。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::Rgba;

use crossh_core::i18n;
use crossh_session::workspace::PaneId;
use crossh_terminal::{ConnState, ProgramKind, ProgramState, ProgramStatus};
use crossh_ui::{icons, theme};

/// 连接状态的状态点颜色（侧栏主机列表与远程标签条共用）。
pub(crate) fn conn_state_dot_color(state: &Option<ConnState>) -> Rgba {
    match state {
        None => theme::faint_text(),
        Some(ConnState::Connecting) => theme::warning(),
        Some(ConnState::Connected) => theme::accent(),
        Some(ConnState::Error(_)) => theme::danger(),
        Some(ConnState::Closed) => theme::faint_text(),
    }
}

/// 本地会话标签状态点颜色：有命令在运行时优先显示警示色（连接色不再生效）。
pub(crate) fn local_tab_dot_color(state: &Option<ConnState>, command_running: bool) -> Rgba {
    if command_running {
        return theme::warning();
    }
    conn_state_dot_color(state)
}

/// OSC 7501 程序状态的标签状态点颜色，优先级高于连接/命令运行色。
/// `idle`/无状态返回 `None`，调用方回落到 [`local_tab_dot_color`]。
pub(crate) fn program_status_dot_color(status: &Option<ProgramStatus>) -> Option<Rgba> {
    match status.as_ref().map(|s| s.state) {
        Some(ProgramState::Working) => Some(theme::accent()),
        Some(ProgramState::Blocked) => Some(theme::warning()),
        Some(ProgramState::Done) => Some(theme::accent()),
        Some(ProgramState::Error) => Some(theme::danger()),
        Some(ProgramState::Idle) | None => None,
    }
}

/// 程序状态徽标：`working` 转圈、`blocked` 待处理、`error` 三角、`done` 对勾。
/// 无状态/`idle` 返回 `None`（不画徽标，老路径保留）。
pub(crate) fn program_status_badge_icon(status: &Option<ProgramStatus>) -> Option<icons::IconName> {
    match status.as_ref().map(|s| s.state) {
        Some(ProgramState::Working) => Some(icons::IconName::RefreshCw),
        Some(ProgramState::Blocked) => Some(icons::IconName::Clock),
        Some(ProgramState::Error) => Some(icons::IconName::ShieldAlert),
        Some(ProgramState::Done) => Some(icons::IconName::Check),
        Some(ProgramState::Idle) | None => None,
    }
}

/// `working/blocked` 且带进度时拼在标签后的进度后缀（如 `" 40%"`）。
pub(crate) fn program_status_progress_suffix(status: &Option<ProgramStatus>) -> Option<String> {
    let status = status.as_ref()?;
    if matches!(status.state, ProgramState::Working | ProgramState::Blocked) {
        status.progress.map(|p| format!(" {p}%"))
    } else {
        None
    }
}

pub(crate) fn program_state_label(state: ProgramState) -> String {
    match state {
        ProgramState::Working => i18n::text("tab.status.working"),
        ProgramState::Blocked => i18n::text("tab.status.blocked"),
        ProgramState::Done => i18n::text("tab.status.done"),
        ProgramState::Error => i18n::text("tab.status.error"),
        ProgramState::Idle => i18n::text("tab.status.working"),
    }
}

pub(crate) fn program_kind_label(kind: ProgramKind) -> String {
    match kind {
        ProgramKind::Permission => i18n::text("tab.program.kind.permission"),
        ProgramKind::Question => i18n::text("tab.program.kind.question"),
        ProgramKind::Auth => i18n::text("tab.program.kind.auth"),
    }
}

/// Tab 标签后缀（不带 app）：当标题本体已是 app 名时用，避免
/// `opencode opencode:进行中` 这类重复；`idle` 回退 `None`。
pub(crate) fn program_status_state_suffix(status: &Option<ProgramStatus>) -> Option<String> {
    let inner = status.as_ref()?;
    if matches!(inner.state, ProgramState::Idle) {
        return None;
    }
    let state_label = program_state_label(inner.state);
    let progress = if matches!(inner.state, ProgramState::Working | ProgramState::Blocked) {
        inner.progress.map(|p| format!(" {p}%")).unwrap_or_default()
    } else {
        String::new()
    };
    Some(format!(" {state_label}{progress}"))
}

/// Tab 标签后缀：` app:state p%`（无 `app` 只显示状态名，无状态回退 `None`）。
/// 标题本体已是 app 名时调用方改用 [`program_status_state_suffix`] 去重。
pub(crate) fn program_status_label_suffix(status: &Option<ProgramStatus>) -> Option<String> {
    let inner = status.as_ref()?;
    if matches!(inner.state, ProgramState::Idle) {
        return None;
    }
    let state_label = program_state_label(inner.state);
    let progress = if matches!(inner.state, ProgramState::Working | ProgramState::Blocked) {
        inner.progress.map(|p| format!(" {p}%")).unwrap_or_default()
    } else {
        String::new()
    };
    match inner.app.as_deref().filter(|app| !app.is_empty()) {
        Some(app) => Some(format!(" {app}:{state_label}{progress}")),
        None => Some(format!(" {state_label}{progress}")),
    }
}

/// OSC 7501 状态的标签悬停提示：优先展示程序上报的 msg，否则退回状态名。
pub(crate) fn program_status_tooltip(status: &Option<ProgramStatus>) -> Option<String> {
    let status = status.as_ref()?;
    let label = match status.state {
        ProgramState::Working => i18n::text("tab.status.working"),
        ProgramState::Blocked => i18n::text("tab.status.blocked"),
        ProgramState::Done => i18n::text("tab.status.done"),
        ProgramState::Error => i18n::text("tab.status.error"),
        ProgramState::Idle => return None,
    };
    Some(match &status.msg {
        Some(msg) if !msg.is_empty() => format!("{label}: {msg}"),
        _ => label,
    })
}

/// Hover 卡全量字段（`app/state/kind/progress/title/msg` 纯文本渲染，不解释 OSC）。
pub(crate) fn program_status_hover_card(status: &Option<ProgramStatus>) -> Option<String> {
    let status = status.as_ref()?;
    if matches!(status.state, ProgramState::Idle) {
        return None;
    }
    let mut lines = Vec::new();
    if let Some(app) = status.app.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("{}: {app}", i18n::text("tab.program.hover.app")));
    }
    lines.push(format!(
        "{}: {}",
        i18n::text("tab.program.hover.state"),
        program_state_label(status.state)
    ));
    if let Some(kind) = status.kind {
        lines.push(format!(
            "{}: {}",
            i18n::text("tab.program.hover.kind"),
            program_kind_label(kind)
        ));
    }
    if let Some(progress) = status.progress {
        lines.push(format!(
            "{}: {progress}%",
            i18n::text("tab.program.hover.progress")
        ));
    }
    if let Some(title) = status.title.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!(
            "{}: {title}",
            i18n::text("tab.program.hover.title")
        ));
    }
    if let Some(msg) = status.msg.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("{}: {msg}", i18n::text("tab.program.hover.msg")));
    }
    Some(lines.join("\n"))
}

/// 新的 `blocked/done/error` 首达发通知；`working/progress/idle` 不发。
pub(crate) fn should_notify(old: Option<&ProgramStatus>, new: Option<&ProgramStatus>) -> bool {
    let Some(new) = new else {
        return false;
    };
    if !matches!(
        new.state,
        ProgramState::Blocked | ProgramState::Done | ProgramState::Error
    ) {
        return false;
    }
    match old {
        None => true,
        Some(old) => {
            old.state != new.state
                || old.id != new.id
                || (old.state != new.state && old.app != new.app)
        }
    }
}

/// 通知去重键：`program-status:{pane}:{id_or_root}`，5 秒同 key 合并。
pub(crate) fn throttle_key(pane_id: PaneId, id: Option<&str>) -> String {
    format!(
        "program-status:{}:{}",
        pane_id.0,
        id.filter(|s| !s.is_empty()).unwrap_or("root")
    )
}

/// 通知 tag（与 `throttle_key` 同格式，供点击跳转解析）。
pub(crate) fn program_notification_tag(pane_id: PaneId, id: Option<&str>) -> String {
    throttle_key(pane_id, id)
}

/// 5 秒窗口限频状态机（GUI 侧纯模块，daemon 不知 focus）。
#[derive(Default)]
pub(crate) struct NotifyThrottle {
    last: HashMap<String, Instant>,
}

impl NotifyThrottle {
    pub(crate) fn should_send(&mut self, key: &str, now: Instant) -> bool {
        const WINDOW: Duration = Duration::from_secs(5);
        match self.last.get(key) {
            Some(last) if now.duration_since(*last) < WINDOW => false,
            _ => {
                self.last.insert(key.to_string(), now);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NotifyThrottle, program_kind_label, program_state_label};
    use super::{
        conn_state_dot_color, local_tab_dot_color, program_status_badge_icon,
        program_status_dot_color, program_status_hover_card, program_status_label_suffix,
        program_status_progress_suffix, program_status_state_suffix, should_notify, throttle_key,
    };

    use crossh_terminal::{ConnState, ProgramKind, ProgramState, ProgramStatus};
    use crossh_ui::{icons, theme};

    #[test]
    fn conn_state_dot_maps_all_branches() {
        assert_eq!(conn_state_dot_color(&None), theme::faint_text());
        assert_eq!(
            conn_state_dot_color(&Some(ConnState::Connecting)),
            theme::warning()
        );
        assert_eq!(
            conn_state_dot_color(&Some(ConnState::Connected)),
            theme::accent()
        );
        assert_eq!(
            conn_state_dot_color(&Some(ConnState::Error("boom".into()))),
            theme::danger()
        );
        assert_eq!(
            conn_state_dot_color(&Some(ConnState::Closed)),
            theme::faint_text()
        );
    }

    #[test]
    fn local_tab_dot_prefers_warning_while_command_runs() {
        assert_eq!(
            local_tab_dot_color(&Some(ConnState::Connected), true),
            theme::warning()
        );
        assert_eq!(
            local_tab_dot_color(&Some(ConnState::Connected), false),
            theme::accent()
        );
        assert_eq!(local_tab_dot_color(&None, true), theme::warning());
    }

    fn status(state: ProgramState, progress: Option<u8>) -> Option<ProgramStatus> {
        Some(ProgramStatus {
            state,
            app: None,
            msg: None,
            progress,
            id: None,
            kind: None,
            title: None,
            source: crossh_terminal::ProgramSource::Osc7501,
        })
    }

    fn full_status() -> Option<ProgramStatus> {
        Some(ProgramStatus {
            state: ProgramState::Blocked,
            app: Some("deploy".into()),
            msg: Some("Approve rollout".into()),
            progress: Some(40),
            id: Some("eu-west".into()),
            kind: Some(ProgramKind::Permission),
            title: Some("Deploy v2".into()),
            source: crossh_terminal::ProgramSource::Osc7501,
        })
    }

    #[test]
    fn program_status_dot_maps_states() {
        assert_eq!(
            program_status_dot_color(&status(ProgramState::Working, None)),
            Some(theme::accent())
        );
        assert_eq!(
            program_status_dot_color(&status(ProgramState::Blocked, None)),
            Some(theme::warning())
        );
        assert_eq!(
            program_status_dot_color(&status(ProgramState::Done, None)),
            Some(theme::accent())
        );
        assert_eq!(
            program_status_dot_color(&status(ProgramState::Error, None)),
            Some(theme::danger())
        );
        // idle 与无状态回落到普通连接/命令色
        assert_eq!(
            program_status_dot_color(&status(ProgramState::Idle, None)),
            None
        );
        assert_eq!(program_status_dot_color(&None), None);
    }

    #[test]
    fn program_status_dot_overrides_command_running() {
        // 程序状态优先于命令运行色：blocked 即便 ALT_SCREEN 也不被覆盖
        let dot = program_status_dot_color(&status(ProgramState::Blocked, None));
        assert_eq!(dot, Some(theme::warning()));
    }

    #[test]
    fn program_status_progress_suffix_for_working_and_blocked() {
        assert_eq!(
            program_status_progress_suffix(&status(ProgramState::Working, Some(40))),
            Some(" 40%".to_string())
        );
        assert_eq!(
            program_status_progress_suffix(&status(ProgramState::Blocked, Some(40))),
            Some(" 40%".to_string())
        );
        assert_eq!(
            program_status_progress_suffix(&status(ProgramState::Working, None)),
            None
        );
        assert_eq!(program_status_progress_suffix(&None), None);
    }

    #[test]
    fn program_status_badge_maps_icons() {
        assert_eq!(
            program_status_badge_icon(&status(ProgramState::Working, None)),
            Some(icons::IconName::RefreshCw)
        );
        assert_eq!(
            program_status_badge_icon(&status(ProgramState::Blocked, None)),
            Some(icons::IconName::Clock)
        );
        assert_eq!(
            program_status_badge_icon(&status(ProgramState::Error, None)),
            Some(icons::IconName::ShieldAlert)
        );
        assert_eq!(
            program_status_badge_icon(&status(ProgramState::Done, None)),
            Some(icons::IconName::Check)
        );
        assert_eq!(program_status_badge_icon(&None), None);
    }

    #[test]
    fn program_status_label_has_app_and_state() {
        let suffix = program_status_label_suffix(&full_status()).expect("suffix");
        assert!(suffix.contains("deploy"), "{suffix}");
        assert!(suffix.contains("40%"), "{suffix}");
        // 无 app 只显示状态名
        let suffix =
            program_status_label_suffix(&status(ProgramState::Working, None)).expect("suffix");
        assert!(!suffix.contains(':'), "{suffix}");
    }

    #[test]
    fn program_status_state_suffix_omits_app_for_title_dedup() {
        let suffix = program_status_state_suffix(&full_status()).expect("suffix");
        assert!(!suffix.contains("deploy"), "{suffix}");
        assert!(suffix.contains("40%"), "{suffix}");
        assert_eq!(program_status_state_suffix(&None), None);
    }

    #[test]
    fn hover_card_shows_all_fields() {
        let card = program_status_hover_card(&full_status()).expect("card");
        assert!(card.contains("deploy"), "{card}");
        assert!(card.contains("Approve rollout"), "{card}");
        assert!(card.contains("Deploy v2"), "{card}");
        assert!(card.contains("40%"), "{card}");
    }

    #[test]
    fn i18n_keys_bilingual() {
        // 中英双语断言：既有四键 + 新增增量 key 全部非空（复用 link_preview:880 模式）
        for locale in ["en", "zh-CN"] {
            for key in [
                "tab.status.working",
                "tab.status.blocked",
                "tab.status.done",
                "tab.status.error",
                "tab.program.kind.permission",
                "tab.program.kind.question",
                "tab.program.kind.auth",
                "tab.program.hover.app",
                "tab.program.hover.state",
                "tab.program.hover.kind",
                "tab.program.hover.progress",
                "tab.program.hover.title",
                "tab.program.hover.msg",
                "inbox.title",
                "inbox.empty",
                "inbox.blocked_group",
                "inbox.mark_read",
            ] {
                let text = rust_i18n::t!(key, locale = locale).to_string();
                assert_ne!(text, key, "locales/ 缺少键 {key}（{locale}）");
                assert!(!text.is_empty(), "{key} {locale} empty");
            }
        }
        assert_ne!(
            rust_i18n::t!("tab.status.working", locale = "en").to_string(),
            rust_i18n::t!("tab.status.working", locale = "zh-CN").to_string()
        );
        // kind 标签中英齐备
        assert!(!program_kind_label(ProgramKind::Permission).is_empty());
        assert!(!program_state_label(ProgramState::Blocked).is_empty());
    }

    #[test]
    fn should_notify_only_on_blocked_done_error_first_arrival() {
        let blocked = full_status();
        let working = status(ProgramState::Working, Some(10));
        // 新 blocked 首达发
        assert!(should_notify(None, blocked.as_ref()));
        // working 不发
        assert!(!should_notify(None, working.as_ref()));
        assert!(!should_notify(blocked.as_ref(), working.as_ref()));
        // 同 blocked 重复不发（由限频合并，纯函数侧状态相同即 false）
        assert!(!should_notify(blocked.as_ref(), blocked.as_ref()));
        // working→blocked 发
        assert!(should_notify(working.as_ref(), blocked.as_ref()));
        // idle 不发
        assert!(!should_notify(
            blocked.as_ref(),
            status(ProgramState::Idle, None).as_ref()
        ));
    }

    #[test]
    fn throttle_key_format_and_window() {
        use crossh_session::workspace::PaneId;
        assert_eq!(
            throttle_key(PaneId(7), Some("eu-west")),
            "program-status:7:eu-west"
        );
        assert_eq!(throttle_key(PaneId(7), None), "program-status:7:root");
        let mut throttle = NotifyThrottle::default();
        let now = std::time::Instant::now();
        assert!(throttle.should_send("program-status:7:eu-west", now));
        assert!(!throttle.should_send(
            "program-status:7:eu-west",
            now + std::time::Duration::from_secs(1)
        ));
        assert!(throttle.should_send(
            "program-status:7:eu-west",
            now + std::time::Duration::from_secs(6)
        ));
        // 不同 id 不合并
        assert!(throttle.should_send("program-status:7:other", now));
    }
}
