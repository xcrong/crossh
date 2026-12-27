//! 远端 Git / 笔记结构化 RPC 的线缆载荷（`GitRequest`/`GitReply`/`NoteRequest`/`NoteReply`）。
//!
//! - 请求是单帧 JSON（带单调递增 `request_id`）。
//! - 应答是分片 JSON：结果先序列化为 JSON 字符串，按 UTF-8 字符边界切块，
//!   每片带 `request_id` / `seq` / `done`，错误用单帧 `error` 承载。
//! - 分片上限留在 `MAX_FRAME`（8 MiB）以内；单请求重组上限由调用方按类别限制。

use serde::{Deserialize, Serialize};

use crossh_core::git::{FileChange, validate_file_change_paths, validate_repo_relative_path};
use crossh_core::git_conflict::ConflictResolution;

/// 通用单请求重组上限（Git 结果 / 笔记单条操作）。
pub const MAX_DATA_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// 笔记 `list` / `search` 的单请求重组上限（满长度笔记列表可超过 64 MiB）。
pub const MAX_NOTE_RESPONSE_BYTES: usize = 256 * 1024 * 1024;
/// 单分片原始字符字节数：JSON 字符串再转义最多约 2x，留足余量低于 8 MiB 帧上限。
pub const REPLY_CHUNK_BYTES: usize = 2 * 1024 * 1024;

/// Git 写操作（与 `crossh-git-view` 的 `GitOperation` 同一枚举）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitOperation {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    Discard(Vec<String>),
    StageHunk {
        entry: FileChange,
        hunk_index: usize,
    },
    UnstageHunk {
        entry: FileChange,
        hunk_index: usize,
    },
    Commit(String),
    Push,
    Pull,
    SwitchBranch(String),
    StashPush,
    StashApply(String),
    StashPop(String),
    StashDrop(String),
    FetchRemote(String),
    FetchAllRemotes,
    AddRemote {
        name: String,
        url: String,
    },
    RemoveRemote(String),
    WorktreeAdd {
        path: String,
        branch: Option<String>,
    },
    WorktreeRemove {
        path: String,
        force: bool,
    },
    WorktreeLock(String),
    WorktreeUnlock(String),
    WorktreePrune,
    ResolveConflict {
        path: String,
        resolution: ConflictResolution,
    },
}

/// Git 请求载荷。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GitRequest {
    pub request_id: u64,
    pub op: GitRequestOp,
}

/// Git 查询 / 操作。`path` 是仓库所在端（本机或远端）的路径字符串。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum GitRequestOp {
    Status {
        path: String,
    },
    ScanChanges {
        path: String,
    },
    Diff {
        path: String,
        entry: FileChange,
        staged: bool,
    },
    ListHistory {
        path: String,
        limit: usize,
    },
    ShowCommit {
        path: String,
        id: String,
    },
    ShowCommitFile {
        path: String,
        id: String,
        file_path: String,
        old_path: Option<String>,
    },
    ListBranches {
        path: String,
    },
    ListStashes {
        path: String,
    },
    ListRemotes {
        path: String,
    },
    ListWorktrees {
        path: String,
    },
    WorktreeDirty {
        path: String,
    },
    WorktreeExists {
        path: String,
    },
    RunOperation {
        path: String,
        operation: GitOperation,
    },
}

impl GitRequestOp {
    /// 写操作走 daemon 级写锁；读查询并发。
    pub fn is_write(&self) -> bool {
        matches!(self, Self::RunOperation { .. })
    }
}

/// 笔记请求载荷。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteRequest {
    pub request_id: u64,
    pub op: NoteRequestOp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum NoteRequestOp {
    Open,
    List,
    Search {
        query: String,
    },
    Create {
        content: String,
        #[serde(default)]
        op_id: Option<String>,
    },
    Update {
        id: i64,
        content: String,
        #[serde(default)]
        op_id: Option<String>,
    },
    SetPinned {
        id: i64,
        pinned: bool,
    },
    Delete {
        id: i64,
    },
    Restore {
        id: i64,
    },
    Purge {
        older_than_secs: i64,
    },
}

impl NoteRequestOp {
    pub fn is_write(&self) -> bool {
        matches!(
            self,
            Self::Create { .. }
                | Self::Update { .. }
                | Self::SetPinned { .. }
                | Self::Delete { .. }
                | Self::Restore { .. }
                | Self::Purge { .. }
        )
    }

    /// `list` / `search` 允许更大的重组上限。
    pub fn is_list_or_search(&self) -> bool {
        matches!(self, Self::List | Self::Search { .. })
    }

