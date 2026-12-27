//! Git 窗口状态、后台任务与窗口生命周期。

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, Pixels, Point, ScrollHandle, Size, Task,
    TitlebarOptions, UniformListScrollHandle, Window, WindowBounds, WindowOptions, px,
};

#[cfg(feature = "visual-tests")]
use super::history::{HistoryDetailState, HistoryFileDiffState, HistoryListState};
use super::session::{ChangeKey, GitOperation, GitSession, OperationState, selected_index};
#[cfg(feature = "visual-tests")]
use crossh_core::git::{DiffLine, DiffLineKind, FileDiff};
use crossh_core::git_conflict::ConflictResolution;
#[cfg(feature = "visual-tests")]
use crossh_core::git_history::{CommitDetail, CommitFileChange, CommitSummary};
use crossh_core::i18n;
use crossh_core::terminal::path_display_name;
use crossh_core::text_editing::TextEditingState;
use crossh_session::data::{DataTarget, GitBackend};
use crossh_ui_component::context_menu::{ContextMenuState, MenuEntry, MenuItem};

pub(super) const GIT_COMPACT_WIDTH: f32 = 840.;
pub(super) const CHANGES_PANE_DEFAULT_WIDTH: f32 = 300.;
pub(super) const CHANGES_PANE_MIN_WIDTH: f32 = 220.;
pub(super) const CHANGES_PANE_MAX_WIDTH: f32 = 420.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CompactPage {
    #[default]
    Changes,
    Diff,
    History,
    HistoryDetail,
    Branches,
    Stashes,
    Remotes,
    Worktrees,
}

pub(super) fn uses_compact_git_layout(width: f32) -> bool {
    width < GIT_COMPACT_WIDTH
}

/// `run_operation` 的事后刷新开关：按操作类型决定刷哪些列表，抽出以保持本体不超 100 行。
struct OperationRefresh {
    branches: bool,
    remotes: bool,
    stashes: bool,
    worktrees: bool,
}

fn operation_refresh(operation: &GitOperation) -> OperationRefresh {
    OperationRefresh {
        branches: matches!(
            &operation,
            GitOperation::SwitchBranch(_)
                | GitOperation::FetchRemote(_)
                | GitOperation::FetchAllRemotes
                | GitOperation::RemoveRemote(_)
                | GitOperation::WorktreeAdd { .. }
                | GitOperation::WorktreeRemove { .. }
        ),
        remotes: matches!(
            &operation,
            GitOperation::AddRemote { .. } | GitOperation::RemoveRemote(_)
        ),
        stashes: matches!(
            &operation,
            GitOperation::StashPush
                | GitOperation::StashApply(_)
                | GitOperation::StashPop(_)
                | GitOperation::StashDrop(_)
        ),
        worktrees: matches!(
            &operation,
            GitOperation::WorktreeAdd { .. }
                | GitOperation::WorktreeRemove { .. }
                | GitOperation::WorktreeLock(_)
                | GitOperation::WorktreeUnlock(_)
                | GitOperation::WorktreePrune
        ),
    }
}

pub(super) struct CommitEditor {
    pub(super) state: TextEditingState,
    pub(super) focus: FocusHandle,
    pub(super) scroll: ScrollHandle,
}

impl CommitEditor {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            state: TextEditingState::new(String::new()),
            focus,
            scroll: ScrollHandle::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitMenuAction {
    StageSelected,
    UnstageSelected,
    DiscardSelected,
    SelectAll,
    ClearSelection,
}

pub(crate) fn menu_entries(
    selected_count: usize,
    stage_count: usize,
    unstage_count: usize,
    can_discard: bool,
) -> Vec<MenuEntry<GitMenuAction>> {
    vec![
        MenuEntry::SectionHeader(i18n::text("git.selection")),
        MenuEntry::Item(MenuItem {
            id: "git-stage-selected".into(),
            label: rust_i18n::t!("git.stage_selected", count = stage_count).to_string(),
            shortcut_hint: None,
            disabled: stage_count == 0,
            danger: false,
            action: GitMenuAction::StageSelected,
        }),
        MenuEntry::Item(MenuItem {
            id: "git-unstage-selected".into(),
            label: rust_i18n::t!("git.unstage_selected", count = unstage_count).to_string(),
            shortcut_hint: None,
            disabled: unstage_count == 0,
            danger: false,
            action: GitMenuAction::UnstageSelected,
        }),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem {
            id: "git-select-all".into(),
            label: i18n::text("git.select_all"),
            shortcut_hint: Some(crossh_shortcuts::git::SELECT_ALL.label().into()),
            disabled: false,
            danger: false,
            action: GitMenuAction::SelectAll,
        }),
        MenuEntry::Item(MenuItem {
            id: "git-clear-selection".into(),
            label: i18n::text("git.clear_selection"),
            shortcut_hint: None,
            disabled: selected_count == 0,
            danger: false,
            action: GitMenuAction::ClearSelection,
        }),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem {
            id: "git-discard-selected".into(),
            label: i18n::text("git.discard_selected"),
            shortcut_hint: None,
            disabled: !can_discard,
            danger: true,
            action: GitMenuAction::DiscardSelected,
        }),
    ]
}

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingWorktreeRemove {
    pub(super) path: String,
    pub(super) dirty: bool,
}

