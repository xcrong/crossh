//! Git 窗口按 `DataTarget` 区分/复用与标题更新的定向测试。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crossh_core::i18n::text;
use crossh_session::data::{DataError, DataTarget, GitBackend, GitTransport};
use crossh_session::data_protocol::GitRequestOp;
use gpui::{TestAppContext, WindowHandle};
use serde_json::{Value, json};

use super::{GitWindow, open_git_window_with_backend};
use crate::session::OperationState;

fn default_git_reply(op: &GitRequestOp) -> Value {
    match op {
        GitRequestOp::Status { .. } => json!(null),
        GitRequestOp::ScanChanges { .. } => json!({ "changes": [], "status": null }),
        GitRequestOp::Diff { .. } => json!(null),
        GitRequestOp::ListHistory { .. } => json!({ "entries": [], "refs": [] }),
        GitRequestOp::ShowCommit { .. } => json!({
            "summary": {
                "id": "0000000000000000000000000000000000000000",
                "short_id": "0000000",
                "author": "",
                "date": "",
                "subject": "",
                "parents": []
            },
            "body": "",
            "files": []
        }),
        GitRequestOp::ShowCommitFile { .. } => json!(null),
        GitRequestOp::ListBranches { .. }
        | GitRequestOp::ListStashes { .. }
        | GitRequestOp::ListRemotes { .. }
        | GitRequestOp::ListWorktrees { .. } => json!([]),
        GitRequestOp::WorktreeDirty { .. } => json!(false),
        GitRequestOp::WorktreeExists { .. } => json!(true),
        GitRequestOp::RunOperation { .. } => json!(null),
    }
}

struct EmptyGitTransport;

impl GitTransport for EmptyGitTransport {
    fn execute(&self, op: &GitRequestOp) -> Result<Value, DataError> {
        Ok(default_git_reply(op))
    }
}

struct WorktreeProbeTransport {
    exists: Mutex<Result<bool, DataError>>,
    calls: Mutex<Vec<GitRequestOp>>,
}

