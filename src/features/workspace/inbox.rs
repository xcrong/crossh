//! Inbox 聚合：跨 tab 程序状态排序与未读标记（纯投影，零 gpui）。
//!
//! 排序 `blocked > working > done/error`（同级按 `pane_id` 稳定），`blocked` 置顶分组。

use crossh_session::workspace::{PaneId, TabId, WorkspaceSnapshot};
use crossh_terminal::{ProgramState, ProgramStatus};

/// Inbox 按需拉取的全量记录与对应 daemon revision。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InboxFetch {
    pub revision: u64,
    pub records: Vec<ProgramStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxEntry {
    pub pane_id: PaneId,
    pub tab_id: TabId,
    pub tab_title: String,
    pub status: ProgramStatus,
    pub has_unread: bool,
    /// 版本号即快照 `revision`；调用方比对快照 revision，落后标 `stale`。
    pub revision: u64,
}

fn rank(state: ProgramState) -> u8 {
    match state {
        ProgramState::Blocked => 0,
        ProgramState::Working => 1,
        ProgramState::Done => 2,
        ProgramState::Error => 3,
        ProgramState::Idle => 4,
    }
}

/// 聚合全量快照中的程序记录行（无状态 pane 跳过）。
pub fn inbox_entries(snapshot: &WorkspaceSnapshot) -> Vec<InboxEntry> {
    let mut out = Vec::new();
    for project in &snapshot.projects {
        for (tab_index, tab) in project.tabs.iter().enumerate() {
            // 标题唯一入口：与 tab 条同一 `projection::tab_title`，不留内联 fallback。
            let title = super::projection::tab_title(tab, tab_index);
            for pane in tab.layout.leaves() {
                let Some(status) = pane.program_status.clone() else {
                    continue;
                };
                if matches!(status.state, ProgramState::Idle) {
                    continue;
                }
                out.push(InboxEntry {
                    pane_id: pane.id,
                    tab_id: tab.id,
                    tab_title: title.clone(),
                    status,
                    has_unread: pane.has_unread,
                    revision: snapshot.revision,
                });
            }
        }
    }
    out.sort_by_key(|e| (rank(e.status.state), e.pane_id.0));
    out
}

/// 是否落后：拉取 revision 与当前快照 revision 不一致即 `stale` 可刷新。
pub fn is_stale(entry_revision: u64, current_revision: u64) -> bool {
    entry_revision != current_revision
}

