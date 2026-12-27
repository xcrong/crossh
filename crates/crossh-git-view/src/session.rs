//! Git Viewer 的无 UI 会话状态。
//!
//! 这里保存 Git 工作台的领域状态和异步请求上下文，不依赖 GPUI。

use std::collections::BTreeSet;
use std::path::PathBuf;

use crossh_core::git::{ChangeScan, FileChange, FileDiff, GitError};
use crossh_core::git_status::GitStatus;
use crossh_core::terminal::path_display_name;
use crossh_session::data::{DataTarget, GitBackend};

use super::branch::BranchState;
use super::history::HistoryState;
use super::remote::RemoteState;
use super::stash::StashState;
use super::worktree::WorktreeState;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct ChangeKey {
    pub(super) path: String,
    pub(super) staged: bool,
}

impl From<&FileChange> for ChangeKey {
    fn from(change: &FileChange) -> Self {
        Self {
            path: change.path.clone(),
            staged: change.staged,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DiffState {
    Idle,
    Loading(ChangeKey),
    Ready(ChangeKey, Option<FileDiff>),
    Error(ChangeKey, String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum OperationState {
    #[default]
    Idle,
    Running,
    Error(String),
}

/// Git 扫描只允许一个在途请求；重复请求合并为完成后的下一次扫描。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RefreshState {
    in_flight: bool,
    pending: bool,
}

impl RefreshState {
    pub(super) fn request(&mut self) -> bool {
        if self.in_flight {
            self.pending = true;
            false
        } else {
            self.in_flight = true;
            true
        }
    }

    pub(super) fn finish(&mut self) -> bool {
        self.in_flight = false;
        std::mem::take(&mut self.pending)
    }

    pub(super) fn in_flight(self) -> bool {
        self.in_flight
    }
}

pub(super) fn selected_index(
    changes: &[FileChange],
    selected: Option<&ChangeKey>,
) -> Option<usize> {
    selected.and_then(|selected| {
        changes
            .iter()
            .position(|change| ChangeKey::from(change) == *selected)
    })
}

fn reconcile_selection(
    changes: &[FileChange],
    selected: Option<&ChangeKey>,
    selected_changes: &BTreeSet<ChangeKey>,
    previous_index: Option<usize>,
) -> Option<ChangeKey> {
    if let Some(index) = selected_index(changes, selected) {
        return Some(ChangeKey::from(&changes[index]));
    }
    if let Some(change) = changes
        .iter()
        .find(|change| selected_changes.contains(&ChangeKey::from(*change)))
    {
        return Some(ChangeKey::from(change));
    }
    let last = changes.len().checked_sub(1)?;
    let index = previous_index.unwrap_or(0).min(last);
    Some(ChangeKey::from(&changes[index]))
}

fn operation_affects_path(operation: &GitOperation, path: &str) -> bool {
    match operation {
        GitOperation::Stage(paths)
        | GitOperation::Unstage(paths)
        | GitOperation::Discard(paths) => paths.iter().any(|candidate| candidate == path),
        GitOperation::StageHunk { entry, .. } | GitOperation::UnstageHunk { entry, .. } => {
            entry.path == path
        }
        GitOperation::Commit(_)
        | GitOperation::Push
        | GitOperation::Pull
        | GitOperation::SwitchBranch(_)
        | GitOperation::StashPush
        | GitOperation::StashApply(_)
        | GitOperation::StashPop(_)
        | GitOperation::StashDrop(_)
        | GitOperation::FetchRemote(_)
        | GitOperation::FetchAllRemotes
        | GitOperation::AddRemote { .. }
        | GitOperation::RemoveRemote(_)
        | GitOperation::WorktreeAdd { .. }
        | GitOperation::WorktreeRemove { .. }
        | GitOperation::WorktreeLock(_)
        | GitOperation::WorktreeUnlock(_)
        | GitOperation::WorktreePrune => false,
        GitOperation::ResolveConflict {
            path: candidate, ..
        } => candidate == path,
    }
}

pub(super) type GitOperation = crossh_session::data_protocol::GitOperation;

pub(super) struct GitSession {
    pub(super) cwd: PathBuf,
    /// 仓库所在端的原始路径字符串（远端不经过本机路径规范化）。
    pub(super) path: String,
    pub(super) backend: GitBackend,
    pub(super) label: String,
    pub(super) changes: Vec<FileChange>,
    pub(super) status: Option<GitStatus>,
    pub(super) selected: Option<ChangeKey>,
    pub(super) selected_changes: BTreeSet<ChangeKey>,
    pub(super) diff: DiffState,
    pub(super) initial_loading: bool,
    pub(super) refresh: RefreshState,
    pub(super) load_error: Option<String>,
    pub(super) operation: OperationState,
    pub(super) branch: BranchState,
    pub(super) history: HistoryState,
    pub(super) stash: StashState,
    pub(super) remote: RemoteState,
    pub(super) worktree: WorktreeState,
    pub(super) list_generation: u64,
    pub(super) diff_generation: u64,
    pub(super) operation_generation: u64,
    /// 正在读取 diff 的条目：周期刷新不对同一文件重复排队。
    pub(super) diff_in_flight: Option<ChangeKey>,
}

pub(super) struct RefreshRequest {
    pub(super) generation: u64,
    pub(super) backend: GitBackend,
    pub(super) path: String,
    pub(super) previous_index: Option<usize>,
    pub(super) was_initial_loading: bool,
}

pub(super) struct DiffRequest {
    pub(super) generation: u64,
    pub(super) backend: GitBackend,
    pub(super) path: String,
    pub(super) key: ChangeKey,
    pub(super) entry: FileChange,
}

pub(super) struct OperationRequest {
    pub(super) generation: u64,
    pub(super) backend: GitBackend,
    pub(super) path: String,
    pub(super) operation: GitOperation,
    pub(super) desired_selection: Option<ChangeKey>,
    pub(super) desired_selected_changes: BTreeSet<ChangeKey>,
    pub(super) clear_message: bool,
}

pub(super) struct RefreshCompletion {
    pub(super) refresh_again: bool,
    pub(super) reload_diff: bool,
    pub(super) state_changed: bool,
}

pub(super) struct OperationCompletion {
    pub(super) accepted: bool,
    pub(super) clear_message: bool,
}

impl GitSession {
    #[cfg(test)]
    pub(super) fn new(cwd: PathBuf) -> Self {
        let path = cwd.to_string_lossy().into_owned();
        Self::new_with_backend(cwd, path, GitBackend::local())
    }

    pub(super) fn new_with_backend(cwd: PathBuf, path: String, backend: GitBackend) -> Self {
        Self {
            label: path_display_name(&cwd),
            cwd,
            path,
            backend,
            changes: Vec::new(),
            status: None,
            selected: None,
            selected_changes: BTreeSet::new(),
            diff: DiffState::Idle,
            initial_loading: true,
            refresh: RefreshState::default(),
            load_error: None,
            operation: OperationState::Idle,
            branch: BranchState::default(),
            history: HistoryState::default(),
            stash: StashState::default(),
            remote: RemoteState::default(),
            worktree: WorktreeState::default(),
            list_generation: 0,
            diff_generation: 0,
            operation_generation: 0,
            diff_in_flight: None,
        }
    }

    pub(super) fn switch_target(&mut self, cwd: PathBuf, path: String, backend: GitBackend) {
        // 代际计数跨会话单调前进：切走再切回同一 target/path 时，旧请求仍带旧代际，
        // 不能被新会话当作当前请求接受。
        let mut next = Self::new_with_backend(cwd, path, backend);
        next.list_generation = self.list_generation.wrapping_add(1);
        next.diff_generation = self.diff_generation.wrapping_add(1);
        next.operation_generation = self.operation_generation.wrapping_add(1);
        next.branch.carry_generations_from(&self.branch);
        next.history.carry_generations_from(&self.history);
        next.remote.carry_generations_from(&self.remote);
        next.stash.carry_generations_from(&self.stash);
        next.worktree.carry_generations_from(&self.worktree);
        *self = next;
    }

    pub(super) fn matches_target(&self, target: &DataTarget, path: &str) -> bool {
        self.backend.target() == target && self.path == path
    }

    pub(super) fn begin_refresh(&mut self) -> Option<RefreshRequest> {
        if !self.refresh.request() {
            return None;
        }
        self.list_generation = self.list_generation.wrapping_add(1);
        let generation = self.list_generation;
        let previous_index = selected_index(&self.changes, self.selected.as_ref());
        let was_initial_loading = self.initial_loading;
        self.initial_loading = self.changes.is_empty();

        Some(RefreshRequest {
            generation,
            backend: self.backend.clone(),
            path: self.path.clone(),
            previous_index,
            was_initial_loading,
        })
    }

    pub(super) fn apply_scan(
        &mut self,
        request: RefreshRequest,
        scan: Result<ChangeScan, GitError>,
    ) -> RefreshCompletion {
        // 目标/路径或代际已变化（含切走再切回同路径）：旧请求不得触碰新会话状态。
        if request.backend.target() != self.backend.target()
            || request.path != self.path
            || self.list_generation != request.generation
        {
            return RefreshCompletion {
                refresh_again: false,
                reload_diff: false,
                state_changed: false,
            };
        }
        let refresh_again = self.refresh.finish();

        let mut state_changed = request.was_initial_loading;
        let mut reload_diff = false;
        match scan {
            Ok(scan) => {
                let next_selected = reconcile_selection(
                    &scan.changes,
                    self.selected.as_ref(),
                    &self.selected_changes,
                    request.previous_index,
                );
                let mut next_selected_changes = self
                    .selected_changes
                    .iter()
                    .filter(|key| selected_index(&scan.changes, Some(key)).is_some())
                    .cloned()
                    .collect::<BTreeSet<_>>();
                if let Some(selected) = &next_selected {
                    next_selected_changes.insert(selected.clone());
                }
                // 变更条目的元数据不足以判断内容是否变动：未跟踪文件永远 +0/−0，
                // 等行数改写也不会改变增删统计。扫描成功后一律重读 diff，
                // 由 apply_diff 比较内容来决定要不要重绘。
                reload_diff = true;
                state_changed |= self.changes != scan.changes;
                state_changed |= self.selected != next_selected;
                state_changed |= self.selected_changes != next_selected_changes;
                state_changed |= self.status != scan.status;
                state_changed |= self.load_error.take().is_some();
                self.changes = scan.changes;
                self.selected = next_selected;
                self.selected_changes = next_selected_changes;
                self.status = scan.status;
            }
            Err(error) => {
                let error = error.to_string();
                state_changed |= self.load_error.as_deref() != Some(error.as_str());
                self.load_error = Some(error);
            }
        }
        self.initial_loading = false;

        RefreshCompletion {
            refresh_again,
            reload_diff,
            state_changed,
        }
    }

    pub(super) fn select(&mut self, key: ChangeKey, additive: bool, range: bool) {
        if range {
            let target_index = selected_index(&self.changes, Some(&key));
            let anchor_index = selected_index(&self.changes, self.selected.as_ref());
            if let (Some(target_index), Some(anchor_index)) = (target_index, anchor_index) {
                if !additive {
                    self.selected_changes.clear();
                }
                let start = target_index.min(anchor_index);
                let end = target_index.max(anchor_index);
                self.selected_changes
                    .extend(self.changes[start..=end].iter().map(ChangeKey::from));
                self.selected = Some(key);
                return;
            }
        }

        if additive {
            if self.selected_changes.remove(&key) {
                if self.selected.as_ref() == Some(&key) {
                    self.selected = self
                        .changes
                        .iter()
                        .find(|change| self.selected_changes.contains(&ChangeKey::from(*change)))
                        .map(ChangeKey::from);
                }
            } else {
                self.selected_changes.insert(key.clone());
                self.selected = Some(key);
            }
        } else {
            self.selected_changes.clear();
            self.selected_changes.insert(key.clone());
            self.selected = Some(key);
        }
    }

    pub(super) fn select_all(&mut self) {
        self.selected_changes = self.changes.iter().map(ChangeKey::from).collect();
        self.selected = self.changes.first().map(ChangeKey::from);
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected_changes.clear();
        self.selected = None;
    }

    pub(super) fn is_selected(&self, key: &ChangeKey) -> bool {
        self.selected_changes.contains(key)
    }

    pub(super) fn selected_count(&self) -> usize {
        self.selected_changes.len()
    }

    pub(super) fn selected_keys(&self) -> Vec<ChangeKey> {
        self.changes
            .iter()
            .filter_map(|change| {
                let key = ChangeKey::from(change);
                self.selected_changes.contains(&key).then_some(key)
            })
            .collect()
    }

    pub(super) fn selected_paths(&self, staged: bool) -> Vec<String> {
        self.changes
            .iter()
            .filter(|change| {
                change.staged == staged && self.selected_changes.contains(&ChangeKey::from(*change))
            })
            .map(|change| change.path.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub(super) fn discard_paths(&self) -> Vec<String> {
        self.changes
            .iter()
            .filter(|change| {
                !change.staged
                    && !matches!(change.status, crossh_core::git::ChangeStatus::Conflict)
                    && self.selected_changes.contains(&ChangeKey::from(*change))
            })
            .map(|change| change.path.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub(super) fn can_discard_selection(&self) -> bool {
        let selected = self.selected_keys();
        !selected.is_empty()
            && selected.iter().all(|key| {
                self.changes
                    .iter()
                    .find(|change| ChangeKey::from(*change) == *key)
                    .is_some_and(|change| {
                        !change.staged
                            && !matches!(change.status, crossh_core::git::ChangeStatus::Conflict)
                    })
            })
    }

    pub(super) fn begin_diff(&mut self) -> Option<DiffRequest> {
        let Some(index) = selected_index(&self.changes, self.selected.as_ref()) else {
            self.diff = DiffState::Idle;
            return None;
        };
        let entry = self.changes[index].clone();
        let key = ChangeKey::from(&entry);
        // 一次读取还没落地时不重复发起：慢盘上每 2 秒重排一次会让旧结果永远过期。
        if self.diff_in_flight.as_ref() == Some(&key) {
            return None;
        }
        self.diff_in_flight = Some(key.clone());
        self.diff_generation = self.diff_generation.wrapping_add(1);
        let generation = self.diff_generation;
        let keep_current_diff = matches!(
            &self.diff,
            DiffState::Ready(current_key, _) if current_key == &key
        );
        if !keep_current_diff {
            self.diff = DiffState::Loading(key.clone());
        }

        Some(DiffRequest {
            generation,
            backend: self.backend.clone(),
            path: self.path.clone(),
            key,
            entry,
        })
    }

    pub(super) fn target(&self) -> &DataTarget {
        self.backend.target()
    }

    pub(super) fn apply_diff(
        &mut self,
        request: DiffRequest,
        result: Result<Option<FileDiff>, GitError>,
    ) -> bool {
        if request.backend.target() != self.backend.target()
            || request.path != self.path
            || self.diff_generation != request.generation
            || self.selected.as_ref() != Some(&request.key)
        {
            return false;
        }
        if self.diff_in_flight.as_ref() == Some(&request.key) {
            self.diff_in_flight = None;
        }
        let next = match result {
            Ok(file_diff) => DiffState::Ready(request.key, file_diff),
            Err(error) => DiffState::Error(request.key, error.to_string()),
        };
        // 周期刷新会一直重读 diff：内容未变时保持原状态，避免无谓重绘。
        if next == self.diff {
            return false;
        }
        self.diff = next;
        true
    }

    pub(super) fn begin_operation(
        &mut self,
        operation: GitOperation,
        desired_selection: Option<ChangeKey>,
        clear_message: bool,
    ) -> Option<OperationRequest> {
        if matches!(self.operation, OperationState::Running) {
            return None;
        }
        self.operation_generation = self.operation_generation.wrapping_add(1);
        self.operation = OperationState::Running;
        let desired_selected_changes = self.selected_changes_after_operation(&operation);
        Some(OperationRequest {
            generation: self.operation_generation,
            backend: self.backend.clone(),
            path: self.path.clone(),
            operation,
            desired_selection,
            desired_selected_changes,
            clear_message,
        })
    }

    fn selected_changes_after_operation(&self, operation: &GitOperation) -> BTreeSet<ChangeKey> {
        self.selected_changes
            .iter()
            .filter_map(|key| {
                if !operation_affects_path(operation, &key.path) {
                    return Some(key.clone());
                }
                match operation {
                    GitOperation::Stage(_) | GitOperation::StageHunk { .. } if !key.staged => {
                        Some(ChangeKey {
                            path: key.path.clone(),
                            staged: true,
                        })
                    }
                    GitOperation::Unstage(_) | GitOperation::UnstageHunk { .. } if key.staged => {
                        Some(ChangeKey {
                            path: key.path.clone(),
                            staged: false,
                        })
                    }
                    GitOperation::Discard(_) if !key.staged => None,
                    _ => Some(key.clone()),
                }
            })
            .collect()
    }

    pub(super) fn apply_operation(
        &mut self,
        request: OperationRequest,
        result: Result<(), GitError>,
    ) -> OperationCompletion {
        if request.backend.target() != self.backend.target() || request.path != self.path {
            return OperationCompletion {
                accepted: false,
                clear_message: false,
            };
        }
        if self.operation_generation != request.generation {
            return OperationCompletion {
                accepted: false,
                clear_message: false,
            };
        }
        match result {
            Ok(()) => {
                self.operation = OperationState::Idle;
                self.selected = request.desired_selection;
                self.selected_changes = request.desired_selected_changes;
                if let Some(selected) = &self.selected {
                    self.selected_changes.insert(selected.clone());
                }
                OperationCompletion {
                    accepted: true,
                    clear_message: request.clear_message,
                }
            }
            Err(error) => {
                self.operation = OperationState::Error(error.to_string());
                OperationCompletion {
                    accepted: true,
                    clear_message: false,
                }
            }
        }
    }
}

#[cfg(test)]
mod data_tests;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crossh_core::git::{
        ChangeScan, ChangeStatus, DiffLine, DiffLineKind, FileChange, FileDiff,
    };
    use crossh_core::git_status::GitStatus;

    use super::{ChangeKey, DiffState, GitOperation, GitSession, OperationState, selected_index};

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

    #[test]
    fn overlapping_refresh_requests_are_coalesced() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        // 首刷是信任边界：首个请求必须携带仓库与代际，首刷期间标记加载中。
        assert!(session.initial_loading);
        let first = session
            .begin_refresh()
            .expect("the first refresh should start");
        assert_eq!(first.generation, 1);
        assert_eq!(first.path, "/tmp/repository");
        assert!(first.backend.is_local());
        assert!(session.refresh.in_flight());
        assert!(session.initial_loading);
        assert!(session.begin_refresh().is_none());
        assert!(session.refresh.in_flight());
    }

    #[test]
    fn unchanged_scan_still_reloads_the_selected_diff() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        // 未跟踪文件的元数据不随内容变化，扫描结果前后完全一致。
        let mut untracked = change("new.rs", false);
        untracked.status = ChangeStatus::Untracked;
        untracked.insertions = 0;
        let scan = ChangeScan {
            changes: vec![untracked],
            status: None,
        };
        let request = session.begin_refresh().unwrap();
        assert!(session.apply_scan(request, Ok(scan.clone())).reload_diff);
        let request = session.begin_diff().unwrap();
        session.apply_diff(request, Ok(Some(FileDiff::default())));

        let request = session.begin_refresh().unwrap();
        let completion = session.apply_scan(request, Ok(scan));

        assert!(completion.reload_diff);
    }

    #[test]
    fn diff_reads_are_not_queued_twice_for_the_same_entry() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        session.changes = vec![change("a.rs", false)];
        session.selected = Some(ChangeKey {
            path: "a.rs".to_string(),
            staged: false,
        });

        let request = session.begin_diff().unwrap();
        assert!(session.begin_diff().is_none());
        assert!(session.apply_diff(request, Ok(None)));
        assert!(session.begin_diff().is_some());
    }

    #[test]
    fn unchanged_diff_content_is_not_republished() {
        let key = ChangeKey {
            path: "a.rs".to_string(),
            staged: false,
        };
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        session.changes = vec![change("a.rs", false)];
        session.selected = Some(key.clone());
        let diff = FileDiff {
            lines: vec![DiffLine {
                kind: DiffLineKind::Added,
                hunk_index: None,
                old_ln: None,
                new_ln: Some(1),
                text: "line".to_string(),
            }],
            ..Default::default()
        };

        let request = session.begin_diff().unwrap();
        assert!(session.apply_diff(request, Ok(Some(diff.clone()))));
        // 首个 diff 即进入 Ready（带选中键与渲染数据），无需 UI 兜底。
        assert!(matches!(&session.diff, DiffState::Ready(ready, Some(_)) if ready == &key));
        let request = session.begin_diff().unwrap();
        assert!(!session.apply_diff(request, Ok(Some(diff))));
    }

    #[test]
    fn scan_reconciles_selection_and_requests_the_selected_diff() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        let request = session.begin_refresh().unwrap();
        let completion = session.apply_scan(
            request,
            Ok(ChangeScan {
                changes: vec![change("src/main.rs", false)],
                status: Some(GitStatus {
                    branch: "main".to_string(),
                    ..Default::default()
                }),
            }),
        );

        assert!(completion.reload_diff);
        assert!(completion.state_changed);
        assert_eq!(
            session.selected,
            Some(ChangeKey {
                path: "src/main.rs".to_string(),
                staged: false,
            })
        );
        assert_eq!(
            session.status.as_ref().map(|status| status.branch.as_str()),
            Some("main")
        );
        assert_eq!(
            session.selected_keys(),
            vec![ChangeKey {
                path: "src/main.rs".to_string(),
                staged: false,
            }]
        );
    }

    #[test]
    fn diff_result_is_ignored_after_selection_generation_changes() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        session.changes = vec![change("a.rs", false), change("b.rs", false)];
        session.selected = Some(ChangeKey {
            path: "a.rs".to_string(),
            staged: false,
        });
        let request = session.begin_diff().unwrap();
        session.selected = Some(ChangeKey {
            path: "b.rs".to_string(),
            staged: false,
        });

        assert!(!session.apply_diff(request, Ok(Some(FileDiff::default()))));
    }

    #[test]
    fn successful_operation_updates_state_and_clears_commit_message() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        let request = session
            .begin_operation(GitOperation::Commit("message".to_string()), None, true)
            .unwrap();

        assert_eq!(session.operation, OperationState::Running);
        let completion = session.apply_operation(request, Ok(()));
        assert!(completion.accepted);
        assert!(completion.clear_message);
        assert_eq!(session.operation, OperationState::Idle);
    }

    #[test]
    fn worktree_operations_are_serial_and_keep_changes_selection() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        session.changes = vec![change("a.rs", false)];
        session.select_all();
        let request = session
            .begin_operation(
                GitOperation::WorktreeAdd {
                    path: "/tmp/linked".to_string(),
                    branch: Some("feature/x".to_string()),
                },
                None,
                false,
            )
            .unwrap();
        assert!(
            session
                .begin_operation(GitOperation::WorktreePrune, None, false)
                .is_none()
        );

        let completion = session.apply_operation(request, Ok(()));
        assert!(completion.accepted);
        assert_eq!(session.operation, OperationState::Idle);
        assert_eq!(session.selected_keys().len(), 1);

        // 需二次确认的删除同样是已接受的操作：进 Error，不卡住后续操作。
        let refused = session
            .begin_operation(
                GitOperation::WorktreeRemove {
                    path: "/tmp/linked".to_string(),
                    force: false,
                },
                None,
                false,
            )
            .unwrap();
        let completion = session.apply_operation(
            refused,
            Err(crossh_core::git::GitError::CommandFailed(
                "工作树有未提交改动，需二次确认后强制删除".to_string(),
            )),
        );
        assert!(completion.accepted);
        assert!(matches!(session.operation, OperationState::Error(_)));
    }

