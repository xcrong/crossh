//! 工作区快照的纯投影：活动位置、树遍历与同 revision 合并。
//!
//! 本模块零 `gpui` 依赖，渲染层只消费这里的查询结果。活动 pane 由
//! `active_project → active_tab → active_pane` 三级投影得出，快照本身没有
//! workspace 级 active_pane。

use std::path::Path;

use crossh_core::terminal::{
    ProgramState, ProgramStatus, path_display_name, strip_shell_host_prefix,
};
use crossh_session::workspace::{
    PaneId, PaneNodeSnapshot, PaneSnapshot, PaneStatus, ProjectSnapshot, TabId, TabSnapshot,
    WorkspaceSnapshot,
};

/// pane 在快照中的完整位置。
#[derive(Clone, Copy)]
pub(crate) struct PaneLocation<'a> {
    pub(crate) project: &'a ProjectSnapshot,
    pub(crate) tab: &'a TabSnapshot,
    pub(crate) pane: &'a PaneSnapshot,
}

pub(crate) fn active_project(snapshot: &WorkspaceSnapshot) -> Option<&ProjectSnapshot> {
    snapshot
        .active_project
        .and_then(|id| snapshot.projects.iter().find(|project| project.id == id))
}

pub(crate) fn active_tab(snapshot: &WorkspaceSnapshot) -> Option<&TabSnapshot> {
    let project = active_project(snapshot)?;
    project
        .active_tab
        .and_then(|id| project.tabs.iter().find(|tab| tab.id == id))
}

pub(crate) fn active_pane(snapshot: &WorkspaceSnapshot) -> Option<&PaneSnapshot> {
    let tab = active_tab(snapshot)?;
    let pane_id = tab.active_pane?;
    tab.layout.find_pane(pane_id)
}

pub(crate) fn active_pane_id(snapshot: &WorkspaceSnapshot) -> Option<PaneId> {
    active_pane(snapshot).map(|pane| pane.id)
}

pub(crate) fn project_of_pane(
    snapshot: &WorkspaceSnapshot,
    pane_id: PaneId,
) -> Option<&ProjectSnapshot> {
    locate_pane(snapshot, pane_id).map(|location| location.project)
}

pub(crate) fn locate_pane(
    snapshot: &WorkspaceSnapshot,
    pane_id: PaneId,
) -> Option<PaneLocation<'_>> {
    for project in &snapshot.projects {
        for tab in &project.tabs {
            if let Some(pane) = tab.layout.find_pane(pane_id) {
                return Some(PaneLocation { project, tab, pane });
            }
        }
    }
    None
}

pub(crate) fn project_pane_count(project: &ProjectSnapshot) -> usize {
    project
        .tabs
        .iter()
        .map(|tab| tab.layout.leaves().count())
        .sum()
}

