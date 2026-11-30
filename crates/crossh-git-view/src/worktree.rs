//! Git Worktree 的无 UI 状态和异步请求上下文。

use std::path::PathBuf;

use crossh_core::git::GitError;
use crossh_core::git_worktree::WorktreeSummary;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum WorktreeListState {
    #[default]
    Idle,
    Loading,
    Ready,
    Error(String),
}

impl WorktreeListState {
    pub(super) fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }
}

pub(super) struct WorktreeState {
    pub(super) entries: Vec<WorktreeSummary>,
    pub(super) selected: Option<String>,
    pub(super) list_state: WorktreeListState,
    list_generation: u64,
}

pub(super) struct WorktreeListRequest {
    pub(super) generation: u64,
    pub(super) cwd: PathBuf,
}

impl Default for WorktreeState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            selected: None,
            list_state: WorktreeListState::Idle,
            list_generation: 0,
        }
    }
}

impl WorktreeState {
    pub(super) fn begin_list(&mut self, cwd: PathBuf, force: bool) -> Option<WorktreeListRequest> {
        if self.list_state.is_loading() && !force {
            return None;
        }
        self.list_generation = self.list_generation.wrapping_add(1);
        self.list_state = WorktreeListState::Loading;
        Some(WorktreeListRequest {
            generation: self.list_generation,
            cwd,
        })
    }

    pub(super) fn apply_list(
        &mut self,
        request: WorktreeListRequest,
        result: Result<Vec<WorktreeSummary>, GitError>,
    ) -> bool {
        if self.list_generation != request.generation {
            return false;
        }
        match result {
            Ok(entries) => {
                let next_selected = self
                    .selected
                    .as_ref()
                    .filter(|path| entries.iter().any(|entry| &entry.path == *path))
                    .cloned()
                    .or_else(|| {
                        entries
                            .iter()
                            .find(|entry| entry.is_main)
                            .map(|entry| entry.path.clone())
                    })
                    .or_else(|| entries.first().map(|entry| entry.path.clone()));
                self.entries = entries;
                self.selected = next_selected;
                self.list_state = WorktreeListState::Ready;
            }
            Err(error) => {
                self.list_state = WorktreeListState::Error(error.to_string());
            }
        }
        true
    }

    pub(super) fn select(&mut self, path: String) -> bool {
        if !self.entries.iter().any(|entry| entry.path == path)
            || self.selected.as_deref() == Some(path.as_str())
        {
            return false;
        }
        self.selected = Some(path);
        true
    }

    pub(super) fn selected_worktree(&self) -> Option<&WorktreeSummary> {
        self.selected
            .as_ref()
            .and_then(|path| self.entries.iter().find(|entry| &entry.path == path))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn worktree(path: &str, main: bool) -> WorktreeSummary {
        WorktreeSummary {
            path: path.to_string(),
            head: "abc123".to_string(),
            branch: Some("main".to_string()),
            detached: false,
            bare: false,
            locked: false,
            lock_reason: None,
            prunable: false,
            prunable_reason: None,
            is_main: main,
        }
    }

    #[test]
    fn list_defaults_to_main_and_preserves_existing_selection() {
        let mut state = WorktreeState::default();
        let request = state.begin_list(PathBuf::from("/repo"), false).unwrap();
        state.apply_list(
            request,
            Ok(vec![
                worktree("/repo", true),
                worktree("/repo/linked", false),
            ]),
        );

        assert_eq!(state.selected.as_deref(), Some("/repo"));
        assert!(state.select("/repo/linked".to_string()));

        let request = state.begin_list(PathBuf::from("/repo"), true).unwrap();
        state.apply_list(
            request,
            Ok(vec![
                worktree("/repo", true),
                worktree("/repo/linked", false),
            ]),
        );

        assert_eq!(state.selected.as_deref(), Some("/repo/linked"));
    }

    #[test]
    fn stale_list_result_cannot_replace_newer_generation() {
        let mut state = WorktreeState::default();
        let first = state.begin_list(PathBuf::from("/repo"), false).unwrap();
        let second = state.begin_list(PathBuf::from("/repo"), true).unwrap();

        assert!(!state.apply_list(first, Ok(vec![worktree("/old", true)])));
        assert!(state.apply_list(second, Ok(vec![worktree("/new", true)])));
        assert_eq!(state.entries[0].path, "/new");
    }
}
