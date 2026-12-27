//! 远端 Git 数据源与目标切换/旧代际丢弃的定向测试。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crossh_core::git::{ChangeScan, ChangeStatus, FileChange};
use crossh_core::git_conflict::ConflictResolution;
use crossh_core::git_status::GitStatus;
use crossh_session::data::{DataError, DataTarget, GitBackend, GitTransport};
use crossh_session::data_protocol::{GitOperation, GitRequestOp};
use serde_json::{Value, json};

use super::*;

fn change(path: &str, staged: bool) -> FileChange {
    FileChange {
        path: path.to_string(),
        orig_path: None,
        status: ChangeStatus::Modified,
        staged,
        insertions: 1,
        deletions: 0,
    }
}

fn remote_target() -> DataTarget {
    DataTarget::Remote {
        name: "mac".to_string(),
        fingerprint: "f".repeat(64),
    }
}

struct MockGitTransport {
    calls: Mutex<Vec<GitRequestOp>>,
}

impl MockGitTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<GitRequestOp> {
        self.calls.lock().unwrap().clone()
    }
}

impl GitTransport for MockGitTransport {
    fn execute(&self, op: &GitRequestOp) -> Result<Value, DataError> {
        self.calls.lock().unwrap().push(op.clone());
        Ok(match op {
            GitRequestOp::Status { .. } => json!(null),
            GitRequestOp::ScanChanges { .. } => json!(ChangeScan::default()),
            GitRequestOp::Diff { .. } => json!(null),
            GitRequestOp::ListHistory { .. } => json!({ "entries": [], "refs": [] }),
            GitRequestOp::ShowCommit { .. } => json!({
                "summary": {
                    "id": "abc",
                    "short_id": "abc",
                    "author": "author",
                    "date": "date",
                    "subject": "subject",
                    "parents": [],
                },
                "body": "",
                "files": [],
            }),
            GitRequestOp::ShowCommitFile { .. } => json!(null),
            GitRequestOp::ListBranches { .. } => json!([]),
            GitRequestOp::ListStashes { .. } => json!([]),
            GitRequestOp::ListRemotes { .. } => json!([]),
            GitRequestOp::ListWorktrees { .. } => json!([]),
            GitRequestOp::WorktreeDirty { .. } => json!(false),
            GitRequestOp::WorktreeExists { path } => json!(!path.contains("missing")),
            GitRequestOp::RunOperation { .. } => json!(null),
        })
    }
}

#[test]
fn local_session_requests_stay_local_and_never_use_remote_transport() {
    let mut session = GitSession::new(PathBuf::from("/tmp/local-repo"));
    let request = session.begin_refresh().expect("local refresh should start");
    assert!(request.backend.is_local());
    assert_eq!(request.backend.target(), &DataTarget::Local);
    assert_eq!(request.path, "/tmp/local-repo");
    assert!(session.matches_target(&DataTarget::Local, "/tmp/local-repo"));

    // Local 后端直接走本机目录判断，不经过任何远端传输层。
    let backend = GitBackend::local();
    assert!(backend.is_local());
    assert_eq!(backend.target(), &DataTarget::Local);
    assert!(
        !backend
            .worktree_exists("/crossh-definitely-missing-worktree")
            .unwrap()
    );
}