/// 本地乐观焦点：点分屏时先改本地快照的 `active_project/active_tab/active_pane`，
/// 让 tab 标题/状态点/后缀/tooltip 立刻切到被点 pane；daemon 新 revision 到达后
/// 自然收敛（同 revision 合并本就保留本地活动位置）。
/// 返回是否发生变更（调用方据此 `notify`；未变更不刷）。
pub(crate) fn set_active_pane(snapshot: &mut WorkspaceSnapshot, pane_id: PaneId) -> bool {
    let mut found: Option<(usize, usize)> = None;
    for (project_index, project) in snapshot.projects.iter().enumerate() {
        for (tab_index, tab) in project.tabs.iter().enumerate() {
            if tab.layout.find_pane(pane_id).is_some() {
                found = Some((project_index, tab_index));
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let Some((project_index, tab_index)) = found else {
        return false;
    };
    let project_id = snapshot.projects[project_index].id;
    let tab_id = snapshot.projects[project_index].tabs[tab_index].id;
    let mut changed = false;
    if snapshot.active_project != Some(project_id) {
        snapshot.active_project = Some(project_id);
        changed = true;
    }
    if snapshot.projects[project_index].active_tab != Some(tab_id) {
        snapshot.projects[project_index].active_tab = Some(tab_id);
        changed = true;
    }
    if snapshot.projects[project_index].tabs[tab_index].active_pane != Some(pane_id) {
        snapshot.projects[project_index].tabs[tab_index].active_pane = Some(pane_id);
        changed = true;
    }
    changed
}

/// 项目内任一 pane 持有会话；`Starting` 也算活跃，避免拉起会话的瞬间 rail 头像闪烁。
pub(crate) fn project_has_live_session(project: &ProjectSnapshot) -> bool {
    project.tabs.iter().any(|tab| {
        tab.layout
            .leaves()
            .any(|pane| matches!(pane.status, PaneStatus::Live | PaneStatus::Starting))
    })
}

/// 项目显示名唯一入口：自定义名优先，回落为路径末段。
/// 侧栏 / 空态 / rail 内联 fallback 已删，只调这里。
pub(crate) fn project_display_name(project: &ProjectSnapshot) -> String {
    project
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| path_display_name(&project.root))
}

/// 快照聚合优先、本地视图兜底的唯一入口：daemon 侧全量快照优先，
/// 本地 PTY 直连（无快照时）兜底。`tab_strip` 只调这里，不再内联 `or`。
pub(crate) fn resolve_program_status(
    tab: &TabSnapshot,
    local: Option<ProgramStatus>,
) -> Option<ProgramStatus> {
    let snapshot = tab
        .active_pane
        .and_then(|pane_id| tab.layout.find_pane(pane_id))
        .and_then(|pane| pane.program_status.clone())
        .or_else(|| {
            tab.layout
                .leaves()
                .find_map(|pane| pane.program_status.clone())
        });
    snapshot.or(local)
}

/// tab 的稳定显示标题：自定义标题 > 7501 app/title（非 idle）> 前台运行命令 >
/// 终端标题 > cwd 的目录名 > 序号。
///
/// - 7501 聚合（`program_status.app` 优先、`title` 兜底）来自 daemon 快照，无需
///   视图参与；opencode 等不发 7501 时靠调用方传入的前台命令或终端标题。
/// - 终端标题由调用方（`tab_strip` 从本地视图 `title()`）传入：去 host 前缀后
///   为空、`Terminal`、或路径形态（shell 默认下发 cwd）时忽略，回落到 cwd。
/// - 前台命令由调用方（`tab_strip` 从本地视图 `running_command()`，shell marker
///   首词）传入：优先级低于 7501，高于终端标题；daemon 侧无进程名字段。
pub(crate) fn tab_title(tab: &TabSnapshot, index: usize) -> String {
    tab_title_with_terminal(tab, index, None, None)
}

/// 带终端标题与前台命令的完整优先级：`tab_title` 的视图注入版本（`tab_strip` 用）。
pub(crate) fn tab_title_with_terminal(
    tab: &TabSnapshot,
    index: usize,
    terminal_title: Option<&str>,
    running_command: Option<&str>,
) -> String {
    if let Some(title) = tab
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
    {
        return title.to_string();
    }
    if let Some(app) = active_program_app(tab) {
        return app;
    }
    if let Some(command) = running_command_title(running_command) {
        return command;
    }
    if let Some(app) = terminal_app_title(terminal_title) {
        return app;
    }
    let cwd = active_pane_for_tab(tab).map(|pane| pane.cwd.as_path());
    cwd.and_then(display_name)
        .unwrap_or_else(|| format!("tab {}", index + 1))
}

/// tab 内聚合优先级取首个可用 7501 应用名：活跃 pane 优先，其它叶子兜底。
/// `idle`/空一律忽略（与状态点回落规则一致）。
fn active_program_app(tab: &TabSnapshot) -> Option<String> {
    let active = tab
        .active_pane
        .and_then(|id| tab.layout.find_pane(id))
        .and_then(|pane| program_app_name(pane.program_status.as_ref()));
    if active.is_some() {
        return active;
    }
    tab.layout
        .leaves()
        .find_map(|pane| program_app_name(pane.program_status.as_ref()))
}

fn program_app_name(status: Option<&ProgramStatus>) -> Option<String> {
    let status = status?;
    if matches!(status.state, ProgramState::Idle) {
        return None;
    }
    status
        .app
        .as_deref()
        .filter(|app| !app.trim().is_empty())
        .map(|app| app.trim().to_string())
        .or_else(|| {
            status
                .title
                .as_deref()
                .filter(|title| !title.trim().is_empty())
                .map(|title| title.trim().to_string())
        })
}

/// 前台运行命令候选：shell marker 首词，空/空白忽略（回落终端标题或 cwd）。
/// 不做路径过滤：它是显式前台命令，不同于 shell 默认下发的 cwd 标题。
fn running_command_title(raw: Option<&str>) -> Option<String> {
    let command = raw?.trim();
    if command.is_empty() {
        return None;
    }
    Some(command.to_string())
}

/// 清洗终端原始标题：去 `user@host:` 前缀，空/`Terminal`/路径形态忽略。
/// 路径形态即 shell 默认（下发 cwd），此时回落 cwd 而不是误显示长路径。
fn terminal_app_title(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let vuos = strip_shell_host_prefix(raw);
    let title = vuos.trim();
    if title.is_empty() || title.eq_ignore_ascii_case("terminal") {
        return None;
    }
    if is_path_like_title(title) {
        return None;
    }
    Some(title.to_string())
}

/// 路径形态判定（`title.rs` 私有 `is_path_like` 的调用方侧最小复刻）：
/// 含分隔符或常见路径前缀即视为 shell 下发的 cwd，不当 app 名。
fn is_path_like_title(title: &str) -> bool {
    title.starts_with("~/")
        || title.starts_with('/')
        || title.starts_with('\\')
        || title.starts_with("./")
        || title.starts_with("../")
        || title.contains('/')
        || title.contains('\\')
        || title
            .as_bytes()
            .get(1..3)
            .is_some_and(|drive| drive[0] == b':' && matches!(drive[1], b'/' | b'\\'))
}

fn active_pane_for_tab(tab: &TabSnapshot) -> Option<&PaneSnapshot> {
    tab.active_pane
        .and_then(|id| tab.layout.find_pane(id))
        .or_else(|| tab.layout.leaves().next())
}

fn display_name(path: &Path) -> Option<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let text = path.to_string_lossy();
            (!text.is_empty()).then(|| text.into_owned())
        })
}

