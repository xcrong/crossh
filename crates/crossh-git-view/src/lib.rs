//! Git Viewer UI：由独立的 `crossh-git` 进程承载。

rust_i18n::i18n!("../../locales", fallback = "en");

use crossh_shortcuts::git as shortcuts;
use gpui::{App, KeyBinding, actions};

actions!(
    git_window,
    [
        MoveSelectionUp,
        MoveSelectionDown,
        ToggleSelectedStage,
        CommitChanges,
        RefreshChanges,
        BackToChanges,
        SelectAllChanges,
        MoveHistoryUp,
        MoveHistoryDown,
        MoveBranchUp,
        MoveBranchDown,
        SwitchSelectedBranch,
        MoveStashUp,
        MoveStashDown,
        ApplySelectedStash,
        MoveRemoteUp,
        MoveRemoteDown,
        FetchSelectedRemote,
        MoveWorktreeUp,
        MoveWorktreeDown,
        OpenSelectedWorktree,
        MovePageUp,
        MovePageDown,
        MoveHome,
        MoveEnd,
        MoveSelectionRangeUp,
        MoveSelectionRangeDown,
        MoveHistoryFileUp,
        MoveHistoryFileDown,
        MoveDiffUp,
        MoveDiffDown,
        ShowChangesPage,
        ShowHistoryPage,
        ShowBranchesPage,
        ShowStashesPage,
        ShowRemotesPage,
        ShowWorktreesPage
    ]
);

const GIT_WINDOW_CONTEXT: &str = "GitWindow";
const GIT_CHANGES_CONTEXT: &str = "GitChanges";
const GIT_HISTORY_CONTEXT: &str = "GitHistory";
const GIT_BRANCH_CONTEXT: &str = "GitBranch";
const GIT_STASH_CONTEXT: &str = "GitStash";
const GIT_REMOTE_CONTEXT: &str = "GitRemote";
const GIT_WORKTREE_CONTEXT: &str = "GitWorktree";
const GIT_DIFF_CONTEXT: &str = "GitDiff";
const GIT_HISTORY_FILE_CONTEXT: &str = "GitHistoryFile";

pub fn init(cx: &mut App) {
    let mut bindings = vec![
        KeyBinding::new("up", MoveSelectionUp, Some(GIT_CHANGES_CONTEXT)),
        KeyBinding::new("down", MoveSelectionDown, Some(GIT_CHANGES_CONTEXT)),
        KeyBinding::new("space", ToggleSelectedStage, Some(GIT_CHANGES_CONTEXT)),
        KeyBinding::new(
            shortcuts::COMMIT.chord(),
            CommitChanges,
            Some(GIT_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::REFRESH.chord(),
            RefreshChanges,
            Some(GIT_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::SELECT_ALL.chord(),
            SelectAllChanges,
            Some(GIT_CHANGES_CONTEXT),
        ),
        KeyBinding::new("up", MoveHistoryUp, Some(GIT_HISTORY_CONTEXT)),
        KeyBinding::new("down", MoveHistoryDown, Some(GIT_HISTORY_CONTEXT)),
        KeyBinding::new("up", MoveBranchUp, Some(GIT_BRANCH_CONTEXT)),
        KeyBinding::new("down", MoveBranchDown, Some(GIT_BRANCH_CONTEXT)),
        KeyBinding::new("enter", SwitchSelectedBranch, Some(GIT_BRANCH_CONTEXT)),
        KeyBinding::new("up", MoveStashUp, Some(GIT_STASH_CONTEXT)),
        KeyBinding::new("down", MoveStashDown, Some(GIT_STASH_CONTEXT)),
        KeyBinding::new("enter", ApplySelectedStash, Some(GIT_STASH_CONTEXT)),
        KeyBinding::new("up", MoveRemoteUp, Some(GIT_REMOTE_CONTEXT)),
        KeyBinding::new("down", MoveRemoteDown, Some(GIT_REMOTE_CONTEXT)),
        KeyBinding::new("enter", FetchSelectedRemote, Some(GIT_REMOTE_CONTEXT)),
        KeyBinding::new("up", MoveWorktreeUp, Some(GIT_WORKTREE_CONTEXT)),
        KeyBinding::new("down", MoveWorktreeDown, Some(GIT_WORKTREE_CONTEXT)),
        KeyBinding::new("enter", OpenSelectedWorktree, Some(GIT_WORKTREE_CONTEXT)),
        KeyBinding::new("escape", BackToChanges, Some(GIT_WINDOW_CONTEXT)),
        KeyBinding::new("shift-up", MoveSelectionRangeUp, Some(GIT_CHANGES_CONTEXT)),
        KeyBinding::new(
            "shift-down",
            MoveSelectionRangeDown,
            Some(GIT_CHANGES_CONTEXT),
        ),
        KeyBinding::new("up", MoveHistoryFileUp, Some(GIT_HISTORY_FILE_CONTEXT)),
        KeyBinding::new("down", MoveHistoryFileDown, Some(GIT_HISTORY_FILE_CONTEXT)),
        KeyBinding::new("up", MoveDiffUp, Some(GIT_DIFF_CONTEXT)),
        KeyBinding::new("down", MoveDiffDown, Some(GIT_DIFF_CONTEXT)),
        KeyBinding::new(
            shortcuts::SHOW_CHANGES.chord(),
            ShowChangesPage,
            Some(GIT_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::SHOW_HISTORY.chord(),
            ShowHistoryPage,
            Some(GIT_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::SHOW_BRANCHES.chord(),
            ShowBranchesPage,
            Some(GIT_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::SHOW_STASHES.chord(),
            ShowStashesPage,
            Some(GIT_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::SHOW_REMOTES.chord(),
            ShowRemotesPage,
            Some(GIT_WINDOW_CONTEXT),
        ),
        KeyBinding::new(
            shortcuts::SHOW_WORKTREES.chord(),
            ShowWorktreesPage,
            Some(GIT_WINDOW_CONTEXT),
        ),
    ];
    for context in [
        GIT_CHANGES_CONTEXT,
        GIT_HISTORY_CONTEXT,
        GIT_BRANCH_CONTEXT,
        GIT_STASH_CONTEXT,
        GIT_REMOTE_CONTEXT,
        GIT_WORKTREE_CONTEXT,
        GIT_HISTORY_FILE_CONTEXT,
        GIT_DIFF_CONTEXT,
    ] {
        bindings.push(KeyBinding::new("pageup", MovePageUp, Some(context)));
        bindings.push(KeyBinding::new("pagedown", MovePageDown, Some(context)));
        bindings.push(KeyBinding::new("home", MoveHome, Some(context)));
        bindings.push(KeyBinding::new("end", MoveEnd, Some(context)));
    }
    cx.bind_keys(bindings);
}

mod branch;
mod branch_render;
mod history;
mod history_render;
mod input;
mod nav;
mod remote;
mod remote_render;
mod render;
mod session;
mod stash;
mod stash_render;
mod window;
mod worktree;
mod worktree_render;

pub use window::{open_git_window, open_git_window_with_backend};