#[test]
fn remote_backend_requests_carry_target_path_and_all_operation_shapes() {
    let target = remote_target();
    let transport = MockGitTransport::new();
    let backend = GitBackend::with_test_transport(target.clone(), transport.clone());
    assert!(!backend.is_local());
    assert_eq!(backend.target(), &target);

    let path = "/srv/remote/repo";
    assert_eq!(backend.status(path).unwrap(), None);
    assert_eq!(backend.scan_changes(path).unwrap(), ChangeScan::default());
    let entry = change("a.txt", false);
    assert!(backend.diff(path, &entry, false).unwrap().is_none());
    let _ = backend.list_history(path, 5).unwrap();
    let _ = backend.show_commit(path, "abc").unwrap();
    assert!(
        backend
            .show_commit_file(path, "abc", "a.txt", None)
            .unwrap()
            .is_none()
    );
    assert!(backend.list_branches(path).unwrap().is_empty());
    assert!(backend.list_stashes(path).unwrap().is_empty());
    assert!(backend.list_remotes(path).unwrap().is_empty());
    assert!(backend.list_worktrees(path).unwrap().is_empty());
    assert!(!backend.is_worktree_dirty(path).unwrap());
    assert!(backend.worktree_exists("/srv/remote/repo-wt").unwrap());

    let calls = transport.calls();
    assert!(calls.contains(&GitRequestOp::Status {
        path: path.to_string()
    }));
    assert!(calls.contains(&GitRequestOp::ScanChanges {
        path: path.to_string()
    }));
    assert!(calls.contains(&GitRequestOp::Diff {
        path: path.to_string(),
        entry: entry.clone(),
        staged: false,
    }));
    assert!(calls.contains(&GitRequestOp::ListHistory {
        path: path.to_string(),
        limit: 5,
    }));
    assert!(calls.contains(&GitRequestOp::ShowCommit {
        path: path.to_string(),
        id: "abc".to_string(),
    }));
    assert!(calls.contains(&GitRequestOp::ShowCommitFile {
        path: path.to_string(),
        id: "abc".to_string(),
        file_path: "a.txt".to_string(),
        old_path: None,
    }));
    assert!(calls.contains(&GitRequestOp::ListBranches {
        path: path.to_string()
    }));
    assert!(calls.contains(&GitRequestOp::ListStashes {
        path: path.to_string()
    }));
    assert!(calls.contains(&GitRequestOp::ListRemotes {
        path: path.to_string()
    }));
    assert!(calls.contains(&GitRequestOp::ListWorktrees {
        path: path.to_string()
    }));
    assert!(calls.contains(&GitRequestOp::WorktreeDirty {
        path: path.to_string()
    }));
    assert!(calls.contains(&GitRequestOp::WorktreeExists {
        path: "/srv/remote/repo-wt".to_string()
    }));

    let operations = vec![
        GitOperation::Stage(vec!["a.txt".to_string()]),
        GitOperation::Unstage(vec!["b.txt".to_string()]),
        GitOperation::Discard(vec!["c.txt".to_string()]),
        GitOperation::StageHunk {
            entry: entry.clone(),
            hunk_index: 1,
        },
        GitOperation::UnstageHunk {
            entry: entry.clone(),
            hunk_index: 2,
        },
        GitOperation::Commit("message".to_string()),
        GitOperation::Push,
        GitOperation::Pull,
        GitOperation::SwitchBranch("main".to_string()),
        GitOperation::StashPush,
        GitOperation::StashApply("stash@{0}".to_string()),
        GitOperation::StashPop("stash@{1}".to_string()),
        GitOperation::StashDrop("stash@{2}".to_string()),
        GitOperation::FetchRemote("origin".to_string()),
        GitOperation::FetchAllRemotes,
        GitOperation::AddRemote {
            name: "upstream".to_string(),
            url: "https://example.invalid/repo.git".to_string(),
        },
        GitOperation::RemoveRemote("upstream".to_string()),
        GitOperation::WorktreeAdd {
            path: "/srv/remote/wt".to_string(),
            branch: Some("topic".to_string()),
        },
        GitOperation::WorktreeRemove {
            path: "/srv/remote/wt".to_string(),
            force: true,
        },
        GitOperation::WorktreeLock("/srv/remote/wt".to_string()),
        GitOperation::WorktreeUnlock("/srv/remote/wt".to_string()),
        GitOperation::WorktreePrune,
        GitOperation::ResolveConflict {
            path: "a.txt".to_string(),
            resolution: ConflictResolution::Ours,
        },
    ];
    let before = transport.calls().len();
    for operation in &operations {
        backend.execute(path, operation).unwrap();
    }
    let calls = transport.calls();
    let run_ops = &calls[before..];
    assert_eq!(run_ops.len(), operations.len());
    for (operation, recorded) in operations.iter().zip(run_ops) {
        assert_eq!(
            recorded,
            &GitRequestOp::RunOperation {
                path: path.to_string(),
                operation: operation.clone(),
            }
        );
    }

    // 非法远端路径必须在发请求前拒绝，不进入传输层。
    let calls_before_reject = transport.calls().len();
    assert!(backend.worktree_exists("/bad\npath").is_err());
    assert_eq!(transport.calls().len(), calls_before_reject);
}