/// 快照合并：更新 revision 整份替换；同 revision 只合并运行时字段，
/// 布局与活动位置保持当前值；更旧 revision 直接忽略。
pub(crate) fn merge_snapshot(
    current: WorkspaceSnapshot,
    mut incoming: WorkspaceSnapshot,
) -> WorkspaceSnapshot {
    if incoming.revision > current.revision {
        return incoming;
    }
    if incoming.revision < current.revision {
        return current;
    }

    let mut current = current;
    current.storage_error = incoming.storage_error;
    for project in &mut current.projects {
        let Some(next) = incoming
            .projects
            .iter_mut()
            .find(|candidate| candidate.id == project.id)
        else {
            continue;
        };
        project.available = next.available;
        for tab in &mut project.tabs {
            let Some(next_tab) = next.tabs.iter().find(|candidate| candidate.id == tab.id) else {
                continue;
            };
            merge_node_runtime(&mut tab.layout, &next_tab.layout);
        }
    }
    current
}

fn merge_node_runtime(current: &mut PaneNodeSnapshot, incoming: &PaneNodeSnapshot) {
    match (current, incoming) {
        (PaneNodeSnapshot::Leaf(current), PaneNodeSnapshot::Leaf(incoming))
            if current.id == incoming.id =>
        {
            current.session = incoming.session.clone();
            current.cwd_available = incoming.cwd_available;
            current.status = incoming.status.clone();
            current.program_status = incoming.program_status.clone();
            current.has_unread = incoming.has_unread;
        }
        (
            PaneNodeSnapshot::Split {
                id: current_id,
                first: current_first,
                second: current_second,
                ..
            },
            PaneNodeSnapshot::Split {
                id: incoming_id,
                first: incoming_first,
                second: incoming_second,
                ..
            },
        ) if current_id == incoming_id => {
            merge_node_runtime(current_first, incoming_first);
            merge_node_runtime(current_second, incoming_second);
        }
        _ => {}
    }
}

