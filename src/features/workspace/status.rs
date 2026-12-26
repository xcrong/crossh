//! 工作区状态点/徽标的业务颜色映射。
//!
//! 组件库的 `StatusDot` 只消费颜色;状态到颜色的语义映射统一收敛在本模块，
//! 保证侧栏主机列表与本地标签条的状态点颜色一致。

use gpui::Rgba;

use crossh_core::i18n;
use crossh_session::workspace::PaneId;
use crossh_terminal::{ConnectionState, ProgramKind, ProgramState, ProgramStatus};
use crossh_ui::{icons, theme};

/// 连接状态的状态点颜色（侧栏主机列表与远程标签条共用）。
pub(crate) fn conn_state_dot_color(state: &Option<ConnectionState>) -> Rgba {
    match state {
        None => theme::faint_text(),
        Some(ConnectionState::Connecting) => theme::warning(),
        Some(ConnectionState::Connected) => theme::accent(),
        Some(ConnectionState::Error(_)) => theme::danger(),
        Some(ConnectionState::Closed) => theme::faint_text(),
    }
}

/// 本地会话标签状态点颜色：有命令在运行时优先显示警示色（连接色不再生效）。
pub(crate) fn local_tab_dot_color(state: &Option<ConnectionState>, command_running: bool) -> Rgba {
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
        // Done 与 Working 同为 accent 时不可分辨，改用新增绿与 mint 区分。
        Some(ProgramState::Done) => Some(theme::diff_add_fg()),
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

/// 窗口级 focus 静默：只有窗口失焦时才允许程序状态通知。
pub(crate) fn should_notify_with_window(
    old: Option<&ProgramStatus>,
    new: Option<&ProgramStatus>,
    window_active: bool,
) -> bool {
    !window_active && should_notify(old, new)
}

/// 通知去重键：`program-status:{pane}:{id_or_root}`，5 秒同 key 合并。
pub(crate) fn throttle_key(pane_id: PaneId, id: Option<&str>) -> String {
    format!(
        "program-status:{}:{}",
        pane_id.0,
        id.filter(|s| !s.is_empty()).unwrap_or("root")
    )
}

/// 通知 tag：`program-status:{workspace_uid}:{pane}:{id_or_root}`，点击时先定位工作区再跳转。
pub(crate) fn program_notification_tag(
    workspace_uid: u64,
    pane_id: PaneId,
    id: Option<&str>,
) -> String {
    let record = id.filter(|value| !value.is_empty()).unwrap_or("root");
    format!("program-status:{workspace_uid}:{}:{record}", pane_id.0)
}

/// 程序状态通知点击目标：新格式带工作区 uid，旧格式只有 pane。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgramNotificationTarget {
    Workspace { workspace_uid: u64, pane_id: PaneId },
    LegacyPane(PaneId),
}

/// 解析程序状态通知 tag；新格式必须含第三段 `id_or_root`，避免旧格式中
/// 纯数字 `id` 被误判为 `{uid}:{pane}`。
pub(crate) fn parse_program_notification_tag(tag: &str) -> Option<ProgramNotificationTarget> {
    let rest = tag.strip_prefix("program-status:")?;
    let mut parts = rest.splitn(3, ':');
    let first = parts.next()?;
    let second = parts.next()?;
    let third = parts.next();
    if third.is_some()
        && let (Ok(workspace_uid), Ok(pane)) = (first.parse::<u64>(), second.parse::<u64>())
    {
        return Some(ProgramNotificationTarget::Workspace {
            workspace_uid,
            pane_id: PaneId(pane),
        });
    }
    first
        .parse::<u64>()
        .ok()
        .map(|pane| ProgramNotificationTarget::LegacyPane(PaneId(pane)))
}

#[cfg(test)]
mod tests {
    use super::{
        conn_state_dot_color, local_tab_dot_color, program_status_badge_icon,
        program_status_dot_color, program_status_hover_card, program_status_label_suffix,
        program_status_state_suffix, should_notify, should_notify_with_window, throttle_key,
    };
    use super::{program_kind_label, program_state_label};

    use crossh_terminal::{ConnectionState, ProgramKind, ProgramState, ProgramStatus};
    use crossh_ui::{icons, theme};

    #[test]
    fn conn_state_dot_maps_all_branches() {
        assert_eq!(conn_state_dot_color(&None), theme::faint_text());
        assert_eq!(
            conn_state_dot_color(&Some(ConnectionState::Connecting)),
            theme::warning()
        );
        assert_eq!(
            conn_state_dot_color(&Some(ConnectionState::Connected)),
            theme::accent()
        );
        assert_eq!(
            conn_state_dot_color(&Some(ConnectionState::Error("boom".into()))),
            theme::danger()
        );
        assert_eq!(
            conn_state_dot_color(&Some(ConnectionState::Closed)),
            theme::faint_text()
        );
    }

