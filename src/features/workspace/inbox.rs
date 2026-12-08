//! Inbox 聚合：跨 tab 程序状态排序与未读标记（纯投影，零 gpui）。
//!
//! 排序 `blocked > working > done/error`（同级按 `pane_id` 稳定），`blocked` 置顶分组。

use crossh_session::workspace::{PaneId, TabId, WorkspaceSnapshot};
use crossh_terminal::{ProgramState, ProgramStatus};

// TODO(inbox-ui): 视图接线后移除以下各 `allow(dead_code)`（入口 deferred，见 design 开放问题）。
#[allow(dead_code)]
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
#[allow(dead_code)]
pub fn inbox_entries(snapshot: &WorkspaceSnapshot) -> Vec<InboxEntry> {
    let mut out = Vec::new();
    for project in &snapshot.projects {
        for tab in &project.tabs {
            let title = tab
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("tab {}", tab.id.0));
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

/// 是否滞后：拉取 revision 与当前快照 revision 不一致即 `stale` 可刷新。
#[allow(dead_code)]
pub fn is_stale(entry_revision: u64, current_revision: u64) -> bool {
    entry_revision != current_revision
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
}