impl WorktreeProbeTransport {
    fn new(exists: Result<bool, DataError>) -> Arc<Self> {
        Arc::new(Self {
            exists: Mutex::new(exists),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<GitRequestOp> {
        self.calls.lock().unwrap().clone()
    }
}

impl GitTransport for WorktreeProbeTransport {
    fn execute(&self, op: &GitRequestOp) -> Result<Value, DataError> {
        self.calls.lock().unwrap().push(op.clone());
        if let GitRequestOp::WorktreeExists { .. } = op {
            return self
                .exists
                .lock()
                .unwrap()
                .clone()
                .map(|exists| json!(exists));
        }
        Ok(default_git_reply(op))
    }
}

fn backend(target: &DataTarget) -> GitBackend {
    GitBackend::with_test_transport(target.clone(), Arc::new(EmptyGitTransport))
}

fn window_for(cx: &mut TestAppContext, target: &DataTarget) -> Option<WindowHandle<GitWindow>> {
    for handle in cx.windows() {
        if let Some(window) = handle.downcast::<GitWindow>() {
            let matches = window
                .update(cx, |this, _, _| this.session.target() == target)
                .unwrap_or(false);
            if matches {
                return Some(window);
            }
        }
    }
    None
}

fn title_of(window: WindowHandle<GitWindow>, cx: &TestAppContext) -> String {
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.window_title().unwrap_or_default()
}

fn init_git_test_theme(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.init_colors();
        crossh_ui::theme::install_crossh_theme(cx);
    });
}

fn remote_target() -> DataTarget {
    DataTarget::Remote {
        name: "mac".to_string(),
        fingerprint: "a".repeat(64),
    }
}

#[gpui::test]
async fn git_window_open_worktree_remote_success_switches_without_reentrant_panic(
    cx: &mut TestAppContext,
) {
    init_git_test_theme(cx);
    let target = remote_target();
    let transport = WorktreeProbeTransport::new(Ok(true));
    let repo = "/srv/repo";
    let remote_wt = "/definitely/not/on/this/host/crossh-wt";
    assert!(!std::path::Path::new(remote_wt).exists());
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            GitBackend::with_test_transport(target.clone(), transport.clone()),
            cx,
        );
    });
    cx.run_until_parked();
    let window = window_for(cx, &target).expect("remote git window");
    window
        .update(cx, |this, _window, cx| {
            this.open_worktree(remote_wt.to_string(), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "同目标切换路径应复用窗口");
    window
        .update(cx, |this, _window, _cx| {
            assert_eq!(this.session.path, remote_wt);
            assert!(this.session.matches_target(&target, remote_wt));
        })
        .unwrap();
    assert!(
        transport
            .calls()
            .iter()
            .any(|op| matches!(op, GitRequestOp::WorktreeExists { path } if path == remote_wt))
    );
}

#[gpui::test]
async fn git_window_open_missing_remote_worktree_errors_and_refreshes_list(
    cx: &mut TestAppContext,
) {
    init_git_test_theme(cx);
    let target = remote_target();
    let transport = WorktreeProbeTransport::new(Ok(false));
    let repo = "/srv/repo";
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            GitBackend::with_test_transport(target.clone(), transport.clone()),
            cx,
        );
    });
    cx.run_until_parked();
    let window = window_for(cx, &target).expect("remote git window");
    window
        .update(cx, |this, _window, cx| {
            this.open_worktree("/srv/gone".to_string(), cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |this, _window, _cx| {
            assert_eq!(this.session.path, repo, "缺失路径不得打开新会话");
            assert_eq!(
                this.session.operation,
                OperationState::Error(text("git.worktrees_missing"))
            );
        })
        .unwrap();
    assert!(
        transport
            .calls()
            .iter()
            .any(|op| matches!(op, GitRequestOp::ListWorktrees { .. })),
        "路径不存在时必须刷新 Worktrees 列表"
    );
}

#[gpui::test]
async fn git_window_open_worktree_rpc_error_is_not_reported_as_missing(cx: &mut TestAppContext) {
    init_git_test_theme(cx);
    let target = remote_target();
    let transport =
        WorktreeProbeTransport::new(Err(DataError::new("disconnected", "connection lost")));
    let repo = "/srv/repo";
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            GitBackend::with_test_transport(target.clone(), transport.clone()),
            cx,
        );
    });
    cx.run_until_parked();
    let window = window_for(cx, &target).expect("remote git window");
    window
        .update(cx, |this, _window, cx| {
            this.open_worktree("/srv/uncheckable".to_string(), cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |this, _window, _cx| {
            assert_eq!(this.session.path, repo);
            match &this.session.operation {
                OperationState::Error(message) => {
                    assert!(message.contains("connection lost"), "got: {message}");
                    assert_ne!(message, &text("git.worktrees_missing"));
                }
                other => panic!("expected error, got {other:?}"),
            }
        })
        .unwrap();
    assert!(
        !transport
            .calls()
            .iter()
            .any(|op| matches!(op, GitRequestOp::ListWorktrees { .. })),
        "连接错误不得伪装成路径缺失并刷新列表"
    );
}

#[gpui::test]
async fn git_window_open_missing_local_worktree_stays_on_error(cx: &mut TestAppContext) {
    init_git_test_theme(cx);
    let local = DataTarget::Local;
    let repo = "/definitely/not/on/this/host/crossh-local-repo";
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            GitBackend::local(),
            cx,
        );
    });
    cx.run_until_parked();
    let window = window_for(cx, &local).expect("local git window");
    window
        .update(cx, |this, _window, cx| {
            this.open_worktree("/definitely/missing/local-wt".to_string(), cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |this, _window, _cx| {
            assert_eq!(this.session.path, repo);
            assert_eq!(
                this.session.operation,
                OperationState::Error(text("git.worktrees_missing"))
            );
        })
        .unwrap();
}

#[gpui::test]
async fn git_windows_isolate_targets_and_reuse_within_target(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.init_colors();
        crossh_ui::theme::install_crossh_theme(cx);
    });

    let local = DataTarget::Local;
    let remote_a = DataTarget::Remote {
        name: "mac".to_string(),
        fingerprint: "a".repeat(64),
    };
    let remote_b = DataTarget::Remote {
        name: "linux".to_string(),
        fingerprint: "b".repeat(64),
    };
    let remote_a_rebound = DataTarget::Remote {
        name: "mac".to_string(),
        fingerprint: "c".repeat(64),
    };

    let repo = "/srv/repo";
    let other = "/srv/other";
    cx.update(|cx| {
        open_git_window_with_backend(PathBuf::from(repo), repo.to_string(), backend(&local), cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert!(window_for(cx, &local).is_some());
    assert!(window_for(cx, &remote_a).is_none());
    // 同目标同路径再次打开：复用并刷新标题（测试窗口只记录 set_window_title）。
    cx.update(|cx| {
        open_git_window_with_backend(PathBuf::from(repo), repo.to_string(), backend(&local), cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(title_of(window_for(cx, &local).unwrap(), cx), "repo");

    // 同一路径但不同目标：新建独立窗口，绝不复用本机窗口。
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            backend(&remote_a),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert!(window_for(cx, &remote_a).is_some());
    assert_eq!(title_of(window_for(cx, &local).unwrap(), cx), "repo");

    // 同一目标下切换 cwd/path：复用窗口并更新远端路径与标题。
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(other),
            other.to_string(),
            backend(&remote_a),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2, "同目标不同路径仍复用同一窗口");
    let remote_a_window = window_for(cx, &remote_a).unwrap();
    assert_eq!(title_of(remote_a_window, cx), "other — mac");
    remote_a_window
        .update(cx, |this, _, _| {
            assert_eq!(this.session.path, other);
        })
        .unwrap();

    // 两远端同路径：各自独立窗口。
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            backend(&remote_b),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 3);
    assert!(window_for(cx, &remote_b).is_some());
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            backend(&remote_b),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 3);
    assert_eq!(
        title_of(window_for(cx, &remote_b).unwrap(), cx),
        "repo — linux"
    );

    // 同名绑定更换指纹：目标是新身份，不得复用旧窗口或覆盖旧窗口内容。
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            backend(&remote_a_rebound),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 4);
    let rebound = window_for(cx, &remote_a_rebound).unwrap();
    assert_eq!(title_of(rebound, cx), "");
    assert_eq!(title_of(remote_a_window, cx), "other — mac");
    cx.update(|cx| {
        open_git_window_with_backend(
            PathBuf::from(repo),
            repo.to_string(),
            backend(&remote_a_rebound),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 4);
    assert_eq!(title_of(rebound, cx), "repo — mac");
    assert_eq!(title_of(remote_a_window, cx), "other — mac");
    remote_a_window
        .update(cx, |this, _, _| {
            assert_eq!(this.session.path, other);
        })
        .unwrap();
}