    #[test]
    fn successful_batch_stage_moves_the_selected_keys_to_the_index() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        session.changes = vec![change("a.rs", false), change("b.rs", false)];
        session.select_all();
        let request = session
            .begin_operation(
                GitOperation::Stage(vec!["a.rs".to_string(), "b.rs".to_string()]),
                Some(ChangeKey {
                    path: "a.rs".to_string(),
                    staged: true,
                }),
                false,
            )
            .unwrap();

        let completion = session.apply_operation(request, Ok(()));
        assert!(completion.accepted);

        assert_eq!(
            session.selected_changes,
            [
                ChangeKey {
                    path: "a.rs".to_string(),
                    staged: true,
                },
                ChangeKey {
                    path: "b.rs".to_string(),
                    staged: true,
                },
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(
            session.selected,
            Some(ChangeKey {
                path: "a.rs".to_string(),
                staged: true,
            })
        );

        let refresh = session.begin_refresh().unwrap();
        session.apply_scan(
            refresh,
            Ok(ChangeScan {
                changes: vec![change("a.rs", true), change("b.rs", true)],
                status: None,
            }),
        );
        assert_eq!(
            session.selected_keys(),
            vec![
                ChangeKey {
                    path: "a.rs".to_string(),
                    staged: true,
                },
                ChangeKey {
                    path: "b.rs".to_string(),
                    staged: true,
                },
            ]
        );
    }

    #[test]
    fn successful_hunk_stage_moves_the_selected_file_to_the_index() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        let entry = change("a.rs", false);
        session.changes = vec![entry.clone()];
        session.select(
            ChangeKey {
                path: "a.rs".to_string(),
                staged: false,
            },
            false,
            false,
        );

        let request = session
            .begin_operation(
                GitOperation::StageHunk {
                    entry,
                    hunk_index: 1,
                },
                Some(ChangeKey {
                    path: "a.rs".to_string(),
                    staged: true,
                }),
                false,
            )
            .unwrap();
        let completion = session.apply_operation(request, Ok(()));

        assert!(completion.accepted);
        assert_eq!(
            session.selected,
            Some(ChangeKey {
                path: "a.rs".to_string(),
                staged: true,
            })
        );
        assert_eq!(
            session.selected_changes,
            [ChangeKey {
                path: "a.rs".to_string(),
                staged: true,
            }]
            .into_iter()
            .collect()
        );
    }

