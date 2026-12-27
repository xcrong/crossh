//! Git 数据后端：本地沿用 `crossh-core` 函数，远端走 `DataClient` 结构化 RPC。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;

use crossh_core::git::{self, ChangeScan, FileChange, FileDiff, GitError, GitSyncOperation};
use crossh_core::git_branch::{BranchSummary, list_branches, switch_branch};
use crossh_core::git_conflict::resolve_conflict;
use crossh_core::git_history::{
    CommitDetail, HistorySnapshot, list_history, show_commit, show_commit_file,
};
use crossh_core::git_remote::{
    RemoteSummary, add_remote, fetch_all_remotes, fetch_remote, list_remotes, remove_remote,
};
use crossh_core::git_stash::{
    StashSummary, apply_stash, drop_stash, list_stashes, pop_stash, push_stash,
};
use crossh_core::git_status::GitStatus;
use crossh_core::git_worktree::{
    WorktreeSummary, add_worktree, is_worktree_directory, is_worktree_dirty, list_worktrees,
    lock_worktree, prune_worktrees, remove_worktree, unlock_worktree,
};

use crate::data::DataTarget;
use crate::data::client::{DataClient, GIT_READ_TIMEOUT, GIT_WRITE_TIMEOUT, serialize_request};
use crate::data_protocol::{
    GitOperation, GitRequest, GitRequestOp, MAX_DATA_RESPONSE_BYTES, validate_git_request_op,
    validate_remote_path,
};
use crate::protocol::MessageKind;
use crate::remote::RemoteBinding;

/// 测试/视觉夹具用传输层：接收解码后的 Git 操作并返回 JSON 结果或 `DataError`。
#[cfg(any(test, feature = "test-support"))]
pub trait GitTransport: Send + Sync {
    fn execute(&self, op: &GitRequestOp) -> Result<serde_json::Value, crate::data::DataError>;
}

/// Git View / 状态栏共用的数据源。`Clone` 只是克隆 `DataTarget` 与 `Arc<DataClient>`。
#[derive(Clone)]
pub struct GitBackend {
    target: DataTarget,
    client: Option<Arc<DataClient>>,
    #[cfg(any(test, feature = "test-support"))]
    test_transport: Option<Arc<dyn GitTransport>>,
}

impl GitBackend {
    pub fn local() -> Self {
        Self {
            target: DataTarget::Local,
            client: None,
            #[cfg(any(test, feature = "test-support"))]
            test_transport: None,
        }
    }

    pub fn remote(binding: &RemoteBinding) -> Self {
        Self::with_client(
            DataTarget::from_binding(binding),
            Arc::new(DataClient::new(binding)),
        )
    }

