//! Git 窗口键盘导航与视图筛选的纯逻辑及窗口侧适配。
//!
//! 列表移动的索引计算、变更筛选、提交阻塞原因都收敛到这里的纯函数，
//! `window.rs` 只保留薄封装，避免继续膨胀已接近 2000 行的上限。

use gpui::{Context, ScrollHandle, ScrollStrategy};

use crossh_core::git::FileChange;
use crossh_core::i18n;

use super::history::HistoryDetailState;
use super::render::{ChangeListItem, DIFF_ROW_HEIGHT, change_list_items};
use super::session::ChangeKey;
use super::window::GitWindow;

/// PageUp/PageDown 一次移动的行数。
pub(super) const PAGE_STEP: usize = 10;
/// 折行模式下单个不可断词超过该字符数才视为可能被裁剪（启发式，见 `render` 侧省略号）。
pub(super) const WRAP_CLIP_TOKEN_CHARS: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NavMove {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

impl NavMove {
    pub(super) fn from_direction(direction: i8) -> Self {
        if direction < 0 { Self::Up } else { Self::Down }
    }
}

/// 由当前下标与移动方式算出钳制后的新下标；空列表返回 `None`。
pub(super) fn nav_target(current: Option<usize>, len: usize, mv: NavMove) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cur = current.unwrap_or(0).min(len - 1);
    Some(match mv {
        NavMove::Up => cur.saturating_sub(1),
        NavMove::Down => (cur + 1).min(len - 1),
        NavMove::PageUp => cur.saturating_sub(PAGE_STEP),
        NavMove::PageDown => (cur + PAGE_STEP).min(len - 1),
        NavMove::Home => 0,
        NavMove::End => len - 1,
    })
}

pub(super) fn change_matches_filter(path: &str, query: &str) -> bool {
    let query = query.trim().to_ascii_lowercase();
    query.is_empty() || path.to_ascii_lowercase().contains(&query)
}

pub(super) fn filter_changes(changes: &[FileChange], query: &str) -> Vec<FileChange> {
    changes
        .iter()
        .filter(|change| change_matches_filter(&change.path, query))
        .cloned()
        .collect()
}

/// 提交被禁用的首要阻塞原因对应的 i18n 键：先暂存、再信息。
pub(super) fn commit_blocker_key(staged_count: usize, message: &str) -> Option<&'static str> {
    if staged_count == 0 {
        Some("git.commit_blocker_no_staged")
    } else if message.trim().is_empty() {
        Some("git.commit_blocker_empty_message")
    } else {
        None
    }
}

/// 折行模式下，含超长不可断词的行可能被容器裁掉，渲染侧据此显示省略号。
pub(super) fn wrap_may_clip(text: &str) -> bool {
    text.split_whitespace()
        .any(|token| token.chars().count() > WRAP_CLIP_TOKEN_CHARS)
}

/// 按纵向偏移调整滚动句柄，钳制在 `[0, max]` 可滚范围内。
fn adjust_scroll_y(handle: &ScrollHandle, target_y: f32) {
    let offset = handle.offset();
    let max = handle.max_offset().y.as_f32();
    let y = target_y.clamp(-max, 0.);
    handle.set_offset(gpui::point(offset.x, gpui::px(y)));
}

impl GitWindow {
    pub(super) fn commit_blocker(&self) -> Option<String> {
        commit_blocker_key(self.staged_count(), &self.commit_editor.state.value).map(i18n::text)
    }

    pub(super) fn changes_filter_active(&self) -> bool {
        !self.changes_filter.value.trim().is_empty()
    }

    pub(super) fn filtered_changes(&self) -> Vec<FileChange> {
        filter_changes(&self.session.changes, &self.changes_filter.value)
    }