    #[test]
    fn selection_supports_replacement_toggle_and_range_selection() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        session.changes = vec![
            change("a.rs", false),
            change("b.rs", false),
            change("c.rs", false),
            change("d.rs", true),
        ];

        let a = ChangeKey {
            path: "a.rs".to_string(),
            staged: false,
        };
        let b = ChangeKey {
            path: "b.rs".to_string(),
            staged: false,
        };
        let c = ChangeKey {
            path: "c.rs".to_string(),
            staged: false,
        };
        let d = ChangeKey {
            path: "d.rs".to_string(),
            staged: true,
        };

        session.select(a.clone(), false, false);
        session.select(c.clone(), true, false);
        assert_eq!(session.selected_keys(), vec![a.clone(), c.clone()]);
        assert_eq!(session.selected.as_ref(), Some(&c));

        session.select(a.clone(), true, false);
        assert_eq!(session.selected_keys(), vec![c.clone()]);

        session.select(d.clone(), false, true);
        assert_eq!(session.selected_keys(), vec![c.clone(), d.clone()]);
        assert_eq!(session.selected.as_ref(), Some(&d));

        session.select(b, false, false);
        assert_eq!(
            session.selected_keys(),
            vec![ChangeKey {
                path: "b.rs".to_string(),
                staged: false,
            }]
        );