/// 分屏比例的本地预览：拖拽期间仅 clamp，松手后才提交 daemon。
pub(crate) fn clamp_split_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(0.05, 0.95)
    } else {
        0.5
    }
}

pub(crate) fn pane_status_reason_key(status: &PaneStatus) -> &'static str {
    match status {
        PaneStatus::Starting => "workspace.pane_starting",
        PaneStatus::Live => "workspace.pane_live",
        PaneStatus::Dormant {
            reason: crossh_session::workspace::PaneStatusReason::SpawnFailed,
        } => "workspace.pane_spawn_failed",
        PaneStatus::Dormant {
            reason: crossh_session::workspace::PaneStatusReason::ProjectRootMissing,
        } => "workspace.project_root_missing",
        PaneStatus::Dormant {
            reason: crossh_session::workspace::PaneStatusReason::CwdMissing,
        } => "workspace.cwd_missing",
        PaneStatus::Dormant { .. } => "workspace.pane_dormant",
        PaneStatus::Unavailable {
            reason: crossh_session::workspace::PaneStatusReason::ProjectRootMissing,
        } => "workspace.project_root_missing",
        PaneStatus::Unavailable {
            reason: crossh_session::workspace::PaneStatusReason::CwdMissing,
        } => "workspace.cwd_missing",
        PaneStatus::Unavailable { .. } => "workspace.pane_unavailable",
    }
}