pub struct GitWindow {
    pub(super) session: GitSession,
    pub(super) compact_layout: bool,
    pub(super) compact_page: CompactPage,
    pub(super) staged_collapsed: bool,
    pub(super) working_collapsed: bool,
    pub(super) commit_editor: CommitEditor,
    pub(super) changes_focus: FocusHandle,
    pub(super) changes_filter_focus: FocusHandle,
    pub(super) changes_filter: TextEditingState,
    pub(super) changes_range_anchor: Option<ChangeKey>,
    pub(super) diff_focus: FocusHandle,
    pub(super) history_focus: FocusHandle,
    pub(super) history_file_focus: FocusHandle,
    pub(super) history_search_focus: FocusHandle,
    pub(super) branch_focus: FocusHandle,
    pub(super) stash_focus: FocusHandle,
    pub(super) remote_focus: FocusHandle,
    pub(super) worktree_focus: FocusHandle,
    pub(super) remote_add_name_focus: FocusHandle,
    pub(super) remote_add_url_focus: FocusHandle,
    pub(super) worktree_add_path_focus: FocusHandle,
    pub(super) worktree_add_branch_focus: FocusHandle,
    /// 刷新循环已启动标记。仅用于防重入（is_some 检查），从不置回 None：
    /// 持有 Task 句柄使循环随实体 drop 自动取消。
    pub(super) refresh_task: Option<Task<()>>,
    pub(super) changes_scroll: UniformListScrollHandle,
    pub(super) diff_scroll: UniformListScrollHandle,
    pub(super) diff_wrap: bool,
    pub(super) diff_wrap_scroll: ScrollHandle,
    pub(super) history_scroll: UniformListScrollHandle,
    pub(super) history_detail_scroll: UniformListScrollHandle,
    pub(super) history_file_diff_scroll: UniformListScrollHandle,
    pub(super) history_file_wrap_scroll: ScrollHandle,
    pub(super) history_message_scroll: ScrollHandle,
    pub(super) branch_scroll: UniformListScrollHandle,
    pub(super) stash_scroll: UniformListScrollHandle,
    pub(super) remote_scroll: UniformListScrollHandle,
    pub(super) worktree_scroll: UniformListScrollHandle,
    pub(super) changes_pane_width: Rc<Cell<f32>>,
    pub(super) changes_pane_dragging: Rc<Cell<bool>>,
    pub(super) context_menu: Option<ContextMenuState<GitMenuAction>>,
    pub(super) pending_discard: Option<Vec<String>>,
    pub(super) pending_stash_drop: Option<String>,
    pub(super) pending_remote_remove: Option<String>,
    pub(super) pending_worktree_remove: Option<PendingWorktreeRemove>,
    pub(super) pending_worktree_select: Option<String>,
    pub(super) remote_add_open: bool,
    pub(super) worktree_add_open: bool,
    pub(super) worktree_add_path: TextEditingState,
    pub(super) worktree_add_branch: TextEditingState,
    pub(super) remote_add_name: TextEditingState,
    pub(super) remote_add_url: TextEditingState,
    pub(super) history_query: TextEditingState,
    /// 刚复制过分支名的分支；仅用于复制按钮的短暂反馈。
    pub(super) copied_branch: Option<String>,
    /// 刚复制过地址的远端（`名称/fetch` 或 `名称/push`）；仅用于复制按钮的短暂反馈。
    pub(super) copied_remote_url: Option<String>,
}

impl GitWindow {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn new(cwd: PathBuf, cx: &mut Context<Self>) -> Self {
        let path = cwd.to_string_lossy().into_owned();
        Self::new_with_backend(cwd, path, GitBackend::local(), cx)
    }