        // 同名暂存/未暂存靠 staged 区分：selected_index 必须落到未暂存那一行。
        session.changes = vec![change("same.rs", true), change("same.rs", false)];
        assert_eq!(
            selected_index(
                &session.changes,
                Some(&ChangeKey {
                    path: "same.rs".to_string(),
                    staged: false,
                })
            ),
            Some(1)
        );

        // 全选按 stage 分组去重计数。
        session.changes = vec![
            change("same.rs", true),
            change("same.rs", false),
            change("other.rs", false),
        ];
        session.select_all();
        assert_eq!(session.selected_paths(true), vec!["same.rs".to_string()]);
        assert_eq!(
            session.selected_paths(false),
            vec!["other.rs".to_string(), "same.rs".to_string()]
        );
        assert_eq!(session.selected_count(), 3);
    }

    #[test]
    fn failed_scan_keeps_last_successful_changes_status_and_selection() {
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        let first = session.begin_refresh().unwrap();
        let initial_change = change("a.rs", false);
        let status = GitStatus {
            branch: "main".to_string(),
            commit: "abc1234".to_string(),
            ..Default::default()
        };
        assert!(
            session
                .apply_scan(
                    first,
                    Ok(ChangeScan {
                        changes: vec![initial_change.clone()],
                        status: Some(status.clone()),
                    }),
                )
                .state_changed
        );
        session.select(ChangeKey::from(&initial_change), false, false);
        let second = session.begin_refresh().unwrap();
        let completion = session.apply_scan(
            second,
            Err(crossh_core::git::GitError::CommandFailed(
                "connection lost".to_string(),
            )),
        );
        assert!(completion.state_changed);
        assert_eq!(session.changes, vec![initial_change.clone()]);
        assert_eq!(session.status, Some(status));
        assert_eq!(
            session.selected.as_ref(),
            Some(&ChangeKey::from(&initial_change))
        );
        assert_eq!(session.load_error.as_deref(), Some("connection lost"));
        assert!(!session.initial_loading);
    }

    #[test]
    fn diff_state_accepts_typed_lines_without_ui_data() {
        let key = ChangeKey {
            path: "a.rs".to_string(),
            staged: false,
        };
        let mut session = GitSession::new(PathBuf::from("/tmp/repository"));
        session.changes = vec![change("a.rs", false)];
        session.selected = Some(key.clone());
        let request = session.begin_diff().unwrap();
        let diff = FileDiff {
            lines: vec![DiffLine {
                kind: DiffLineKind::Context,
                hunk_index: None,
                old_ln: Some(1),
                new_ln: Some(1),
                text: "line".to_string(),
            }],
            ..Default::default()
        };

        assert!(session.apply_diff(request, Ok(Some(diff))));
        assert!(matches!(session.diff, DiffState::Ready(ready, Some(_)) if ready == key));
    }
}