    pub fn with_client(target: DataTarget, client: Arc<DataClient>) -> Self {
        Self {
            target,
            client: Some(client),
            #[cfg(any(test, feature = "test-support"))]
            test_transport: None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_test_transport(target: DataTarget, transport: Arc<dyn GitTransport>) -> Self {
        Self {
            target,
            client: None,
            test_transport: Some(transport),
        }
    }

    pub fn target(&self) -> &DataTarget {
        &self.target
    }

    pub fn is_local(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.test_transport.is_some() {
            return false;
        }
        self.client.is_none()
    }

    fn remote_request<T: DeserializeOwned>(
        &self,
        op: GitRequestOp,
        timeout: Duration,
    ) -> Result<T, GitError> {
        validate_remote_path(request_path(&op))
            .map_err(|message| GitError::CommandFailed(message.to_string()))?;
        validate_git_request_op(&op)
            .map_err(|message| GitError::CommandFailed(message.to_string()))?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(transport) = &self.test_transport {
            let value = transport
                .execute(&op)
                .map_err(|error| GitError::CommandFailed(error.message))?;
            return serde_json::from_value(value).map_err(|error| {
                GitError::CommandFailed(format!("invalid test git reply: {error}"))
            });
        }
        let Some(client) = self.client.as_ref() else {
            return Err(GitError::CommandFailed(
                "remote git backend requires a data client".to_string(),
            ));
        };
        let request_op = op;
        client
            .request(
                MessageKind::GitRequest,
                timeout,
                MAX_DATA_RESPONSE_BYTES,
                move |request_id| {
                    serialize_request(&GitRequest {
                        request_id,
                        op: request_op.clone(),
                    })
                },
            )
            .map_err(|error| GitError::CommandFailed(error.message))
    }

    /// 状态栏查询：`Ok(None)` 非仓库，`Err` 连接/daemon 错误。
    pub fn status(&self, path: &str) -> Result<Option<GitStatus>, String> {
        if self.is_local() {
            return Ok(crossh_core::git_status::inspect(Path::new(path)));
        }
        self.remote_request::<Option<GitStatus>>(
            GitRequestOp::Status {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
        .map_err(|error| error.to_string())
    }

    pub fn scan_changes(&self, path: &str) -> Result<ChangeScan, GitError> {
        if self.is_local() {
            return git::scan_changes(Path::new(path));
        }
        self.remote_request(
            GitRequestOp::ScanChanges {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn diff(
        &self,
        path: &str,
        entry: &FileChange,
        staged: bool,
    ) -> Result<Option<FileDiff>, GitError> {
        if self.is_local() {
            return git::diff(Path::new(path), entry, staged);
        }
        self.remote_request(
            GitRequestOp::Diff {
                path: path.to_string(),
                entry: entry.clone(),
                staged,
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn list_history(&self, path: &str, limit: usize) -> Result<HistorySnapshot, GitError> {
        if self.is_local() {
            return list_history(Path::new(path), limit);
        }
        self.remote_request(
            GitRequestOp::ListHistory {
                path: path.to_string(),
                limit,
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn show_commit(&self, path: &str, id: &str) -> Result<CommitDetail, GitError> {
        if self.is_local() {
            return show_commit(Path::new(path), id);
        }
        self.remote_request(
            GitRequestOp::ShowCommit {
                path: path.to_string(),
                id: id.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn show_commit_file(
        &self,
        path: &str,
        id: &str,
        file_path: &str,
        old_path: Option<&str>,
    ) -> Result<Option<FileDiff>, GitError> {
        if self.is_local() {
            return show_commit_file(Path::new(path), id, file_path, old_path);
        }
        self.remote_request(
            GitRequestOp::ShowCommitFile {
                path: path.to_string(),
                id: id.to_string(),
                file_path: file_path.to_string(),
                old_path: old_path.map(str::to_string),
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn list_branches(&self, path: &str) -> Result<Vec<BranchSummary>, GitError> {
        if self.is_local() {
            return list_branches(Path::new(path));
        }
        self.remote_request(
            GitRequestOp::ListBranches {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn list_stashes(&self, path: &str) -> Result<Vec<StashSummary>, GitError> {
        if self.is_local() {
            return list_stashes(Path::new(path));
        }
        self.remote_request(
            GitRequestOp::ListStashes {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn list_remotes(&self, path: &str) -> Result<Vec<RemoteSummary>, GitError> {
        if self.is_local() {
            return list_remotes(Path::new(path));
        }
        self.remote_request(
            GitRequestOp::ListRemotes {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn list_worktrees(&self, path: &str) -> Result<Vec<WorktreeSummary>, GitError> {
        if self.is_local() {
            return list_worktrees(Path::new(path));
        }
        self.remote_request(
            GitRequestOp::ListWorktrees {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    pub fn is_worktree_dirty(&self, path: &str) -> Result<bool, GitError> {
        if self.is_local() {
            return is_worktree_dirty(Path::new(path));
        }
        self.remote_request(
            GitRequestOp::WorktreeDirty {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    /// worktree 存在性由仓库所在端判定（远端路径不要求客户端本机存在）。
    pub fn worktree_exists(&self, path: &str) -> Result<bool, GitError> {
        if self.is_local() {
            return Ok(is_worktree_directory(Path::new(path)));
        }
        self.remote_request(
            GitRequestOp::WorktreeExists {
                path: path.to_string(),
            },
            GIT_READ_TIMEOUT,
        )
    }

    /// 执行写操作（stage/commit/push/pull/fetch/branch/stash/remote/worktree/conflict）。
    pub fn execute(&self, path: &str, operation: &GitOperation) -> Result<(), GitError> {
        if self.is_local() {
            return run_git_operation(path, operation);
        }
        self.remote_request(
            GitRequestOp::RunOperation {
                path: path.to_string(),
                operation: operation.clone(),
            },
            GIT_WRITE_TIMEOUT,
        )
    }

    /// 状态栏 push / pull 入口。
    pub fn execute_sync(&self, path: &str, operation: GitSyncOperation) -> Result<(), GitError> {
        let operation = match operation {
            GitSyncOperation::Push => GitOperation::Push,
            GitSyncOperation::Pull => GitOperation::Pull,
        };
        self.execute(path, &operation)
    }

    /// 状态栏后台 fetch（归写类，5 分钟超时）。
    pub fn fetch_all_remotes(&self, path: &str) -> Result<(), GitError> {
        self.execute(path, &GitOperation::FetchAllRemotes)
    }
}

pub(crate) fn request_path(op: &GitRequestOp) -> &str {
    match op {
        GitRequestOp::Status { path }
        | GitRequestOp::ScanChanges { path }
        | GitRequestOp::Diff { path, .. }
        | GitRequestOp::ListHistory { path, .. }
        | GitRequestOp::ShowCommit { path, .. }
        | GitRequestOp::ShowCommitFile { path, .. }
        | GitRequestOp::ListBranches { path }
        | GitRequestOp::ListStashes { path }
        | GitRequestOp::ListRemotes { path }
        | GitRequestOp::ListWorktrees { path }
        | GitRequestOp::WorktreeDirty { path }
        | GitRequestOp::WorktreeExists { path }
        | GitRequestOp::RunOperation { path, .. } => path,
    }
}

/// 本地 Git 写操作分发的唯一实现：`GitBackend::Local` 与 daemon 处理端共用。
pub(crate) fn run_git_operation(path: &str, operation: &GitOperation) -> Result<(), GitError> {
    let cwd = Path::new(path);
    match operation {
        GitOperation::Stage(paths) => git::stage(cwd, paths),
        GitOperation::Unstage(paths) => git::unstage(cwd, paths),
        GitOperation::Discard(paths) => git::discard_worktree(cwd, paths),
        GitOperation::StageHunk { entry, hunk_index } => git::stage_hunk(cwd, entry, *hunk_index),
        GitOperation::UnstageHunk { entry, hunk_index } => {
            git::unstage_hunk(cwd, entry, *hunk_index)
        }
        GitOperation::Commit(message) => git::commit(cwd, message),
        GitOperation::Push => git::run_git_sync_blocking(cwd, GitSyncOperation::Push),
        GitOperation::Pull => git::run_git_sync_blocking(cwd, GitSyncOperation::Pull),
        GitOperation::SwitchBranch(name) => switch_branch(cwd, name),
        GitOperation::StashPush => push_stash(cwd),
        GitOperation::StashApply(selector) => apply_stash(cwd, selector),
        GitOperation::StashPop(selector) => pop_stash(cwd, selector),
        GitOperation::StashDrop(selector) => drop_stash(cwd, selector),
        GitOperation::FetchRemote(name) => fetch_remote(cwd, name),
        GitOperation::FetchAllRemotes => fetch_all_remotes(cwd),
        GitOperation::AddRemote { name, url } => add_remote(cwd, name, url),
        GitOperation::RemoveRemote(name) => remove_remote(cwd, name),
        GitOperation::WorktreeAdd { path, branch } => add_worktree(cwd, path, branch.as_deref()),
        GitOperation::WorktreeRemove { path, force } => remove_worktree(cwd, path, *force),
        GitOperation::WorktreeLock(path) => lock_worktree(cwd, path, None),
        GitOperation::WorktreeUnlock(path) => unlock_worktree(cwd, path),
        GitOperation::WorktreePrune => prune_worktrees(cwd),
        GitOperation::ResolveConflict { path, resolution } => {
            resolve_conflict(cwd, path, *resolution)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::DaemonAddr;

    #[test]
    fn remote_backend_never_falls_back_to_local_repository() {
        // 远端目标指向不可达 daemon；即使路径在本机真实存在且是 Git 仓库，
        // 也必须报错而不是悄悄改读本机仓库。
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let target = DataTarget::Remote {
            name: "mac".to_string(),
            fingerprint: "a".repeat(64),
        };
        let backend = GitBackend::with_client(
            target,
            Arc::new(DataClient::from_addr(DaemonAddr::local(port, "tok"))),
        );
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let repo_path = repo.to_string_lossy().into_owned();
        assert!(
            GitBackend::local().status(&repo_path).unwrap().is_some(),
            "测试路径应是本机 Git 仓库"
        );
        assert!(backend.status(&repo_path).is_err());
        assert!(backend.worktree_exists(&repo_path).is_err());
    }
}