    #[test]
    fn local_tab_dot_prefers_warning_while_command_runs() {
        assert_eq!(
            local_tab_dot_color(&Some(ConnectionState::Connected), true),
            theme::warning()
        );
        assert_eq!(
            local_tab_dot_color(&Some(ConnectionState::Connected), false),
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
            Some(theme::diff_add_fg())
        );
        assert_ne!(
            program_status_dot_color(&status(ProgramState::Working, None)),
            program_status_dot_color(&status(ProgramState::Done, None))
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
        // kind/状态标签本身必须有文案（hover 卡经它们渲染，空标签会静默丢字段）。
        assert!(!program_kind_label(ProgramKind::Permission).is_empty());
        assert!(!program_state_label(ProgramState::Blocked).is_empty());
    }

    /// 设置页新增键的双语守卫清单（拆为常量：内联入测试函数会超出 100 行上限）。
    const SETTINGS_BILINGUAL_KEYS: &[&str] = &[
        "settings.show_host_sidebar",
        "settings.show_host_sidebar_description",
        "settings.focus_follows_mouse",
        "settings.focus_follows_mouse_description",
        "settings.reduce_motion",
        "settings.reduce_motion_description",
        "settings.restore_general_defaults",
        "settings.restore_general_defaults_description",
        "settings.restore_terminal_defaults",
        "settings.restore_terminal_defaults_description",
    ];

    #[test]
    fn i18n_keys_bilingual() {
        // 合并 4 处 i18n 单测为 1：工作区多语唯一回归入口（status/view/palette/link_preview）。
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
                "inbox.stale",
                "inbox.refresh",
                "tooltip.update_check",
                "tooltip.update_download",
                "tooltip.update_downloading",
                "tooltip.update_restart",
                "toast.update_downloaded",
                "toast.settings_save_failed",
                "update_install.title",
                "update_install.message",
                "update_install.confirm",
                "update_install.cancel",
                "settings.updates_failed_unknown",
                "settings.updates_failed_platform",
                "settings.updates_failed_semver",
                "settings.updates_failed_task",
                "settings.updates_failed_no_package",
                "app_menu.command_palette",
                "palette.split_right",
                "palette.split_down",
                "palette.close_pane",
                "tooltip.split_right",
                "tooltip.split_down",
                "tooltip.close_pane",
                "tooltip.split_pane_too_small",
                "tooltip.split_tab_full",
                "tooltip.split_blocked_by_scratch",
                "tooltip.split_no_pane",
                "palette.open_in_editor",
                "palette.open_git_viewer",
                "palette.open_notes",
                "palette.zoom_window",
                "palette.placeholder",
                "palette.empty",
                "palette.result_count",
                "palette.hint.select",
                "palette.hint.run",
                "palette.hint.close",
                "palette.group.terminal",
                "palette.group.view",
                "palette.group.tools",
                "palette.group.app",
                "sidebar.projects",
                "sidebar.project_meta",
                "sidebar.collapse_sidebar",
                "sidebar.expand_sidebar",
                "sidebar.unread",
                "system_monitor.title",
                "system_monitor.local",
                "system_monitor.cpu",
                "system_monitor.memory",
                "system_monitor.disk",
                "system_monitor.disk_named",
                "system_monitor.disk_mount",
                "system_monitor.network",
                "system_monitor.load",
                "system_monitor.down",
                "system_monitor.up",
                "system_monitor.used_free",
                "quit.menu",
                "empty_state.hint",
                "empty_state.new_terminal_here",
                "empty_state.show_all",
                "system_monitor.close",
                "workspace.connection_connected",
                "workspace.connection_closed",
                "workspace.retry_now",
                "terminal.jump_latest",
                "link_preview.reload",
                "link_preview.stop",
                "git.hunk_unavailable",
                "git.commit_blocker_no_staged",
                "git.commit_blocker_empty_message",
                "git.changes_filter",
                "git.changes_no_matches",
                "note.action.retry",
                "note.action.pin",
                "note.action.unpin",
                "note.action.toggle_list",
            ]
            .iter()
            .copied()
            .chain(SETTINGS_BILINGUAL_KEYS.iter().copied())
            {
                let text = rust_i18n::t!(key, locale = locale).to_string();
                assert_ne!(text, key, "locales/ 缺少键 {key}（{locale}）");
                assert!(!text.is_empty(), "{key} {locale} empty");
            }
        }
    }

    /// 极简缩进键收集器（仅供本测试）：`locales/*.yml` 是纯嵌套映射、无列表与
    /// 块标量，按行首缩进维护键栈即可把键拍平；不为此引入 yaml 依赖。
    fn flattened_yaml_keys(source: &str) -> std::collections::BTreeSet<String> {
        let mut keys = std::collections::BTreeSet::new();
        let mut stack: Vec<(usize, &str)> = Vec::new();
        for line in source.lines() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - trimmed.len();
            let Some((key, _)) = trimmed.split_once(':') else {
                continue;
            };
            let key = key.trim();
            if key.is_empty()
                || !key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                continue;
            }
            while stack.last().is_some_and(|(level, _)| *level >= indent) {
                stack.pop();
            }
            stack.push((indent, key));
            keys.insert(
                stack
                    .iter()
                    .map(|(_, part)| *part)
                    .collect::<Vec<_>>()
                    .join("."),
            );
        }
        keys
    }

    #[test]
    fn i18n_locale_files_have_identical_key_sets() {
        // 解析器自检：嵌套、回退缩进、注释/空行。
        let sample = flattened_yaml_keys("a:\n  b: 1\n  c:\n    d: x\n# comment\n\ne: 2\n");
        assert!(sample.contains("a.b") && sample.contains("a.c.d") && sample.contains("e"));
        assert!(!sample.contains("a.c.d.x"));

        // 两份 locale 的拍平键集必须完全一致：单边新增键在合并时立刻红，
        // 不依赖上面手维护的键数组（数组只锁「被消费的键存在」，这里锁全集对齐）。
        let root = env!("CARGO_MANIFEST_DIR");
        let en = std::fs::read_to_string(format!("{root}/locales/en.yml"))
            .expect("locales/en.yml must be readable from the package root");
        let zh = std::fs::read_to_string(format!("{root}/locales/zh-CN.yml"))
            .expect("locales/zh-CN.yml must be readable from the package root");
        let en_keys = flattened_yaml_keys(&en);
        let zh_keys = flattened_yaml_keys(&zh);
        assert!(!en_keys.is_empty() && !zh_keys.is_empty());
        let only_en: Vec<_> = en_keys.difference(&zh_keys).collect();
        let only_zh: Vec<_> = zh_keys.difference(&en_keys).collect();
        assert!(
            only_en.is_empty() && only_zh.is_empty(),
            "locale key drift: only in en: {only_en:?}; only in zh-CN: {only_zh:?}"
        );
        // 两份 locale 必须真有不同文案（键对齐但值全抄同一语言也算漂移）。
        assert_ne!(
            rust_i18n::t!("tab.status.working", locale = "en").to_string(),
            rust_i18n::t!("tab.status.working", locale = "zh-CN").to_string()
        );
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
    fn window_focus_silences_program_notifications() {
        let status = |state| ProgramStatus {
            state,
            app: Some("opencode".into()),
            msg: None,
            progress: None,
            id: None,
            kind: None,
            title: None,
            source: crossh_terminal::ProgramSource::Osc7501,
        };
        let done = status(ProgramState::Done);
        let working = status(ProgramState::Working);
        assert!(should_notify_with_window(None, Some(&done), false));
        assert!(!should_notify_with_window(None, Some(&done), true));
        assert!(!should_notify_with_window(None, Some(&working), false));
    }

    #[test]
    fn throttle_key_format() {
        // 限频键是信任边界：pane+记录键必须稳定可解析，空串回落到 root。
        use crossh_session::workspace::PaneId;
        assert_eq!(
            throttle_key(PaneId(7), Some("eu-west")),
            "program-status:7:eu-west"
        );
        assert_eq!(throttle_key(PaneId(7), None), "program-status:7:root");
        assert_eq!(
            super::program_notification_tag(9, PaneId(7), Some("eu-west")),
            "program-status:9:7:eu-west"
        );
        use super::{ProgramNotificationTarget, parse_program_notification_tag};
        assert_eq!(
            parse_program_notification_tag("program-status:9:7:eu-west"),
            Some(ProgramNotificationTarget::Workspace {
                workspace_uid: 9,
                pane_id: PaneId(7),
            })
        );
        // 旧格式 id 恰好为纯数字时仍是两段，必须按 LegacyPane 解析。
        assert_eq!(
            parse_program_notification_tag("program-status:7:42"),
            Some(ProgramNotificationTarget::LegacyPane(PaneId(7)))
        );
        assert_eq!(parse_program_notification_tag("other:7:42"), None);
    }
}