    fn new_with_backend(
        cwd: PathBuf,
        path: String,
        backend: GitBackend,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut git_window = Self {
            session: GitSession::new_with_backend(cwd, path, backend),
            compact_layout: false,
            compact_page: CompactPage::Changes,
            staged_collapsed: false,
            working_collapsed: false,
            commit_editor: CommitEditor::new(cx.focus_handle()),
            changes_focus: cx.focus_handle(),
            changes_filter_focus: cx.focus_handle(),
            changes_filter: TextEditingState::new(String::new()),
            changes_range_anchor: None,
            diff_focus: cx.focus_handle(),
            history_focus: cx.focus_handle(),
            history_file_focus: cx.focus_handle(),
            history_search_focus: cx.focus_handle(),
            branch_focus: cx.focus_handle(),
            stash_focus: cx.focus_handle(),
            remote_focus: cx.focus_handle(),
            worktree_focus: cx.focus_handle(),
            remote_add_name_focus: cx.focus_handle(),
            remote_add_url_focus: cx.focus_handle(),
            worktree_add_path_focus: cx.focus_handle(),
            worktree_add_branch_focus: cx.focus_handle(),
            refresh_task: None,
            changes_scroll: UniformListScrollHandle::new(),
            diff_scroll: UniformListScrollHandle::new(),
            diff_wrap: false,
            diff_wrap_scroll: ScrollHandle::new(),
            history_scroll: UniformListScrollHandle::new(),
            history_detail_scroll: UniformListScrollHandle::new(),
            history_file_diff_scroll: UniformListScrollHandle::new(),
            history_file_wrap_scroll: ScrollHandle::new(),
            history_message_scroll: ScrollHandle::new(),
            branch_scroll: UniformListScrollHandle::new(),
            stash_scroll: UniformListScrollHandle::new(),
            remote_scroll: UniformListScrollHandle::new(),
            worktree_scroll: UniformListScrollHandle::new(),
            changes_pane_width: Rc::new(Cell::new(CHANGES_PANE_DEFAULT_WIDTH)),
            changes_pane_dragging: Rc::new(Cell::new(false)),
            context_menu: None,
            pending_discard: None,
            pending_stash_drop: None,
            pending_remote_remove: None,
            pending_worktree_remove: None,
            pending_worktree_select: None,
            remote_add_open: false,
            worktree_add_open: false,
            worktree_add_path: TextEditingState::new(String::new()),
            worktree_add_branch: TextEditingState::new(String::new()),
            remote_add_name: TextEditingState::new(String::new()),
            remote_add_url: TextEditingState::new(String::new()),
            history_query: TextEditingState::new(String::new()),
            copied_branch: None,
            copied_remote_url: None,
        };
        git_window.refresh_list(cx);
        git_window.ensure_refresh_loop(cx);
        git_window
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn visual_fixture(
        cwd: PathBuf,
        show_compact_diff: bool,
        show_error: bool,
        cx: &mut App,
    ) -> gpui::Entity<Self> {
        cx.new(|cx| {
            let mut git_window = Self::new(cwd, cx);
            git_window.commit_editor.state.value = "完善 Git 窗口\n保持紧凑布局可用".to_string();
            git_window.commit_editor.state.cursor = git_window.commit_editor.state.value.len();
            if show_compact_diff {
                git_window.compact_page = CompactPage::Diff;
            }
            if show_error {
                git_window.session.operation = OperationState::Error(
                    "提交失败：请先配置 Git 用户名和邮箱，然后重试。".to_string(),
                );
            }
            git_window
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn visual_history_fixture(
        cwd: PathBuf,
        show_detail: bool,
        cx: &mut App,
    ) -> gpui::Entity<Self> {
        cx.new(|cx| {
            let mut git_window = Self::new(cwd, cx);
            if show_detail {
                let id = "1111111111111111111111111111111111111111".to_string();
                let summary = CommitSummary {
                    id: id.clone(),
                    short_id: id[..7].to_string(),
                    author: "Crossh Visual".to_string(),
                    date: "2026-08-16T12:00:00+08:00".to_string(),
                    subject: "Refine Git workbench history".to_string(),
                    parents: Vec::new(),
                };
                git_window.session.history.entries = vec![summary.clone()];
                git_window.session.history.selected = Some(id);
                git_window.session.history.selected_file =
                    Some("src/features/git/history.rs".to_string());
                git_window.session.history.list_state = HistoryListState::Ready;
                git_window.session.history.detail = HistoryDetailState::Ready(CommitDetail {
                    summary,
                    body: "Separate Git history from the workspace and keep commit detail easy to scan.".to_string(),
                    files: vec![
                        CommitFileChange {
                            path: "src/features/git/history.rs".to_string(),
                            old_path: None,
                            insertions: 86,
                            deletions: 12,
                            binary: false,
                        },
                        CommitFileChange {
                            path: "docs/architecture.md".to_string(),
                            old_path: Some("docs/git.md".to_string()),
                            insertions: 4,
                            deletions: 2,
                            binary: false,
                        },
                    ],
                });
                git_window.session.history.file_diffs.insert(
                    "src/features/git/history.rs".to_string(),
                    HistoryFileDiffState::Ready(Some(FileDiff {
                        old_path: Some("src/features/git/history.rs".to_string()),
                        new_path: Some("src/features/git/history.rs".to_string()),
                        binary: false,
                        lines: vec![
                            DiffLine {
                                kind: DiffLineKind::Hunk,
                                hunk_index: Some(0),
                                old_ln: None,
                                new_ln: None,
                                text: "@@ -1,3 +1,3 @@".to_string(),
                            },
                            DiffLine {
                                kind: DiffLineKind::Context,
                                hunk_index: Some(0),
                                old_ln: Some(1),
                                new_ln: Some(1),
                                text: "use std::path::PathBuf;".to_string(),
                            },
                            DiffLine {
                                kind: DiffLineKind::Removed,
                                hunk_index: Some(0),
                                old_ln: Some(2),
                                new_ln: None,
                                text: "use crossh_core::git::GitError;".to_string(),
                            },
                            DiffLine {
                                kind: DiffLineKind::Added,
                                hunk_index: Some(0),
                                old_ln: None,
                                new_ln: Some(2),
                                text: "use crossh_core::git::{FileDiff, GitError};".to_string(),
                            },
                        ],
                    })),
                );
                git_window.compact_page = CompactPage::HistoryDetail;
            } else {
                git_window.show_history(cx);
            }
            git_window
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn visual_branch_fixture(cwd: PathBuf, cx: &mut App) -> gpui::Entity<Self> {
        cx.new(|cx| {
            let mut git_window = Self::new(cwd, cx);
            git_window.show_branches(cx);
            git_window
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn visual_stash_fixture(cwd: PathBuf, cx: &mut App) -> gpui::Entity<Self> {
        cx.new(|cx| {
            let mut git_window = Self::new(cwd, cx);
            git_window.show_stashes(cx);
            git_window
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn visual_remote_fixture(cwd: PathBuf, cx: &mut App) -> gpui::Entity<Self> {
        cx.new(|cx| {
            let mut git_window = Self::new(cwd, cx);
            git_window.show_remotes(cx);
            git_window
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn visual_worktree_fixture(cwd: PathBuf, cx: &mut App) -> gpui::Entity<Self> {
        cx.new(|cx| {
            let mut git_window = Self::new(cwd, cx);
            git_window.show_worktrees(cx);
            git_window
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn visual_conflict_fixture(cwd: PathBuf, cx: &mut App) -> gpui::Entity<Self> {
        cx.new(|cx| {
            let mut git_window = Self::new(cwd, cx);
            git_window.compact_page = CompactPage::Diff;
            git_window
        })
    }

    pub(super) fn refresh_list(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.session.begin_refresh() else {
            return;
        };
        let backend = request.backend.clone();
        let path = request.path.clone();

        cx.spawn(async move |weak, cx| {
            let scan = cx
                .background_executor()
                .spawn(async move { backend.scan_changes(&path) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let completion = this.session.apply_scan(request, scan);
                if completion.reload_diff {
                    this.refresh_diff(cx);
                }
                if completion.refresh_again {
                    this.refresh_list(cx);
                }
                if completion.state_changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_current_page(&mut self, cx: &mut Context<Self>) {
        if self.is_history_page() {
            self.refresh_history(true, cx);
        } else if self.is_branch_page() {
            self.refresh_branches(true, cx);
        } else if self.is_stash_page() {
            self.refresh_stashes(true, cx);
        } else if self.is_remote_page() {
            self.refresh_remotes(true, cx);
        } else if self.is_worktree_page() {
            self.refresh_worktrees(true, cx);
        } else {
            self.refresh_list(cx);
        }
    }

    pub(super) fn show_history(&mut self, cx: &mut Context<Self>) {
        self.compact_page = CompactPage::History;
        if self.session.history.entries.is_empty() && !self.session.history.list_state.is_loading()
        {
            self.refresh_history(false, cx);
        }
        cx.notify();
    }

    pub(super) fn show_branches(&mut self, cx: &mut Context<Self>) {
        self.compact_page = CompactPage::Branches;
        if self.session.branch.entries.is_empty() && !self.session.branch.list_state.is_loading() {
            self.refresh_branches(false, cx);
        }
        cx.notify();
    }

    pub(super) fn show_stashes(&mut self, cx: &mut Context<Self>) {
        self.compact_page = CompactPage::Stashes;
        if self.session.stash.entries.is_empty() && !self.session.stash.list_state.is_loading() {
            self.refresh_stashes(false, cx);
        }
        cx.notify();
    }

    pub(super) fn show_remotes(&mut self, cx: &mut Context<Self>) {
        self.compact_page = CompactPage::Remotes;
        if self.session.remote.entries.is_empty() && !self.session.remote.list_state.is_loading() {
            self.refresh_remotes(false, cx);
        }
        cx.notify();
    }

    pub(super) fn show_worktrees(&mut self, cx: &mut Context<Self>) {
        self.compact_page = CompactPage::Worktrees;
        if self.session.worktree.entries.is_empty()
            && !self.session.worktree.list_state.is_loading()
        {
            self.refresh_worktrees(false, cx);
        }
        cx.notify();
    }

    pub(super) fn show_changes(&mut self, cx: &mut Context<Self>) {
        self.compact_page = CompactPage::Changes;
        cx.notify();
    }

    pub(super) fn toggle_diff_wrap(&mut self, cx: &mut Context<Self>) {
        self.diff_wrap = !self.diff_wrap;
        cx.notify();
    }

    pub(super) fn is_history_page(&self) -> bool {
        matches!(
            self.compact_page,
            CompactPage::History | CompactPage::HistoryDetail
        )
    }

    pub(super) fn is_branch_page(&self) -> bool {
        matches!(self.compact_page, CompactPage::Branches)
    }

    pub(super) fn is_stash_page(&self) -> bool {
        matches!(self.compact_page, CompactPage::Stashes)
    }

    pub(super) fn is_remote_page(&self) -> bool {
        matches!(self.compact_page, CompactPage::Remotes)
    }

    pub(super) fn is_worktree_page(&self) -> bool {
        matches!(self.compact_page, CompactPage::Worktrees)
    }

    pub(super) fn refresh_history(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(request) = self.session.history.begin_list(force) else {
            return;
        };
        let backend = self.session.backend.clone();
        let path = self.session.path.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        let limit = request.limit;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.list_history(&path, limit) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                if !this.session.history.apply_list(request, result) {
                    return;
                }
                if this.session.history.list_state.is_ready()
                    && this.session.history.selected.is_some()
                    && this.session.history.detail.selected_id()
                        != this.session.history.selected.as_deref()
                {
                    this.refresh_history_detail(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_history_detail(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.session.history.begin_detail() else {
            return;
        };
        let backend = self.session.backend.clone();
        let path = self.session.path.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        let id = request.id.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.show_commit(&path, &id) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                if this.session.history.apply_detail(request, result) {
                    this.refresh_history_file_diff(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_branches(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(request) = self.session.branch.begin_list(force) else {
            return;
        };
        let backend = self.session.backend.clone();
        let path = self.session.path.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.list_branches(&path) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                if this.session.branch.apply_list(request, result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_stashes(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(request) = self.session.stash.begin_list(force) else {
            return;
        };
        let backend = self.session.backend.clone();
        let path = self.session.path.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.list_stashes(&path) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                if this.session.stash.apply_list(request, result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_remotes(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(request) = self.session.remote.begin_list(force) else {
            return;
        };
        let backend = self.session.backend.clone();
        let path = self.session.path.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.list_remotes(&path) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                if this.session.remote.apply_list(request, result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_worktrees(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(request) = self.session.worktree.begin_list(force) else {
            return;
        };
        let backend = self.session.backend.clone();
        let path = self.session.path.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.list_worktrees(&path) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                if this.session.worktree.apply_list(request, result) {
                    if let Some(path) = this.pending_worktree_select.take()
                        && this
                            .session
                            .worktree
                            .entries
                            .iter()
                            .any(|entry| entry.path == path)
                    {
                        this.session.worktree.selected = Some(path);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn select_remote(&mut self, name: String, cx: &mut Context<Self>) {
        if self.session.remote.select(name) {
            cx.notify();
        }
    }

    pub(super) fn move_remote_selection(&mut self, direction: i8, cx: &mut Context<Self>) {
        self.move_remote_selection_by(super::nav::NavMove::from_direction(direction), cx);
    }

    pub(super) fn fetch_remote(&mut self, name: String, cx: &mut Context<Self>) {
        if self
            .session
            .remote
            .entries
            .iter()
            .all(|entry| entry.name != name)
            || matches!(self.session.operation, OperationState::Running)
        {
            return;
        }
        self.session.remote.select(name.clone());
        self.run_operation(
            GitOperation::FetchRemote(name),
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn fetch_all_remotes(&mut self, cx: &mut Context<Self>) {
        if self.session.remote.entries.is_empty()
            || matches!(self.session.operation, OperationState::Running)
        {
            return;
        }
        self.run_operation(
            GitOperation::FetchAllRemotes,
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn fetch_selected_remote(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self
            .session
            .remote
            .selected_remote()
            .map(|remote| remote.name.clone())
        else {
            return;
        };
        self.fetch_remote(name, cx);
    }

    pub(super) fn select_worktree(&mut self, path: String, cx: &mut Context<Self>) {
        if self.session.worktree.select(path) {
            cx.notify();
        }
    }

    pub(super) fn move_worktree_selection(&mut self, direction: i8, cx: &mut Context<Self>) {
        self.move_worktree_selection_by(super::nav::NavMove::from_direction(direction), cx);
    }

    pub(super) fn open_worktree(&mut self, path: String, cx: &mut Context<Self>) {
        let backend = self.session.backend.clone();
        let open_backend = backend.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        let exists_path = path.clone();
        cx.spawn(async move |weak, cx| {
            let exists = cx
                .background_executor()
                .spawn(async move { backend.worktree_exists(&exists_path) })
                .await;
            let should_open = weak
                .update(cx, |this, cx| {
                    if !this.session.matches_target(&target, &session_path) {
                        return false;
                    }
                    match exists {
                        Ok(true) => true,
                        Ok(false) => {
                            this.session.operation = OperationState::Error(
                                crossh_core::i18n::text("git.worktrees_missing"),
                            );
                            this.refresh_worktrees(true, cx);
                            cx.notify();
                            false
                        }
                        Err(error) => {
                            this.session.operation = OperationState::Error(
                                rust_i18n::t!("git.worktrees_check_failed", error = error)
                                    .to_string(),
                            );
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if should_open {
                // 开窗/切换路径会扫描并更新 GitWindow 实体；必须在当前 update 租借结束后
                // 再进行，否则 GPUI 重入读取实体 panic。
                cx.update(|cx| {
                    open_git_window_with_backend(
                        std::path::PathBuf::from(&path),
                        path.clone(),
                        open_backend,
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(super) fn open_selected_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self
            .session
            .worktree
            .selected_worktree()
            .map(|entry| entry.path.clone())
        else {
            return;
        };
        self.open_worktree(path, cx);
    }

    pub(super) fn open_worktree_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        self.worktree_add_open = true;
        self.worktree_add_path = TextEditingState::new(String::new());
        self.worktree_add_branch = TextEditingState::new(String::new());
        window.focus(&self.worktree_add_path_focus, cx);
        cx.notify();
    }

    pub(super) fn close_worktree_add(&mut self, cx: &mut Context<Self>) {
        if self.worktree_add_open {
            self.worktree_add_open = false;
            cx.notify();
        }
    }

    pub(super) fn can_submit_worktree_add(&self) -> bool {
        !self.worktree_add_path.value.trim().is_empty()
            && !matches!(self.session.operation, OperationState::Running)
    }

    pub(super) fn submit_worktree_add(&mut self, cx: &mut Context<Self>) {
        if !self.can_submit_worktree_add() {
            return;
        }
        let path = self.worktree_add_path.value.trim().to_string();
        let branch_raw = self.worktree_add_branch.value.trim().to_string();
        let branch = if branch_raw.is_empty() {
            None
        } else {
            Some(branch_raw)
        };
        // 复用远端弹窗模式：提交后由刷新收敛，成功关闭弹窗。
        self.pending_worktree_select = Some(path.clone());
        self.run_worktree_operation(GitOperation::WorktreeAdd { path, branch }, cx);
    }

    pub(super) fn is_main_worktree(&self, path: &str) -> bool {
        self.session
            .worktree
            .entries
            .first()
            .is_some_and(|entry| entry.path == path)
    }

    pub(super) fn request_remove_worktree(&mut self, path: String, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        if self.is_main_worktree(&path) {
            return;
        }
        if !self
            .session
            .worktree
            .entries
            .iter()
            .any(|entry| entry.path == path)
        {
            return;
        }
        let dirty_path = path.clone();
        let backend = self.session.backend.clone();
        let target = self.session.target().clone();
        let session_path = self.session.path.clone();
        cx.spawn(async move |weak, cx| {
            let dirty = cx
                .background_executor()
                .spawn(async move { backend.is_worktree_dirty(&dirty_path).unwrap_or(true) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                this.pending_worktree_remove = Some(PendingWorktreeRemove { path, dirty });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_remove_worktree(&mut self, cx: &mut Context<Self>) {
        if self.pending_worktree_remove.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn confirm_remove_worktree(&mut self, force: bool, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        let Some(pending) = self.pending_worktree_remove.take() else {
            return;
        };
        if pending.dirty && !force {
            self.pending_worktree_remove = Some(pending);
            return;
        }
        self.run_worktree_operation(
            GitOperation::WorktreeRemove {
                path: pending.path,
                force: pending.dirty,
            },
            cx,
        );
    }

    pub(super) fn lock_worktree(&mut self, path: String, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        if self.is_main_worktree(&path) {
            return;
        }
        self.run_worktree_operation(GitOperation::WorktreeLock(path), cx);
    }

    pub(super) fn unlock_worktree(&mut self, path: String, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        self.run_worktree_operation(GitOperation::WorktreeUnlock(path), cx);
    }

    pub(super) fn prune_worktrees(&mut self, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        self.run_worktree_operation(GitOperation::WorktreePrune, cx);
    }

    pub(super) fn open_remote_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remote_add_open = true;
        self.remote_add_name = TextEditingState::new(String::new());
        self.remote_add_url = TextEditingState::new(String::new());
        window.focus(&self.remote_add_name_focus, cx);
        cx.notify();
    }

    pub(super) fn close_remote_add(&mut self, cx: &mut Context<Self>) {
        if self.remote_add_open {
            self.remote_add_open = false;
            cx.notify();
        }
    }

    pub(super) fn can_submit_remote_add(&self) -> bool {
        !self.remote_add_name.value.trim().is_empty()
            && !self.remote_add_url.value.trim().is_empty()
            && !matches!(self.session.operation, OperationState::Running)
    }

    pub(super) fn submit_remote_add(&mut self, cx: &mut Context<Self>) {
        if !self.can_submit_remote_add() {
            return;
        }
        let name = self.remote_add_name.value.trim().to_string();
        let url = self.remote_add_url.value.trim().to_string();
        self.run_operation(
            GitOperation::AddRemote { name, url },
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn request_remove_remote(&mut self, name: String, cx: &mut Context<Self>) {
        if self
            .session
            .remote
            .entries
            .iter()
            .any(|entry| entry.name == name)
            && !matches!(self.session.operation, OperationState::Running)
        {
            self.pending_remote_remove = Some(name);
            cx.notify();
        }
    }

    pub(super) fn cancel_remove_remote(&mut self, cx: &mut Context<Self>) {
        if self.pending_remote_remove.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn confirm_remove_remote(&mut self, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        let Some(name) = self.pending_remote_remove.take() else {
            return;
        };
        self.run_operation(
            GitOperation::RemoveRemote(name),
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn select_history_commit(&mut self, id: String, cx: &mut Context<Self>) {
        let changed = self.session.history.select(id.clone());
        if !changed {
            if self.compact_layout && self.session.history.selected.as_deref() == Some(id.as_str())
            {
                self.compact_page = CompactPage::HistoryDetail;
                cx.notify();
            }
            return;
        }
        if self.compact_layout {
            self.compact_page = CompactPage::HistoryDetail;
            self.history_detail_scroll
                .scroll_to_item_strict(0, gpui::ScrollStrategy::Top);
        }
        self.refresh_history_detail(cx);
        cx.notify();
    }

    pub(super) fn move_history_selection(&mut self, direction: i8, cx: &mut Context<Self>) {
        self.move_history_selection_by(super::nav::NavMove::from_direction(direction), cx);
    }

    pub(super) fn select_history_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.session.history.select_file(path);
        self.history_file_diff_scroll
            .scroll_to_item_strict(0, gpui::ScrollStrategy::Top);
        self.refresh_history_file_diff(cx);
        cx.notify();
    }

    fn refresh_history_file_diff(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.session.history.begin_file_diff() else {
            return;
        };
        let backend = self.session.backend.clone();
        let repo_path = self.session.path.clone();
        let session_path = self.session.path.clone();
        let target = self.session.target().clone();
        let commit_id = request.commit_id.clone();
        let path = request.path.clone();
        let old_path = request.old_path.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    backend.show_commit_file(&repo_path, &commit_id, &path, old_path.as_deref())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if !this.session.matches_target(&target, &session_path) {
                    return;
                }
                if this.session.history.apply_file_diff(&request, result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn set_history_query(&mut self, query: String, cx: &mut Context<Self>) {
        if !self.session.history.set_query(query) {
            return;
        }
        if self.session.history.selected.is_some()
            && self.session.history.detail.selected_id() != self.session.history.selected.as_deref()
        {
            self.refresh_history_detail(cx);
        }
        cx.notify();
    }

    pub(super) fn select_branch(&mut self, name: String, cx: &mut Context<Self>) {
        if self.session.branch.select(name) {
            cx.notify();
        }
    }

    pub(super) fn move_branch_selection(&mut self, direction: i8, cx: &mut Context<Self>) {
        self.move_branch_selection_by(super::nav::NavMove::from_direction(direction), cx);
    }

    pub(super) fn switch_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(branch) = self
            .session
            .branch
            .entries
            .iter()
            .find(|entry| entry.name == name)
        else {
            return;
        };
        if branch.current || matches!(self.session.operation, OperationState::Running) {
            return;
        }
        self.session.branch.select(name.clone());
        self.run_operation(
            GitOperation::SwitchBranch(name),
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn switch_selected_branch(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self
            .session
            .branch
            .selected_branch()
            .map(|branch| branch.name.clone())
        else {
            return;
        };
        self.switch_branch(name, cx);
    }

    pub(super) fn select_stash(&mut self, selector: String, cx: &mut Context<Self>) {
        if self.session.stash.select(selector) {
            cx.notify();
        }
    }

    pub(super) fn move_stash_selection(&mut self, direction: i8, cx: &mut Context<Self>) {
        self.move_stash_selection_by(super::nav::NavMove::from_direction(direction), cx);
    }

    pub(super) fn stash_changes(&mut self, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        self.run_operation(GitOperation::StashPush, None, false, cx);
    }

    pub(super) fn apply_selected_stash(&mut self, cx: &mut Context<Self>) {
        let Some(selector) = self.session.stash.selected.clone() else {
            return;
        };
        self.apply_stash(selector, cx);
    }

    pub(super) fn apply_stash(&mut self, selector: String, cx: &mut Context<Self>) {
        if self
            .session
            .stash
            .entries
            .iter()
            .all(|entry| entry.selector != selector)
            || matches!(self.session.operation, OperationState::Running)
        {
            return;
        }
        self.run_operation(
            GitOperation::StashApply(selector),
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn pop_stash(&mut self, selector: String, cx: &mut Context<Self>) {
        if self
            .session
            .stash
            .entries
            .iter()
            .all(|entry| entry.selector != selector)
            || matches!(self.session.operation, OperationState::Running)
        {
            return;
        }
        self.run_operation(
            GitOperation::StashPop(selector),
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn request_drop_stash(&mut self, selector: String, cx: &mut Context<Self>) {
        if self
            .session
            .stash
            .entries
            .iter()
            .any(|entry| entry.selector == selector)
            && !matches!(self.session.operation, OperationState::Running)
        {
            self.pending_stash_drop = Some(selector);
            cx.notify();
        }
    }

    pub(super) fn cancel_drop_stash(&mut self, cx: &mut Context<Self>) {
        if self.pending_stash_drop.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn confirm_drop_stash(&mut self, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        let Some(selector) = self.pending_stash_drop.take() else {
            return;
        };
        self.run_operation(
            GitOperation::StashDrop(selector),
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.session.begin_diff() else {
            return;
        };
        let backend = request.backend.clone();
        let path = request.path.clone();
        let entry = request.entry.clone();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.diff(&path, &entry, entry.staged) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.session.apply_diff(request, result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn ensure_refresh_loop(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            return;
        }
        self.refresh_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;
                if weak.update(cx, |this, cx| this.refresh_list(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn select(
        &mut self,
        key: ChangeKey,
        additive: bool,
        range: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = self.session.selected.as_ref() != Some(&key);
        if !range {
            self.changes_range_anchor = None;
        }
        self.session.select(key, additive, range);
        if self.compact_layout {
            self.compact_page = if self.session.selected.is_some() {
                CompactPage::Diff
            } else {
                CompactPage::Changes
            };
        }
        if changed || self.session.selected.is_none() {
            self.diff_scroll
                .scroll_to_item_strict(0, gpui::ScrollStrategy::Top);
            self.refresh_diff(cx);
        }
        cx.notify();
    }

    pub(super) fn move_selection(&mut self, direction: i8, cx: &mut Context<Self>) {
        self.move_changes_selection_by(super::nav::NavMove::from_direction(direction), false, cx);
    }

    pub(super) fn toggle_selected_stage(&mut self, cx: &mut Context<Self>) {
        let working_paths = self.session.selected_paths(false);
        if !working_paths.is_empty() {
            self.stage_paths(working_paths, cx);
        } else {
            let staged_paths = self.session.selected_paths(true);
            self.unstage_paths(staged_paths, cx);
        }
    }

    pub(super) fn stage_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        self.run_paths_operation(false, paths, cx);
    }

    pub(super) fn unstage_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        self.run_paths_operation(true, paths, cx);
    }

    pub(super) fn stage_selected(&mut self, cx: &mut Context<Self>) {
        self.stage_paths(self.session.selected_paths(false), cx);
    }

    pub(super) fn unstage_selected(&mut self, cx: &mut Context<Self>) {
        self.unstage_paths(self.session.selected_paths(true), cx);
    }

    pub(super) fn toggle_hunk(&mut self, hunk_index: usize, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        if matches!(
            entry.status,
            crossh_core::git::ChangeStatus::Untracked | crossh_core::git::ChangeStatus::Conflict
        ) {
            self.session.operation =
                OperationState::Error(crossh_core::i18n::text("git.hunk_unavailable"));
            cx.notify();
            return;
        }
        let desired = Some(ChangeKey {
            path: entry.path.clone(),
            staged: !entry.staged,
        });
        let operation = if entry.staged {
            GitOperation::UnstageHunk { entry, hunk_index }
        } else {
            GitOperation::StageHunk { entry, hunk_index }
        };
        self.run_operation(operation, desired, false, cx);
    }

    pub(super) fn resolve_conflict(
        &mut self,
        path: String,
        resolution: ConflictResolution,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.session.operation, OperationState::Running)
            || !self.session.changes.iter().any(|entry| {
                entry.path == path && entry.status == crossh_core::git::ChangeStatus::Conflict
            })
        {
            return;
        }
        self.run_operation(
            GitOperation::ResolveConflict { path, resolution },
            self.session.selected.clone(),
            false,
            cx,
        );
    }

    pub(super) fn select_all_changes(&mut self, cx: &mut Context<Self>) {
        if self.changes_filter_active() {
            self.select_all_visible_changes(cx);
            return;
        }
        let previous = self.session.selected.clone();
        self.session.select_all();
        if previous != self.session.selected {
            self.refresh_diff(cx);
        }
        cx.notify();
    }

    pub(super) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let had_selection = self.session.selected.is_some();
        self.session.clear_selection();
        if had_selection {
            self.refresh_diff(cx);
        }
        cx.notify();
    }

    pub(super) fn request_discard_selected(&mut self, cx: &mut Context<Self>) {
        if self.session.can_discard_selection() {
            self.pending_discard = Some(self.session.discard_paths());
            self.close_context_menu(cx);
            cx.notify();
        }
    }

    pub(super) fn cancel_discard(&mut self, cx: &mut Context<Self>) {
        if self.pending_discard.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn confirm_discard(&mut self, cx: &mut Context<Self>) {
        if matches!(self.session.operation, OperationState::Running) {
            return;
        }
        let Some(paths) = self.pending_discard.take() else {
            return;
        };
        let desired = self.session.selected.clone();
        self.run_operation(GitOperation::Discard(paths), desired, false, cx);
    }

    fn run_paths_operation(
        &mut self,
        currently_staged: bool,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || matches!(self.session.operation, OperationState::Running) {
            return;
        }
        let desired = if paths.len() == 1 {
            Some(ChangeKey {
                path: paths[0].clone(),
                staged: !currently_staged,
            })
        } else {
            self.session.selected.clone()
        };
        let operation = if currently_staged {
            GitOperation::Unstage(paths)
        } else {
            GitOperation::Stage(paths)
        };
        self.run_operation(operation, desired, false, cx);
    }

    pub(super) fn commit_changes(&mut self, cx: &mut Context<Self>) {
        if !self.can_commit() {
            return;
        }
        self.run_operation(
            GitOperation::Commit(self.commit_editor.state.value.clone()),
            None,
            true,
            cx,
        );
    }

    pub(super) fn push_changes(&mut self, cx: &mut Context<Self>) {
        if !self.can_push() {
            return;
        }
        self.run_operation(GitOperation::Push, None, false, cx);
    }

    pub(super) fn pull_changes(&mut self, cx: &mut Context<Self>) {
        if !self.can_pull() {
            return;
        }
        self.run_operation(GitOperation::Pull, None, false, cx);
    }

    fn run_operation(
        &mut self,
        operation: GitOperation,
        desired_selection: Option<ChangeKey>,
        clear_message: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(request) =
            self.session
                .begin_operation(operation, desired_selection, clear_message)
        else {
            return;
        };
        let backend = request.backend.clone();
        let path = request.path.clone();
        let operation = request.operation.clone();
        let refresh = operation_refresh(&operation);
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { backend.execute(&path, &operation) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let is_remote_add = matches!(request.operation, GitOperation::AddRemote { .. });
                let is_worktree_add = matches!(request.operation, GitOperation::WorktreeAdd { .. });
                let completion = this.session.apply_operation(request, result);
                if !completion.accepted {
                    return;
                }
                if completion.clear_message {
                    this.commit_editor.state.clear();
                }
                if is_remote_add && matches!(this.session.operation, OperationState::Idle) {
                    this.close_remote_add(cx);
                }
                if is_worktree_add && matches!(this.session.operation, OperationState::Idle) {
                    this.close_worktree_add(cx);
                }
                this.refresh_list(cx);
                if refresh.branches {
                    this.refresh_branches(true, cx);
                }
                if refresh.stashes {
                    this.refresh_stashes(true, cx);
                }
                if refresh.remotes {
                    this.refresh_remotes(true, cx);
                }
                if refresh.worktrees {
                    this.refresh_worktrees(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Worktree 操作专用入口：复用 `run_operation` 的串行与刷新语义，
    /// 保持 `run_operation` 本体不膨胀。`add/remove` 的分支联动由
    /// `run_operation` 内 `refresh_branches` 开关处理。
    pub(super) fn run_worktree_operation(
        &mut self,
        operation: GitOperation,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            &operation,
            GitOperation::WorktreeAdd { .. }
                | GitOperation::WorktreeRemove { .. }
                | GitOperation::WorktreeLock(_)
                | GitOperation::WorktreeUnlock(_)
                | GitOperation::WorktreePrune
        ) {
            return;
        }
        self.run_operation(operation, self.session.selected.clone(), false, cx);
    }

    pub(super) fn staged_count(&self) -> usize {
        self.session
            .changes
            .iter()
            .filter(|change| change.staged)
            .count()
    }

    pub(super) fn can_commit(&self) -> bool {
        self.staged_count() > 0
            && !self.commit_editor.state.value.trim().is_empty()
            && !matches!(self.session.operation, OperationState::Running)
    }

    pub(super) fn can_push(&self) -> bool {
        self.session.status.is_some() && !matches!(self.session.operation, OperationState::Running)
    }

    pub(super) fn can_pull(&self) -> bool {
        self.session.status.is_some() && !matches!(self.session.operation, OperationState::Running)
    }

    pub(super) fn selected_entry(&self) -> Option<&crossh_core::git::FileChange> {
        selected_index(&self.session.changes, self.session.selected.as_ref())
            .and_then(|index| self.session.changes.get(index))
    }

    pub(super) fn open_context_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let entries = menu_entries(
            self.session.selected_count(),
            self.session.selected_paths(false).len(),
            self.session.selected_paths(true).len(),
            self.session.can_discard_selection(),
        );
        self.context_menu = Some(ContextMenuState { position, entries });
        cx.notify();
    }

    pub(super) fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn dispatch_menu_action(
        &mut self,
        action: GitMenuAction,
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.close_context_menu(cx);
        match action {
            GitMenuAction::StageSelected => self.stage_selected(cx),
            GitMenuAction::UnstageSelected => self.unstage_selected(cx),
            GitMenuAction::DiscardSelected => self.request_discard_selected(cx),
            GitMenuAction::SelectAll => self.select_all_changes(cx),
            GitMenuAction::ClearSelection => self.clear_selection(cx),
        }
    }

    pub(super) fn back_to_changes(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.is_some() {
            self.close_context_menu(cx);
            return;
        }
        if self.pending_remote_remove.take().is_some() {
            cx.notify();
            return;
        }
        if self.pending_worktree_remove.take().is_some() {
            cx.notify();
            return;
        }
        if self.remote_add_open {
            self.remote_add_open = false;
            cx.notify();
            return;
        }
        if self.worktree_add_open {
            self.worktree_add_open = false;
            cx.notify();
            return;
        }
        match self.compact_page {
            CompactPage::Diff => self.compact_page = CompactPage::Changes,
            CompactPage::HistoryDetail => self.compact_page = CompactPage::History,
            CompactPage::History => self.compact_page = CompactPage::Changes,
            CompactPage::Branches => self.compact_page = CompactPage::Changes,
            CompactPage::Stashes => self.compact_page = CompactPage::Changes,
            CompactPage::Remotes => self.compact_page = CompactPage::Changes,
            CompactPage::Worktrees => self.compact_page = CompactPage::Changes,
            CompactPage::Changes => return,
        }
        cx.notify();
    }
}

/// 打开或聚焦本地 Git 窗口；切换目录时复用现有窗口。
pub fn open_git_window(cwd: PathBuf, cx: &mut App) {
    let path = cwd.to_string_lossy().into_owned();
    open_git_window_with_backend(cwd, path, GitBackend::local(), cx);
}

/// 打开或聚焦指定目标的 Git 窗口：目标身份（绑定名 + 指纹）不同绝不复用旧窗口。
pub fn open_git_window_with_backend(cwd: PathBuf, path: String, backend: GitBackend, cx: &mut App) {
    let target = backend.target().clone();
    let mut matching = None;
    for handle in cx.windows() {
        if let Some(window) = handle.downcast::<GitWindow>() {
            let same_target = window
                .read_with(cx, |this, _| this.session.target() == &target)
                .unwrap_or(false);
            if same_target {
                matching = Some(window);
                break;
            }
        }
    }
    if let Some(window) = matching {
        let title = git_window_title(&cwd, backend.target());
        let _ = window.update(cx, |this, window, cx| {
            window.set_window_title(&title);
            if this.session.cwd != cwd || this.session.path != path {
                this.session.switch_target(cwd, path, backend);
                // 切换目录回到 Changes 页：compact_page 在宽布局也决定 is_*_page，
                // 不重置会命中 stale 分支、漏刷当前页。
                this.compact_page = CompactPage::Changes;
                this.refresh_current_page(cx);
                this.commit_editor.state.clear();
                this.context_menu = None;
                this.pending_discard = None;
                this.pending_stash_drop = None;
                this.pending_remote_remove = None;
                this.pending_worktree_remove = None;
                this.pending_worktree_select = None;
                this.remote_add_open = false;
                this.worktree_add_open = false;
                this.changes_filter.clear();
                this.changes_range_anchor = None;
            }
            window.activate_window();
            cx.notify();
        });
        return;
    }

    if cx.windows().is_empty() {
        create_git_window(cwd, path, backend, cx);
    } else {
        cx.defer(move |cx| create_git_window(cwd, path, backend, cx));
    }
}

fn git_window_title(cwd: &Path, target: &DataTarget) -> String {
    let base_title = path_display_name(cwd);
    match target.remote_name() {
        Some(name) => format!("{base_title} — {name}"),
        None => base_title.to_string(),
    }
}

fn create_git_window(cwd: PathBuf, path: String, backend: GitBackend, cx: &mut App) {
    let bounds = Bounds::centered(
        None,
        Size {
            width: px(1160.),
            height: px(760.),
        },
        cx,
    );
    let title = git_window_title(&cwd, backend.target());
    let opening = cx.open_window(
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(Size {
                width: px(720.),
                height: px(480.),
            }),
            ..Default::default()
        },
        move |_window, cx| {
            cx.new(|cx| GitWindow::new_with_backend(cwd.clone(), path.clone(), backend.clone(), cx))
        },
    );
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            // 无显示或系统资源不足时 open_window 会失败：不应 panic。
            log::error!("打开 Git 窗口失败: {error}");
            return;
        }
        cx.update(|cx| cx.activate(true));
    })
    .detach();
}

#[cfg(test)]
mod tests;