#[test]
fn switch_target_resets_state_and_ignores_stale_results() {
    let local_change = change("old.txt", false);
    let mut session = GitSession::new(PathBuf::from("/tmp/old-repo"));
    let initial = session.begin_refresh().unwrap();
    let completion = session.apply_scan(
        initial,
        Ok(ChangeScan {
            changes: vec![local_change.clone()],
            status: Some(GitStatus::default()),
        }),
    );
    assert!(completion.state_changed);
    session.select(ChangeKey::from(&local_change), false, false);
    let stale_scan = session.begin_refresh().unwrap();
    let stale_diff = session.begin_diff().unwrap();
    let stale_operation = session
        .begin_operation(
            GitOperation::Stage(vec!["old.txt".to_string()]),
            None,
            false,
        )
        .unwrap();

    let target = remote_target();
    let transport = MockGitTransport::new();
    let backend = GitBackend::with_test_transport(target.clone(), transport);
    session.switch_target(PathBuf::from("/srv/repo"), "/srv/repo".to_string(), backend);

    assert!(session.matches_target(&target, "/srv/repo"));
    assert!(session.changes.is_empty());
    assert_eq!(session.selected, None);
    assert_eq!(session.status, None);
    assert_eq!(session.operation, OperationState::Idle);
    assert!(session.diff_in_flight.is_none());
    assert!(session.initial_loading);

    let fresh = session.begin_refresh().unwrap();
    assert_eq!(fresh.backend.target(), &target);
    assert_eq!(fresh.path, "/srv/repo");

    // 旧路径/旧目标的回执必须被丢弃，且不能结束新会话的在途刷新。
    let stale_completion = session.apply_scan(
        stale_scan,
        Ok(ChangeScan {
            changes: vec![local_change],
            status: None,
        }),
    );
    assert!(!stale_completion.state_changed);
    assert!(session.changes.is_empty());
    assert!(!session.apply_diff(stale_diff, Ok(None)));
    let stale_operation_completion = session.apply_operation(stale_operation, Ok(()));
    assert!(!stale_operation_completion.accepted);
    assert_eq!(session.operation, OperationState::Idle);
    // fresh refresh 仍在途：重复开始刷新会被合并。
    assert!(session.begin_refresh().is_none());

    let remote_change = change("new.txt", false);
    let fresh_completion = session.apply_scan(
        fresh,
        Ok(ChangeScan {
            changes: vec![remote_change.clone()],
            status: None,
        }),
    );
    assert!(fresh_completion.state_changed);
    assert_eq!(session.changes, vec![remote_change]);
}