    /// 单请求重组上限：列表/检索 256 MiB，其余笔记操作 64 MiB。
    pub fn max_response_bytes(&self) -> usize {
        if self.is_list_or_search() {
            MAX_NOTE_RESPONSE_BYTES
        } else {
            MAX_DATA_RESPONSE_BYTES
        }
    }
}

/// 固定错误码 + 文案（不含令牌 / 正文 / 仓库数据）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataErrorPayload {
    pub code: String,
    pub message: String,
}

impl DataErrorPayload {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// 应答分片（`GitReply` / `NoteReply` 共用）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataReplyChunk {
    pub request_id: u64,
    pub seq: u32,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<DataErrorPayload>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chunk: String,
}

/// 笔记库打开状态（`NoteRequestOp::Open` 应答）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteOpenStatus {
    pub recovered_from: Option<String>,
}

/// 在 UTF-8 字符边界把结果字符串切成不超过 `max_bytes` 的块；空串也产生一块。
pub fn split_reply_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut last_end = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.peek().copied() {
        let end = index + ch.len_utf8();
        if end - start > max_bytes && last_end > start {
            out.push(text[start..last_end].to_string());
            start = last_end;
        }
        last_end = end;
        chars.next();
    }
    if last_end > start {
        out.push(text[start..last_end].to_string());
    }
    out
}