    /// 筛选变更后把选中项收敛到首个可见文件；无匹配时清选中并回到空状态。
    pub(super) fn set_changes_filter(&mut self, query: String, cx: &mut Context<Self>) {
        let filtered = filter_changes(&self.session.changes, &query);
        self.changes_range_anchor = None;
        let selected_visible = self
            .session
            .selected
            .as_ref()
            .is_some_and(|key| filtered.iter().any(|c| ChangeKey::from(c) == *key));
        if !selected_visible {
            let previous = self.session.selected.clone();
            self.session.selected = filtered.first().map(ChangeKey::from);
            self.session.selected_changes.clear();
            if let Some(selected) = self.session.selected.clone() {
                self.session.selected_changes.insert(selected);
            }
            if previous != self.session.selected {
                self.refresh_diff(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn select_all_visible_changes(&mut self, cx: &mut Context<Self>) {
        let filtered = self.filtered_changes();
        if filtered.is_empty() {
            return;
        }
        let previous = self.session.selected.clone();
        self.session.selected_changes = filtered.iter().map(ChangeKey::from).collect();
        self.session.selected = filtered.first().map(ChangeKey::from);
        if previous != self.session.selected {
            self.refresh_diff(cx);
        }
        cx.notify();
    }

    /// 变更行在含分组标题的 uniform_list 中的下标（折叠时退回标题行），供滚动入视。
    fn changes_scroll_index(&self, filtered: &[FileChange], key: &ChangeKey) -> Option<usize> {
        let items = change_list_items(filtered, self.staged_collapsed, self.working_collapsed);
        items
            .iter()
            .position(|item| match item {
                ChangeListItem::Entry(entry) => ChangeKey::from(entry) == *key,
                ChangeListItem::Section { .. } => false,
            })
            .or_else(|| {
                items.iter().position(|item| match item {
                    ChangeListItem::Section { staged, .. } => *staged == key.staged,
                    ChangeListItem::Entry(_) => false,
                })
            })
    }

    /// Changes 键盘移动：范围选择复用会话集合语义，但锚点固定在起点，
    /// 使连续 Shift+↑/↓ 累积成区间而非滑动的两行窗口（会话 `select(range)` 的锚是上次目标）。
    pub(super) fn move_changes_selection_by(
        &mut self,
        mv: NavMove,
        range: bool,
        cx: &mut Context<Self>,
    ) {
        let filtered = self.filtered_changes();
        if filtered.is_empty() {
            return;
        }
        let keys: Vec<ChangeKey> = filtered.iter().map(ChangeKey::from).collect();
        let current = keys
            .iter()
            .position(|key| self.session.selected.as_ref() == Some(key));
        let Some(target) = nav_target(current, keys.len(), mv) else {
            return;
        };
        let previous = self.session.selected.clone();
        if range {
            let anchor = self
                .changes_range_anchor
                .clone()
                .or_else(|| self.session.selected.clone());
            self.changes_range_anchor = anchor.clone();
            let anchor_idx = anchor
                .as_ref()
                .and_then(|key| keys.iter().position(|candidate| candidate == key))
                .unwrap_or_else(|| current.unwrap_or(target));
            let start = anchor_idx.min(target);
            let end = anchor_idx.max(target);
            self.session.selected_changes.clear();
            self.session
                .selected_changes
                .extend(keys[start..=end].iter().cloned());
        } else {
            self.changes_range_anchor = None;
            self.session.select(keys[target].clone(), false, false);
        }
        self.session.selected = Some(keys[target].clone());
        if let Some(index) = self.changes_scroll_index(&filtered, &keys[target]) {
            self.changes_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        if previous != self.session.selected {
            self.refresh_diff(cx);
        }
        cx.notify();
    }

    pub(super) fn move_history_selection_by(&mut self, mv: NavMove, cx: &mut Context<Self>) {
        let entries = self.session.history.visible_rows();
        if entries.is_empty() {
            return;
        }
        let current = self
            .session
            .history
            .selected
            .as_ref()
            .and_then(|id| entries.iter().position(|row| &row.entry.id == id));
        let Some(next) = nav_target(current, entries.len(), mv) else {
            return;
        };
        self.history_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.select_history_commit(entries[next].entry.id.clone(), cx);
    }

    pub(super) fn move_history_file_selection_by(&mut self, mv: NavMove, cx: &mut Context<Self>) {
        let HistoryDetailState::Ready(detail) = &self.session.history.detail else {
            return;
        };
        let files: Vec<String> = detail.files.iter().map(|file| file.path.clone()).collect();
        if files.is_empty() {
            return;
        }
        let current = files
            .iter()
            .position(|path| self.session.history.selected_file.as_deref() == Some(path.as_str()));
        let Some(next) = nav_target(current, files.len(), mv) else {
            return;
        };
        if current == Some(next) {
            return;
        }
        self.history_detail_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.select_history_file(files[next].clone(), cx);
    }

    pub(super) fn move_branch_selection_by(&mut self, mv: NavMove, cx: &mut Context<Self>) {
        if self.session.branch.entries.is_empty() {
            return;
        }
        let current = self.session.branch.selected.as_ref().and_then(|name| {
            self.session
                .branch
                .entries
                .iter()
                .position(|entry| &entry.name == name)
        });
        let Some(next) = nav_target(current, self.session.branch.entries.len(), mv) else {
            return;
        };
        self.branch_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.select_branch(self.session.branch.entries[next].name.clone(), cx);
    }

    pub(super) fn move_stash_selection_by(&mut self, mv: NavMove, cx: &mut Context<Self>) {
        if self.session.stash.entries.is_empty() {
            return;
        }
        let current = self.session.stash.selected.as_ref().and_then(|selector| {
            self.session
                .stash
                .entries
                .iter()
                .position(|entry| &entry.selector == selector)
        });
        let Some(next) = nav_target(current, self.session.stash.entries.len(), mv) else {
            return;
        };
        self.stash_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.select_stash(self.session.stash.entries[next].selector.clone(), cx);
    }

    pub(super) fn move_remote_selection_by(&mut self, mv: NavMove, cx: &mut Context<Self>) {
        if self.session.remote.entries.is_empty() {
            return;
        }
        let current = self.session.remote.selected.as_ref().and_then(|name| {
            self.session
                .remote
                .entries
                .iter()
                .position(|entry| &entry.name == name)
        });
        let Some(next) = nav_target(current, self.session.remote.entries.len(), mv) else {
            return;
        };
        self.remote_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.select_remote(self.session.remote.entries[next].name.clone(), cx);
    }

    pub(super) fn move_worktree_selection_by(&mut self, mv: NavMove, cx: &mut Context<Self>) {
        if self.session.worktree.entries.is_empty() {
            return;
        }
        let current = self.session.worktree.selected.as_ref().and_then(|path| {
            self.session
                .worktree
                .entries
                .iter()
                .position(|entry| &entry.path == path)
        });
        let Some(next) = nav_target(current, self.session.worktree.entries.len(), mv) else {
            return;
        };
        self.worktree_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.select_worktree(self.session.worktree.entries[next].path.clone(), cx);
    }

    fn diff_handle(&self) -> ScrollHandle {
        if self.diff_wrap {
            self.diff_wrap_scroll.clone()
        } else {
            self.diff_scroll.0.borrow().base_handle.clone()
        }
    }

    pub(super) fn scroll_diff_by_pixels(&mut self, delta: f32, cx: &mut Context<Self>) {
        let handle = self.diff_handle();
        adjust_scroll_y(&handle, handle.offset().y.as_f32() - delta);
        cx.notify();
    }

    pub(super) fn scroll_diff_page(&mut self, direction: i32, cx: &mut Context<Self>) {
        let viewport = self.diff_handle().bounds().size.height.as_f32();
        let step = if viewport > 0. {
            viewport * 0.9
        } else {
            DIFF_ROW_HEIGHT * PAGE_STEP as f32
        };
        self.scroll_diff_by_pixels(step * direction as f32, cx);
    }

    pub(super) fn scroll_diff_to(&mut self, to_end: bool, cx: &mut Context<Self>) {
        let handle = self.diff_handle();
        let max = handle.max_offset().y.as_f32();
        adjust_scroll_y(&handle, if to_end { -max } else { 0. });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{NavMove, change_matches_filter, commit_blocker_key, nav_target, wrap_may_clip};

    #[test]
    fn nav_target_clamps_steps_pages_and_ends() {
        assert_eq!(nav_target(Some(0), 5, NavMove::Up), Some(0));
        assert_eq!(nav_target(Some(4), 5, NavMove::Down), Some(4));
        assert_eq!(nav_target(Some(2), 30, NavMove::PageDown), Some(12));
        assert_eq!(nav_target(Some(25), 30, NavMove::PageUp), Some(15));
        assert_eq!(nav_target(Some(28), 30, NavMove::PageDown), Some(29));
        assert_eq!(nav_target(Some(3), 30, NavMove::PageUp), Some(0));
        assert_eq!(nav_target(Some(3), 30, NavMove::Home), Some(0));
        assert_eq!(nav_target(Some(3), 30, NavMove::End), Some(29));
        assert_eq!(nav_target(None, 30, NavMove::Down), Some(1));
        assert_eq!(nav_target(None, 0, NavMove::Down), None);
        assert_eq!(nav_target(Some(99), 5, NavMove::Up), Some(3));
    }

    #[test]
    fn change_filter_is_trimmed_case_insensitive_substring() {
        assert!(change_matches_filter("src/Main.rs", " main "));
        assert!(change_matches_filter("src/main.rs", ""));
        assert!(!change_matches_filter("src/main.rs", "lib"));
    }

    #[test]
    fn commit_blocker_prefers_no_staged_then_empty_message() {
        assert_eq!(
            commit_blocker_key(0, ""),
            Some("git.commit_blocker_no_staged")
        );
        assert_eq!(
            commit_blocker_key(0, "msg"),
            Some("git.commit_blocker_no_staged")
        );
        assert_eq!(
            commit_blocker_key(2, "  "),
            Some("git.commit_blocker_empty_message")
        );
        assert_eq!(commit_blocker_key(2, "msg"), None);
    }

    #[test]
    fn wrap_clip_only_for_long_unbreakable_token() {
        let long = "x".repeat(49);
        assert!(wrap_may_clip(&format!("+{long}")));
        assert!(!wrap_may_clip("+short words here"));
        assert!(!wrap_may_clip(&"word ".repeat(30)));
    }
}