pub(crate) fn tab_index(project: &ProjectSnapshot, tab_id: TabId) -> Option<usize> {
    project.tabs.iter().position(|tab| tab.id == tab_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossh_session::workspace::{
        Axis, PaneStatusReason, ProjectId, SplitId, TermSize, WorkspaceSnapshot,
    };

    fn pane(id: u64, cwd: &str) -> PaneSnapshot {
        PaneSnapshot {
            id: PaneId(id),
            cwd: cwd.into(),
            size: TermSize::default(),
            session: None,
            cwd_available: true,
            status: PaneStatus::Dormant {
                reason: PaneStatusReason::NotStarted,
            },
            program_status: None,
            has_unread: false,
        }
    }

    fn snapshot() -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            revision: 7,
            active_project: Some(ProjectId(1)),
            projects: vec![
                ProjectSnapshot {
                    id: ProjectId(1),
                    root: "/one".into(),
                    name: None,
                    available: true,
                    active_tab: Some(TabId(2)),
                    tabs: vec![TabSnapshot {
                        id: TabId(2),
                        title: None,
                        default_command: None,
                        active_pane: Some(PaneId(4)),
                        layout: PaneNodeSnapshot::Split {
                            id: SplitId(3),
                            axis: Axis::Row,
                            ratio: 0.5,
                            first: Box::new(PaneNodeSnapshot::Leaf(pane(4, "/one/a"))),
                            second: Box::new(PaneNodeSnapshot::Leaf(pane(5, "/one/b"))),
                        },
                    }],
                },
                ProjectSnapshot {
                    id: ProjectId(9),
                    root: "/two".into(),
                    name: None,
                    available: false,
                    active_tab: None,
                    tabs: Vec::new(),
                },
            ],
            storage_error: None,
        }
    }

    fn project_with_pane_status(status: PaneStatus) -> ProjectSnapshot {
        let mut project = snapshot().projects.remove(0);
        let PaneNodeSnapshot::Split { first, .. } = &mut project.tabs[0].layout else {
            unreachable!()
        };
        let PaneNodeSnapshot::Leaf(first) = first.as_mut() else {
            unreachable!()
        };
        first.status = status;
        project
    }

    #[test]
    fn active_location_is_projected_through_three_levels() {
        let snapshot = snapshot();
        assert_eq!(active_project(&snapshot).unwrap().id, ProjectId(1));
        assert_eq!(active_tab(&snapshot).unwrap().id, TabId(2));
        assert_eq!(active_pane(&snapshot).unwrap().id, PaneId(4));
        let located = locate_pane(&snapshot, PaneId(5)).unwrap();
        assert_eq!(located.project.id, ProjectId(1));
        assert_eq!(located.tab.id, TabId(2));
        assert_eq!(project_pane_count(located.project), 2);
        assert!(locate_pane(&snapshot, PaneId(99)).is_none());
    }

    #[test]
    fn same_revision_merges_only_runtime_fields() {
        let current = snapshot();
        let mut incoming = current.clone();
        incoming.projects[0].available = false;
        incoming.projects[0].tabs[0].title = Some("changed".into());
        incoming.projects[0].tabs[0].active_pane = Some(PaneId(5));
        let PaneNodeSnapshot::Split {
            first,
            ratio: split_ratio,
            ..
        } = &mut incoming.projects[0].tabs[0].layout
        else {
            unreachable!()
        };
        *split_ratio = 0.9;
        let PaneNodeSnapshot::Leaf(first) = first.as_mut() else {
            unreachable!()
        };
        first.session = Some("sess-1".into());
        first.status = PaneStatus::Live;
        first.cwd_available = false;

        let merged = merge_snapshot(current, incoming);
        assert_eq!(merged.revision, 7);
        assert!(!merged.projects[0].available);
        // 布局与活动位置保持当前值。
        assert!(merged.projects[0].tabs[0].title.is_none());
        assert_eq!(merged.projects[0].tabs[0].active_pane, Some(PaneId(4)));
        let PaneNodeSnapshot::Split {
            first,
            ratio: split_ratio,
            ..
        } = &merged.projects[0].tabs[0].layout
        else {
            unreachable!()
        };
        assert_eq!(*split_ratio, 0.5);
        let PaneNodeSnapshot::Leaf(first) = first.as_ref() else {
            unreachable!()
        };
        assert_eq!(first.session.as_deref(), Some("sess-1"));
        assert_eq!(first.status, PaneStatus::Live);
        assert!(!first.cwd_available);
    }

    #[test]
    fn same_revision_merges_program_status_and_unread() {
        use crossh_core::terminal::{ProgramSource, ProgramState, ProgramStatus};
        let current = snapshot();
        let mut incoming = current.clone();
        let PaneNodeSnapshot::Split { first, .. } = &mut incoming.projects[0].tabs[0].layout else {
            unreachable!()
        };
        let PaneNodeSnapshot::Leaf(first) = first.as_mut() else {
            unreachable!()
        };
        first.program_status = Some(ProgramStatus {
            state: ProgramState::Blocked,
            app: Some("deploy".into()),
            msg: None,
            progress: None,
            id: None,
            kind: None,
            title: None,
            source: ProgramSource::Osc7501,
        });
        first.has_unread = true;

        let merged = merge_snapshot(current, incoming);
        let PaneNodeSnapshot::Split { first, .. } = &merged.projects[0].tabs[0].layout else {
            unreachable!()
        };
        let PaneNodeSnapshot::Leaf(first) = first.as_ref() else {
            unreachable!()
        };
        assert_eq!(
            first.program_status.as_ref().map(|s| s.state),
            Some(ProgramState::Blocked)
        );
        assert!(first.has_unread);
    }

    #[test]
    fn newer_revision_replaces_and_older_is_ignored() {
        let current = snapshot();
        let mut newer = current.clone();
        newer.revision = 8;
        newer.active_project = None;
        assert!(
            merge_snapshot(current.clone(), newer)
                .active_project
                .is_none()
        );

        let mut older = current.clone();
        older.revision = 6;
        older.active_project = None;
        assert_eq!(
            merge_snapshot(current, older).active_project,
            Some(ProjectId(1))
        );
    }

    #[test]
    fn split_ratio_preview_is_clamped_and_nan_falls_back() {
        assert_eq!(clamp_split_ratio(0.01), 0.05);
        assert_eq!(clamp_split_ratio(0.5), 0.5);
        assert_eq!(clamp_split_ratio(0.99), 0.95);
        assert_eq!(clamp_split_ratio(f32::NAN), 0.5);
    }

    #[test]
    fn tab_title_prefers_custom_then_cwd_basename() {
        let snapshot = snapshot();
        let tab = &snapshot.projects[0].tabs[0];
        assert_eq!(tab_title(tab, 0), "a");
        let mut titled = tab.clone();
        titled.title = Some("work".into());
        assert_eq!(tab_title(&titled, 0), "work");
    }

    fn pane_with_status(id: u64, cwd: &str, status: Option<ProgramStatus>) -> PaneSnapshot {
        let mut leaf = pane(id, cwd);
        leaf.program_status = status;
        leaf
    }

    fn app_status(app: &str) -> ProgramStatus {
        ProgramStatus {
            state: crossh_core::terminal::ProgramState::Working,
            app: Some(app.into()),
            msg: None,
            progress: None,
            id: None,
            kind: None,
            title: None,
            source: crossh_core::terminal::ProgramSource::Osc7501,
        }
    }

    fn tab_with_leaves(first: PaneSnapshot, second: PaneSnapshot, active: PaneId) -> TabSnapshot {
        TabSnapshot {
            id: TabId(2),
            title: None,
            default_command: None,
            active_pane: Some(active),
            layout: PaneNodeSnapshot::Split {
                id: SplitId(3),
                axis: Axis::Row,
                ratio: 0.5,
                first: Box::new(PaneNodeSnapshot::Leaf(first)),
                second: Box::new(PaneNodeSnapshot::Leaf(second)),
            },
        }
    }

    #[test]
    fn tab_title_prefers_program_app_over_cwd() {
        let tab = tab_with_leaves(
            pane_with_status(4, "/one/a", Some(app_status("opencode"))),
            pane(5, "/one/b"),
            PaneId(4),
        );
        assert_eq!(tab_title(&tab, 0), "opencode");
        // 自定义标题仍最高。
        let mut titled = tab.clone();
        titled.title = Some("work".into());
        assert_eq!(tab_title(&titled, 0), "work");
    }

    #[test]
    fn tab_title_ignores_idle_program_status() {
        let mut idle = app_status("opencode");
        idle.state = crossh_core::terminal::ProgramState::Idle;
        let tab = tab_with_leaves(
            pane_with_status(4, "/one/a", Some(idle)),
            pane(5, "/one/b"),
            PaneId(4),
        );
        assert_eq!(tab_title(&tab, 0), "a");
    }

    #[test]
    fn tab_title_with_terminal_falls_back_to_app_then_terminal_then_cwd() {
        let tab = tab_with_leaves(pane(4, "/one/a"), pane(5, "/one/b"), PaneId(4));
        // 无 7501 时终端标题（opencode）优先于 cwd。
        assert_eq!(
            tab_title_with_terminal(&tab, 0, Some("opencode"), None),
            "opencode"
        );
        // 终端标题是路径（shell 默认）时回落 cwd。
        assert_eq!(tab_title_with_terminal(&tab, 0, Some("/one/a"), None), "a");
        assert_eq!(
            tab_title_with_terminal(&tab, 0, Some("alice@host: ~/one/a"), None),
            "a"
        );
        assert_eq!(
            tab_title_with_terminal(&tab, 0, Some("Terminal"), None),
            "a"
        );
        assert_eq!(tab_title_with_terminal(&tab, 0, None, None), "a");
        // 7501 app 高于终端标题。
        let with_app = tab_with_leaves(
            pane_with_status(4, "/one/a", Some(app_status("claude"))),
            pane(5, "/one/b"),
            PaneId(4),
        );
        assert_eq!(
            tab_title_with_terminal(&with_app, 0, Some("opencode"), None),
            "claude"
        );
    }

    #[test]
    fn tab_title_prefers_running_command_over_terminal_and_cwd() {
        let tab = tab_with_leaves(pane(4, "/one/jijin"), pane(5, "/one/b"), PaneId(4));
        // 前台跑 opencode 但终端标题仍是旧 cwd 时，显示 opencode 而不是目录名。
        assert_eq!(
            tab_title_with_terminal(&tab, 0, Some("/one/jijin"), Some("opencode")),
            "opencode"
        );
        // 前台命令高于终端标题。
        assert_eq!(
            tab_title_with_terminal(&tab, 0, Some("vim"), Some("opencode")),
            "opencode"
        );
        // 空命令回落到终端标题 / cwd。
        assert_eq!(
            tab_title_with_terminal(&tab, 0, Some("vim"), Some("  ")),
            "vim"
        );
        assert_eq!(tab_title_with_terminal(&tab, 0, None, Some("")), "jijin");
        assert_eq!(tab_title_with_terminal(&tab, 0, None, None), "jijin");
        // 7501 app 仍高于前台命令；自定义标题最高。
        let with_app = tab_with_leaves(
            pane_with_status(4, "/one/jijin", Some(app_status("claude"))),
            pane(5, "/one/b"),
            PaneId(4),
        );
        assert_eq!(
            tab_title_with_terminal(&with_app, 0, None, Some("opencode")),
            "claude"
        );
        let mut titled = with_app.clone();
        titled.title = Some("work".into());
        assert_eq!(
            tab_title_with_terminal(&titled, 0, Some("vim"), Some("opencode")),
            "work"
        );
    }

    #[test]
    fn set_active_pane_moves_focus_optimistically() {
        let mut current = snapshot();
        assert!(set_active_pane(&mut current, PaneId(5)));
        assert_eq!(current.projects[0].tabs[0].active_pane, Some(PaneId(5)));
        // 重复点同 pane 不刷。
        assert!(!set_active_pane(&mut current, PaneId(5)));
        // 不存在的 pane 不改。
        assert!(!set_active_pane(&mut current, PaneId(99)));
    }

    #[test]
    fn resolve_program_status_prefers_snapshot_then_local() {
        // 快照优先、本地兜底的唯一入口：改回退顺序只改 `resolve_program_status`。
        let snapshot_tab = tab_with_leaves(
            pane_with_status(4, "/one/a", Some(app_status("claude"))),
            pane(5, "/one/b"),
            PaneId(4),
        );
        let local = Some(app_status("opencode"));
        // 快照有值时本地再新也忽略。
        assert_eq!(
            resolve_program_status(&snapshot_tab, local.clone())
                .as_ref()
                .and_then(|s| s.app.clone()),
            Some("claude".to_string())
        );
        // 快照无值时本地兜底。
        let bare = tab_with_leaves(pane(4, "/one/a"), pane(5, "/one/b"), PaneId(4));
        assert_eq!(
            resolve_program_status(&bare, local.clone())
                .as_ref()
                .and_then(|s| s.app.clone()),
            Some("opencode".to_string())
        );
        // 都没有时为 None（调用方回落 cwd/序号）。
        assert!(resolve_program_status(&bare, None).is_none());
    }

    #[test]
    fn project_without_sessions_is_not_live() {
        let snapshot = snapshot();
        assert!(!project_has_live_session(&snapshot.projects[0]));
        assert!(!project_has_live_session(&snapshot.projects[1]));
    }

    #[test]
    fn project_with_live_pane_is_live() {
        let project = project_with_pane_status(PaneStatus::Live);
        assert!(project_has_live_session(&project));
    }

    #[test]
    fn project_with_starting_pane_is_live() {
        let project = project_with_pane_status(PaneStatus::Starting);
        assert!(project_has_live_session(&project));
    }
}