/// 校验 Git 请求内所有仓库内相对路径（客户端可伪造的 `FileChange`、操作路径等）。
pub fn validate_git_request_op(op: &GitRequestOp) -> Result<(), &'static str> {
    match op {
        GitRequestOp::Diff { entry, .. } => validate_file_change_paths(entry),
        GitRequestOp::ShowCommitFile {
            file_path,
            old_path,
            ..
        } => {
            validate_repo_relative_path(file_path)?;
            if let Some(old_path) = old_path {
                validate_repo_relative_path(old_path)?;
            }
            Ok(())
        }
        GitRequestOp::RunOperation { operation, .. } => match operation {
            GitOperation::Stage(paths)
            | GitOperation::Unstage(paths)
            | GitOperation::Discard(paths) => {
                for path in paths {
                    validate_repo_relative_path(path)?;
                }
                Ok(())
            }
            GitOperation::StageHunk { entry, .. } | GitOperation::UnstageHunk { entry, .. } => {
                validate_file_change_paths(entry)
            }
            GitOperation::ResolveConflict { path, .. } => validate_repo_relative_path(path),
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

/// 校验远端路径字符串：只拒绝空串与控制字符（存在性由仓库所在端判定）。
pub fn validate_remote_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("path must not be empty");
    }
    if path.chars().any(char::is_control) {
        return Err("path contains control characters");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_respect_utf8_boundaries_and_empty_result() {
        let text = "a中b文c";
        let chunks = split_reply_chunks(text, 4);
        assert_eq!(chunks.concat(), text);
        assert!(chunks.iter().all(|chunk| chunk.len() <= 4));
        assert_eq!(split_reply_chunks("", 8), vec![String::new()]);
    }

    #[test]
    fn remote_path_rejects_empty_and_control_chars() {
        assert!(validate_remote_path("/repo/sub").is_ok());
        assert!(validate_remote_path("C:\\repo").is_ok());
        assert!(validate_remote_path("").is_err());
        assert!(validate_remote_path("/re\npo").is_err());
        assert!(validate_remote_path("/re\0po").is_err());
        assert!(validate_remote_path("/re\tpo").is_err());
        assert!(validate_remote_path("/re\x1bpo").is_err());
    }

    #[test]
    fn reply_limits_match_contract() {
        assert_eq!(MAX_DATA_RESPONSE_BYTES, 64 * 1024 * 1024);
        assert_eq!(MAX_NOTE_RESPONSE_BYTES, 256 * 1024 * 1024);
        assert_eq!(REPLY_CHUNK_BYTES, 2 * 1024 * 1024);
        assert_eq!(
            NoteRequestOp::List.max_response_bytes(),
            MAX_NOTE_RESPONSE_BYTES
        );
        assert_eq!(
            NoteRequestOp::Search { query: "a".into() }.max_response_bytes(),
            MAX_NOTE_RESPONSE_BYTES
        );
        assert_eq!(
            NoteRequestOp::Create {
                content: "a".into(),
                op_id: None,
            }
            .max_response_bytes(),
            MAX_DATA_RESPONSE_BYTES
        );
    }

    #[test]
    fn git_result_types_roundtrip_json() {
        use crossh_core::git::{
            ChangeScan, ChangeStatus, DiffLine, DiffLineKind, FileChange, FileDiff,
        };
        use crossh_core::git_branch::BranchSummary;
        use crossh_core::git_conflict::ConflictResolution;
        use crossh_core::git_history::{
            CommitDetail, CommitFileChange, CommitSummary, HistoryRef, HistoryRefKind,
            HistorySnapshot,
        };
        use crossh_core::git_remote::RemoteSummary;
        use crossh_core::git_stash::StashSummary;
        use crossh_core::git_status::GitStatus;
        use crossh_core::git_worktree::WorktreeSummary;

        fn roundtrip<T>(value: T)
        where
            T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
        {
            let bytes = serde_json::to_vec(&value).unwrap();
            let back: T = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(back, value);
        }

        let summary = CommitSummary {
            id: "abc123".to_string(),
            short_id: "abc123".to_string(),
            author: "Author".to_string(),
            date: "2026-12-27".to_string(),
            subject: "subject".to_string(),
            parents: vec!["parent".to_string()],
        };
        roundtrip(FileChange {
            path: "a.txt".to_string(),
            orig_path: Some("old.txt".to_string()),
            status: ChangeStatus::Renamed,
            staged: true,
            insertions: 2,
            deletions: 1,
        });
        roundtrip(FileDiff {
            old_path: Some("old.txt".to_string()),
            new_path: Some("a.txt".to_string()),
            lines: vec![DiffLine {
                kind: DiffLineKind::Added,
                hunk_index: Some(0),
                old_ln: None,
                new_ln: Some(1),
                text: "text".to_string(),
            }],
            binary: false,
        });
        roundtrip(GitStatus {
            branch: "main".to_string(),
            commit: "abc1234".to_string(),
            ahead: 1,
            behind: 2,
            staged: 3,
            modified: 4,
            untracked: 5,
            conflicts: 6,
            insertions: 7,
            deletions: 8,
        });
        roundtrip(ChangeScan {
            changes: vec![FileChange {
                path: "a.txt".to_string(),
                orig_path: None,
                status: ChangeStatus::Modified,
                staged: false,
                insertions: 1,
                deletions: 1,
            }],
            status: Some(GitStatus::default()),
        });
        roundtrip(HistorySnapshot {
            entries: vec![summary.clone()],
            refs: vec![HistoryRef {
                name: "main".to_string(),
                target: "abc123".to_string(),
                kind: HistoryRefKind::LocalBranch,
                current: true,
            }],
        });
        roundtrip(CommitDetail {
            summary,
            body: "body".to_string(),
            files: vec![CommitFileChange {
                path: "a.txt".to_string(),
                old_path: Some("old.txt".to_string()),
                insertions: 2,
                deletions: 1,
                binary: false,
            }],
        });
        roundtrip(BranchSummary {
            name: "main".to_string(),
            current: true,
            upstream: Some("origin/main".to_string()),
            ahead: 1,
            behind: 2,
            upstream_gone: false,
            subject: "subject".to_string(),
        });
        roundtrip(StashSummary {
            selector: "stash@{0}".to_string(),
            id: "abc".to_string(),
            date: "date".to_string(),
            message: "message".to_string(),
        });
        roundtrip(RemoteSummary {
            name: "origin".to_string(),
            fetch_url: Some("https://example.invalid/repo.git".to_string()),
            push_url: Some("https://example.invalid/push.git".to_string()),
        });
        roundtrip(WorktreeSummary {
            path: "/repo".to_string(),
            head: "abc".to_string(),
            branch: Some("main".to_string()),
            detached: false,
            bare: false,
            locked: true,
            lock_reason: Some("reason".to_string()),
            prunable: false,
            prunable_reason: None,
            is_main: true,
        });
        for resolution in [
            ConflictResolution::Ours,
            ConflictResolution::Theirs,
            ConflictResolution::MarkResolved,
        ] {
            roundtrip(resolution);
        }
    }

    #[test]
    fn reply_chunk_roundtrip() {
        let chunk = DataReplyChunk {
            request_id: 7,
            seq: 0,
            done: true,
            error: None,
            chunk: "{\"ok\":true}".to_string(),
        };
        let json = serde_json::to_vec(&chunk).unwrap();
        assert_eq!(
            serde_json::from_slice::<DataReplyChunk>(&json).unwrap(),
            chunk
        );
    }
}