#[test]
fn switch_away_and_back_to_same_path_rejects_old_inflight_responses() {
    let target = remote_target();
    let backend = GitBackend::with_test_transport(target, MockGitTransport::new());
    let path = "/srv/a";
    let mut session =
        GitSession::new_with_backend(PathBuf::from(path), path.to_string(), backend.clone());
    let seed_scan = session.begin_refresh().unwrap();
    let old_change = change("same.txt", false);
    assert!(
        session
            .apply_scan(
                seed_scan,
                Ok(ChangeScan {
                    changes: vec![old_change.clone()],
                    status: None,
                }),
            )
            .state_changed
    );
    session.select(ChangeKey::from(&old_change), false, false);
    let old_diff = session.begin_diff().unwrap();
    let old_operation = session
        .begin_operation(
            GitOperation::Stage(vec!["same.txt".to_string()]),
            None,
            false,
        )
        .unwrap();
    let old_branch = session.branch.begin_list(false).unwrap();
    let old_history = session.history.begin_list(false).unwrap();
    let old_remote = session.remote.begin_list(false).unwrap();
    let old_stash = session.stash.begin_list(false).unwrap();
    let old_worktree = session.worktree.begin_list(false).unwrap();
    let old_scan = session.begin_refresh().unwrap();

    // 切到另一路径再切回同一 target/path：状态重置，但代际必须继续前进。
    session.switch_target(
        PathBuf::from("/srv/b"),
        "/srv/b".to_string(),
        backend.clone(),
    );
    session.switch_target(PathBuf::from(path), path.to_string(), backend);
    let fresh_scan = session.begin_refresh().unwrap();
    let stale_scan = session.apply_scan(
        old_scan,
        Ok(ChangeScan {
            changes: vec![old_change.clone()],
            status: None,
        }),
    );
    assert!(!stale_scan.state_changed, "切回前的旧扫描必须被丢弃");
    assert!(session.changes.is_empty());
    assert!(
        session.begin_refresh().is_none(),
        "旧扫描不得结束切回后新会话的在途刷新"
    );
    assert!(
        session
            .apply_scan(
                fresh_scan,
                Ok(ChangeScan {
                    changes: vec![old_change.clone()],
                    status: None,
                }),
            )
            .state_changed
    );
    session.select(ChangeKey::from(&old_change), false, false);
    assert_eq!(session.diff_in_flight.as_ref(), None);
    let fresh_diff = session.begin_diff().unwrap();
    assert!(!session.apply_diff(old_diff, Ok(None)));
    assert!(
        session.diff_in_flight.is_some(),
        "旧 diff 回执不得清掉新请求的 in-flight 标记"
    );
    assert!(session.apply_diff(fresh_diff, Ok(None)));

    let fresh_operation = session
        .begin_operation(
            GitOperation::Stage(vec!["same.txt".to_string()]),
            None,
            false,
        )
        .unwrap();
    let stale_op = session.apply_operation(old_operation, Ok(()));
    assert!(!stale_op.accepted, "切回前的旧操作回执必须被丢弃");
    assert_eq!(session.operation, OperationState::Running);
    assert!(session.apply_operation(fresh_operation, Ok(())).accepted);
    assert_eq!(session.operation, OperationState::Idle);

    assert!(!session.branch.apply_list(
        old_branch,
        Err(GitError::CommandFailed("stale".to_string()))
    ));
    assert!(!session.history.apply_list(
        old_history,
        Err(GitError::CommandFailed("stale".to_string()))
    ));
    assert!(!session.remote.apply_list(
        old_remote,
        Err(GitError::CommandFailed("stale".to_string()))
    ));
    assert!(
        !session
            .stash
            .apply_list(old_stash, Err(GitError::CommandFailed("stale".to_string())))
    );
    assert!(!session.worktree.apply_list(
        old_worktree,
        Err(GitError::CommandFailed("stale".to_string()))
    ));
    assert!(session.branch.entries.is_empty());
    assert!(session.history.entries.is_empty());
    assert!(session.remote.entries.is_empty());
    assert!(session.stash.entries.is_empty());
    assert!(session.worktree.entries.is_empty());
}

#[test]
fn remote_worktree_exists_uses_backend_not_local_fs() {
    let target = remote_target();
    let transport = MockGitTransport::new();
    let backend = GitBackend::with_test_transport(target, transport.clone());
    let path = "/definitely/not/on/this/host/crossh-worktree";
    assert!(!std::path::Path::new(path).is_dir());
    assert!(
        backend.worktree_exists(path).unwrap(),
        "远端存在的 worktree 即使本机不存在也必须可打开"
    );
    let missing = "/definitely/missing/on/remote/host";
    assert!(
        !backend.worktree_exists(missing).unwrap(),
        "两端都不存在时由远端判定为缺失，窗口据此拒绝并刷新列表"
    );
    assert!(
        !GitBackend::local().worktree_exists(path).unwrap(),
        "本地后端仍按本机文件系统判定"
    );
    assert!(transport.calls().contains(&GitRequestOp::WorktreeExists {
        path: path.to_string()
    }));
    assert!(transport.calls().contains(&GitRequestOp::WorktreeExists {
        path: missing.to_string()
    }));
}