/// 有未读程序状态（用于 Inbox 入口提醒点；`blocked/done/error`）。
pub fn has_unread_entries(snapshot: &WorkspaceSnapshot) -> bool {
    snapshot.projects.iter().any(|project| {
        project.tabs.iter().any(|tab| {
            tab.layout
                .leaves()
                .any(|pane| pane.has_unread && pane.program_status.is_some())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossh_core::terminal::{ProgramSource, ProgramStatus};
    use crossh_session::workspace::{
        PaneNodeSnapshot, PaneSnapshot, PaneStatus, PaneStatusReason, ProjectId, ProjectSnapshot,
        TabSnapshot, TermSize, WorkspaceSnapshot,
    };
    use std::path::PathBuf;

    fn status(state: ProgramState, app: &str) -> ProgramStatus {
        ProgramStatus {
            state,
            app: Some(app.into()),
            msg: None,
            progress: None,
            id: None,
            kind: None,
            title: None,
            source: ProgramSource::Osc7501,
        }
    }

    fn pane(id: u64, status: Option<ProgramStatus>, unread: bool) -> PaneSnapshot {
        PaneSnapshot {
            id: PaneId(id),
            cwd: PathBuf::from("/tmp"),
            size: TermSize::default(),
            session: None,
            cwd_available: true,
            status: PaneStatus::Dormant {
                reason: PaneStatusReason::NotStarted,
            },
            program_status: status,
            has_unread: unread,
        }
    }

    fn snapshot_with(entries: Vec<(u64, u64, ProgramStatus, bool)>) -> WorkspaceSnapshot {
        // entries: (tab_id, pane_id, status, unread)
        let mut tabs = Vec::new();
        for (tab_id, pane_id, st, unread) in entries {
            tabs.push(TabSnapshot {
                id: TabId(tab_id),
                title: Some(format!("tab-{tab_id}")),
                default_command: None,
                active_pane: Some(PaneId(pane_id)),
                layout: PaneNodeSnapshot::Leaf(pane(pane_id, Some(st), unread)),
            });
        }
        WorkspaceSnapshot {
            revision: 7,
            active_project: Some(ProjectId(1)),
            projects: vec![ProjectSnapshot {
                id: ProjectId(1),
                root: PathBuf::from("/tmp"),
                name: None,
                available: true,
                active_tab: None,
                tabs,
            }],
            storage_error: None,
            attached_clients: 0,
        }
    }

    #[test]
    fn inbox_sorts_blocked_first_and_marks_unread() {
        let snapshot = snapshot_with(vec![
            (1, 11, status(ProgramState::Done, "a"), false),
            (2, 12, status(ProgramState::Blocked, "b"), true),
            (3, 13, status(ProgramState::Working, "c"), false),
        ]);
        let entries = inbox_entries(&snapshot);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].status.state, ProgramState::Blocked);
        assert!(entries[0].has_unread);
        assert_eq!(entries[1].status.state, ProgramState::Working);
        assert_eq!(entries[0].revision, 7);
        assert!(!is_stale(7, 7));
        assert!(is_stale(6, 7));
        assert!(is_stale(8, 7));
        assert!(has_unread_entries(&snapshot));
    }

    #[test]
    fn inbox_skips_idle_and_stateless() {
        let mut snapshot = snapshot_with(vec![(1, 11, status(ProgramState::Working, "a"), false)]);
        // 手工追加 idle 与无状态 pane
        if let PaneNodeSnapshot::Leaf(leaf) = &mut snapshot.projects[0].tabs[0].layout {
            leaf.program_status = Some(status(ProgramState::Idle, "a"));
        }
        let entries = inbox_entries(&snapshot);
        assert!(entries.is_empty());
    }

    #[test]
    fn inbox_uses_projection_title_with_app_cwd_index_fallback() {
        // 有意收敛：与 tab 条同一 `projection::tab_title`，无标题时不再回落 `tab {id}`。
        // 序号基为下标 +1（与 tab 条一致），tab id 只做身份，不做展示。
        fn untitled_tab(tab_id: u64, pane_id: u64, cwd: &str, st: ProgramStatus) -> TabSnapshot {
            let mut leaf = pane(pane_id, Some(st), false);
            leaf.cwd = PathBuf::from(cwd);
            TabSnapshot {
                id: TabId(tab_id),
                title: None,
                default_command: None,
                active_pane: Some(PaneId(pane_id)),
                layout: PaneNodeSnapshot::Leaf(leaf),
            }
        }
        fn working_without_app() -> ProgramStatus {
            ProgramStatus {
                state: ProgramState::Working,
                app: None,
                msg: None,
                progress: None,
                id: None,
                kind: None,
                title: None,
                source: ProgramSource::Osc7501,
            }
        }
        let snapshot = WorkspaceSnapshot {
            revision: 7,
            active_project: Some(ProjectId(1)),
            projects: vec![ProjectSnapshot {
                id: ProjectId(1),
                root: PathBuf::from("/tmp"),
                name: None,
                available: true,
                active_tab: None,
                tabs: vec![
                    untitled_tab(99, 11, "/tmp/a", status(ProgramState::Working, "opencode")),
                    untitled_tab(100, 12, "/one/b", working_without_app()),
                    untitled_tab(101, 13, "", working_without_app()),
                ],
            }],
            storage_error: None,
            attached_clients: 0,
        };
        let entries = inbox_entries(&snapshot);
        assert_eq!(entries.len(), 3);
        // 序号 0：有 7501 应用名，显示 app。
        assert_eq!(entries[0].tab_title, "opencode");
        // 序号 1：无应用名，回落 cwd 目录名。
        assert_eq!(entries[1].tab_title, "b");
        // 序号 2：无应用名且 cwd 为空，回落序号基 index+1，而非 tab id。
        assert_eq!(entries[2].tab_title, "tab 3");
    }
}
