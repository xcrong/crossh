//! Git 窗口布局与视觉渲染。

use std::path::Path;

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ListHorizontalSizingBehavior, ListSizingBehavior, MouseButton, MouseDownEvent, ParentElement,
    Pixels, Point, Render, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, uniform_list,
};

use crossh_core::git::{ChangeStatus, DiffLine, DiffLineKind, FileChange};
use crossh_core::git_conflict::ConflictResolution;
use crossh_core::i18n;
use crossh_editor::{Scrollbar, ScrollbarMode};
use crossh_ui::widgets::{ime_input_canvas, marked_text_span, text_caret, text_span};
use crossh_ui::{icons, theme};
use crossh_ui_component::context_menu::render_context_menu;
use crossh_ui_component::{
    Badge, BadgeTone, Banner, BannerLayout, BannerTone, Button, ButtonSize, ButtonVariant,
    CountBadge, Hint, ListStatus, SplitResizer, StatusBar, TabItem, TabStrip, clamp_panel_width,
    filter_row, filter_text_input, git_line_metric, git_status_metrics, list_pane,
    list_state_body_preserving_stale, pane_operation_error, pane_toolbar, scroll_y, selectable_row,
};

use super::nav::{NavMove, wrap_may_clip};
use super::session::{ChangeKey, DiffState, OperationState};
use super::window::GitWindow;
use super::window::{
    CHANGES_PANE_MAX_WIDTH, CHANGES_PANE_MIN_WIDTH, CommitEditor, CompactPage,
    uses_compact_git_layout,
};
use super::{
    BackToChanges, CommitChanges, GIT_CHANGES_CONTEXT, GIT_DIFF_CONTEXT, GIT_WINDOW_CONTEXT,
    MoveDiffDown, MoveDiffUp, MoveEnd, MoveHome, MovePageDown, MovePageUp, MoveSelectionDown,
    MoveSelectionRangeDown, MoveSelectionRangeUp, MoveSelectionUp, RefreshChanges,
    SelectAllChanges, ShowBranchesPage, ShowChangesPage, ShowHistoryPage, ShowRemotesPage,
    ShowStashesPage, ShowWorktreesPage, ToggleSelectedStage,
};

#[derive(Clone)]
pub(super) enum ChangeListItem {
    Section {
        staged: bool,
        count: usize,
        paths: Vec<String>,
        collapsed: bool,
    },
    Entry(FileChange),
}

pub(super) fn change_list_items(
    changes: &[FileChange],
    staged_collapsed: bool,
    working_collapsed: bool,
) -> Vec<ChangeListItem> {
    let staged = changes
        .iter()
        .filter(|change| change.staged)
        .cloned()
        .collect::<Vec<_>>();
    let working = changes
        .iter()
        .filter(|change| !change.staged)
        .cloned()
        .collect::<Vec<_>>();
    let mut items = vec![ChangeListItem::Section {
        staged: true,
        count: staged.len(),
        paths: staged.iter().map(|change| change.path.clone()).collect(),
        collapsed: staged_collapsed,
    }];
    if !staged_collapsed {
        items.extend(staged.into_iter().map(ChangeListItem::Entry));
    }
    items.push(ChangeListItem::Section {
        staged: false,
        count: working.len(),
        paths: working.iter().map(|change| change.path.clone()).collect(),
        collapsed: working_collapsed,
    });
    if !working_collapsed {
        items.extend(working.into_iter().map(ChangeListItem::Entry));
    }
    items
}

impl Render for GitWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.compact_layout = uses_compact_git_layout(window.viewport_size().width.into());
        let body = if self.is_history_page() {
            if self.compact_layout {
                match self.compact_page {
                    CompactPage::History => self.render_history_list(true, cx),
                    CompactPage::HistoryDetail => self.render_history_detail(true, cx),
                    CompactPage::Changes
                    | CompactPage::Diff
                    | CompactPage::Branches
                    | CompactPage::Stashes
                    | CompactPage::Remotes
                    | CompactPage::Worktrees => {
                        unreachable!()
                    }
                }
            } else {
                self.render_history_body(cx)
            }
        } else if self.is_branch_page() {
            self.render_branch_list(self.compact_layout, cx)
        } else if self.is_stash_page() {
            self.render_stash_list(self.compact_layout, cx)
        } else if self.is_remote_page() {
            self.render_remote_list(self.compact_layout, cx)
        } else if self.is_worktree_page() {
            self.render_worktree_list(self.compact_layout, cx)
        } else if self.compact_layout {
            match self.compact_page {
                CompactPage::Changes => self.render_changes_pane(true, window, cx),
                CompactPage::Diff => self.render_diff_pane(true, window, cx),
                CompactPage::History
                | CompactPage::HistoryDetail
                | CompactPage::Branches
                | CompactPage::Stashes
                | CompactPage::Remotes
                | CompactPage::Worktrees => {
                    unreachable!()
                }
            }
        } else {
            self.render_standard_body(window, cx)
        };

        let linux_titlebar = crossh_ui::linux_titlebar::render_linux_titlebar(
            window,
            cx,
            SharedString::from(crossh_core::terminal::path_display_name(&self.session.cwd)),
        );

        let mut root = div()
            .id("git-window")
            .key_context(GIT_WINDOW_CONTEXT)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::canvas())
            .on_action(cx.listener(|this, _: &CommitChanges, _window, cx| {
                this.commit_changes(cx);
            }))
            .on_action(cx.listener(|this, _: &RefreshChanges, _window, cx| {
                this.refresh_current_page(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &BackToChanges, _window, cx| {
                this.back_to_changes(cx);
            }))
            .children(linux_titlebar)
            .child(self.render_page_tabs(cx))
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .child(self.render_status_bar(cx));
        root = self.with_page_shortcut_handlers(root, cx);
        if let Some(menu) = self.context_menu.clone() {
            root = root.child(render_context_menu(
                &menu,
                Point::new(px(0.), px(0.)),
                window,
                cx,
                |this, action, window, cx| this.dispatch_menu_action(action, window, cx),
                |this, cx| this.close_context_menu(cx),
            ));
        }
        crossh_ui::client_decorations::client_side_decorations(root, window, cx)
    }
}

impl GitWindow {
    /// Cmd/Ctrl-1..6 页面切换：切页后把焦点送到目标列表，使方向键直接可用。
    fn with_page_shortcut_handlers(
        &self,
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &ShowChangesPage, window, cx| {
            this.show_changes(cx);
            let focus = this.changes_focus.clone();
            window.focus(&focus, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowHistoryPage, window, cx| {
            this.show_history(cx);
            let focus = this.history_focus.clone();
            window.focus(&focus, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowBranchesPage, window, cx| {
            this.show_branches(cx);
            let focus = this.branch_focus.clone();
            window.focus(&focus, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowStashesPage, window, cx| {
            this.show_stashes(cx);
            let focus = this.stash_focus.clone();
            window.focus(&focus, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowRemotesPage, window, cx| {
            this.show_remotes(cx);
            let focus = this.remote_focus.clone();
            window.focus(&focus, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowWorktreesPage, window, cx| {
            this.show_worktrees(cx);
            let focus = this.worktree_focus.clone();
            window.focus(&focus, cx);
        }))
    }

    fn render_page_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let history = self.is_history_page();
        let branches = self.is_branch_page();
        let stashes = self.is_stash_page();
        let remotes = self.is_remote_page();
        let worktrees = self.is_worktree_page();
        TabStrip::new("git-page-tabs")
            .border_bottom()
            .child(
                TabItem::new("git-page-changes", i18n::text("git.changes_tab"))
                    .active(!history && !branches && !stashes && !remotes && !worktrees)
                    .on_select(cx.listener(|this, _event, _window, cx| {
                        this.show_changes(cx);
                    })),
            )
            .child(
                TabItem::new("git-page-history", i18n::text("git.history_tab"))
                    .active(history)
                    .on_select(cx.listener(|this, _event, _window, cx| {
                        this.show_history(cx);
                    })),
            )
            .child(
                TabItem::new("git-page-branches", i18n::text("git.branches_tab"))
                    .active(branches)
                    .on_select(cx.listener(|this, _event, _window, cx| {
                        this.show_branches(cx);
                    })),
            )
            .child(
                TabItem::new("git-page-stashes", i18n::text("git.stashes_tab"))
                    .active(stashes)
                    .on_select(cx.listener(|this, _event, _window, cx| {
                        this.show_stashes(cx);
                    })),
            )
            .child(
                TabItem::new("git-page-remotes", i18n::text("git.remotes_tab"))
                    .active(remotes)
                    .on_select(cx.listener(|this, _event, _window, cx| {
                        this.show_remotes(cx);
                    })),
            )
            .child(
                TabItem::new("git-page-worktrees", i18n::text("git.worktrees_tab"))
                    .active(worktrees)
                    .on_select(cx.listener(|this, _event, _window, cx| {
                        this.show_worktrees(cx);
                    })),
            )
            .into_any_element()
    }

    fn render_standard_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let width = clamp_panel_width(
            self.changes_pane_width.get(),
            CHANGES_PANE_MIN_WIDTH,
            CHANGES_PANE_MAX_WIDTH,
        );
        let resizer = SplitResizer::new(
            "git-changes-resize",
            self.changes_pane_dragging.clone(),
            self.changes_pane_width.clone(),
        )
        .min_width(CHANGES_PANE_MIN_WIDTH)
        .max_width(CHANGES_PANE_MAX_WIDTH);

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(theme::border())
                    .child(self.render_changes_pane(false, window, cx))
                    .child(resizer),
            )
            .child(self.render_diff_pane(false, window, cx))
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let branch = self.render_git_status_branch(cx);
        let refresh_loading = self.git_status_refresh_loading();
        let actions = self.render_git_status_actions(refresh_loading, cx);

        StatusBar::new("git-status-bar")
            .child(branch)
            .child(actions)
            .into_any_element()
    }

    fn render_git_status_branch(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let branch_name = self
            .session
            .status
            .as_ref()
            .map(|status| status.branch.clone())
            .unwrap_or_else(|| self.session.label.clone());
        let mut branch = div()
            .id("git-status-branch")
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .px(px(theme::SPACE_2))
            .py(px(2.))
            .rounded(px(theme::RADIUS_SM))
            .cursor_pointer()
            .hover(|style| style.bg(theme::raised()))
            .child(icons::icon(icons::IconName::GitBranch, 13.).text_color(theme::accent()))
            .child(
                div()
                    .min_w_0()
                    .max_w(px(240.))
                    .truncate()
                    .text_color(theme::text())
                    .child(SharedString::from(branch_name)),
            )
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.show_branches(cx);
                cx.stop_propagation();
            }));

        if let Some(status) = &self.session.status {
            if !status.commit.is_empty() {
                branch = branch.child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::muted_text())
                        .child(SharedString::from(status.commit.clone())),
                );
            }
            let clean_label = status.is_clean().then(|| i18n::text("git.clean"));
            for metric in git_status_metrics(
                status.ahead,
                status.behind,
                status.staged,
                status.modified,
                status.untracked,
                status.conflicts,
                clean_label,
            ) {
                branch = branch.child(metric);
            }
            // 总变更行数摘要：随本轮 `scan_changes` 的已追踪 `numstat` + 未追踪行数而来，不另起进程；
            // 为 0 时隐藏，单标签不断行。
            if let Some(lines) = git_line_metric(status.insertions, status.deletions) {
                branch = branch.child(lines);
            }
        }

        branch
    }

    fn git_status_refresh_loading(&self) -> bool {
        if self.is_history_page() {
            self.session.history.list_state.is_loading()
        } else if self.is_branch_page() {
            self.session.branch.list_state.is_loading()
        } else if self.is_stash_page() {
            self.session.stash.list_state.is_loading()
        } else if self.is_remote_page() {
            self.session.remote.list_state.is_loading()
        } else if self.is_worktree_page() {
            self.session.worktree.list_state.is_loading()
        } else {
            self.session.refresh.in_flight()
        }
    }

    fn render_git_status_actions(&self, refresh_loading: bool, cx: &mut Context<Self>) -> Div {
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new("git-pull")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .loading(matches!(self.session.operation, OperationState::Running))
                    .tooltip(i18n::text("git.pull"))
                    .icon(
                        icons::icon(icons::IconName::Download, 13.).text_color(theme::muted_text()),
                    )
                    .disabled(!self.can_pull())
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.pull_changes(cx);
                    })),
            )
            .child(
                Button::new("git-push")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .loading(matches!(self.session.operation, OperationState::Running))
                    .tooltip(i18n::text("git.push"))
                    .icon(icons::icon(icons::IconName::Upload, 13.).text_color(theme::muted_text()))
                    .disabled(!self.can_push())
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.push_changes(cx);
                    })),
            )
            .child(
                Button::new("git-refresh")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .loading(refresh_loading)
                    .tooltip(i18n::text("git.refresh"))
                    .icon(
                        icons::icon(icons::IconName::RefreshCw, 13.)
                            .text_color(theme::muted_text()),
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.refresh_current_page(cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("git-toggle-wrap")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .selected(self.diff_wrap)
                    .tooltip(i18n::text("git.wrap"))
                    .icon(icons::icon(icons::IconName::TextWrap, 13.).text_color(
                        if self.diff_wrap {
                            theme::accent()
                        } else {
                            theme::muted_text()
                        },
                    ))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.toggle_diff_wrap(cx);
                    })),
            )
    }

    fn render_changes_pane(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.changes_focus.clone();
        let filtered_changes = self.filtered_changes();
        let list_state = if self.session.initial_loading {
            ListStatus::Loading(i18n::text("git.loading").into())
        } else if let Some(error) = &self.session.load_error {
            ListStatus::Error(error.clone().into())
        } else if filtered_changes.is_empty() {
            let message = if self.session.changes.is_empty() {
                i18n::text("git.no_changes")
            } else {
                i18n::text("git.changes_no_matches")
            };
            ListStatus::Empty(message.into())
        } else {
            ListStatus::Ready
        };
        let has_stale_rows = !filtered_changes.is_empty();
        let changes_body = list_state_body_preserving_stale(list_state, has_stale_rows, || {
            let items = change_list_items(
                &filtered_changes,
                self.staged_collapsed,
                self.working_collapsed,
            );
            let item_count = items.len();
            uniform_list(
                if compact {
                    "git-changes-list-compact"
                } else {
                    "git-changes-list"
                },
                item_count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    items[range]
                        .iter()
                        .map(|item| match item {
                            ChangeListItem::Section {
                                staged,
                                count,
                                paths,
                                collapsed,
                            } => this.render_section_header(
                                *staged,
                                *count,
                                paths.clone(),
                                *collapsed,
                                cx,
                            ),
                            ChangeListItem::Entry(entry) => this.render_change_row(entry, cx),
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.changes_scroll)
            .flex_1()
            .min_h_0()
            .with_sizing_behavior(ListSizingBehavior::Auto)
            .into_any_element()
        });

        let pane = list_pane(
            if compact {
                "git-changes-compact"
            } else {
                "git-changes-pane"
            },
            focus,
            GIT_CHANGES_CONTEXT,
        )
        .on_action(cx.listener(|this, _: &MoveSelectionUp, _window, cx| {
            this.move_selection(-1, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveSelectionDown, _window, cx| {
            this.move_selection(1, cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleSelectedStage, _window, cx| {
            this.toggle_selected_stage(cx);
        }))
        .on_action(cx.listener(|this, _: &SelectAllChanges, _window, cx| {
            this.select_all_changes(cx);
        }))
        .child(self.render_commit_panel(compact, window, cx))
        .child(self.render_selection_toolbar(cx))
        .child(self.render_changes_filter_toolbar(cx))
        .when_some(
            self.pending_discard.as_ref().map(Vec::len),
            |pane, count| pane.child(self.render_discard_confirmation(count, cx)),
        )
        .child(changes_body);
        self.with_changes_nav_handlers(pane, cx).into_any_element()
    }

    /// Changes 列表的 Page/Home/End 与 Shift 范围选择键。
    fn with_changes_nav_handlers(
        &self,
        pane: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        pane.on_action(cx.listener(|this, _: &MovePageUp, _window, cx| {
            this.move_changes_selection_by(NavMove::PageUp, false, cx);
        }))
        .on_action(cx.listener(|this, _: &MovePageDown, _window, cx| {
            this.move_changes_selection_by(NavMove::PageDown, false, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveHome, _window, cx| {
            this.move_changes_selection_by(NavMove::Home, false, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveEnd, _window, cx| {
            this.move_changes_selection_by(NavMove::End, false, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveSelectionRangeUp, _window, cx| {
            this.move_changes_selection_by(NavMove::Up, true, cx);
        }))
        .on_action(
            cx.listener(|this, _: &MoveSelectionRangeDown, _window, cx| {
                this.move_changes_selection_by(NavMove::Down, true, cx);
            }),
        )
    }

    fn render_changes_filter_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let filter_focus = self.changes_filter_focus.clone();
        let filter_focus_for_click = filter_focus.clone();
        div()
            .id("git-changes-filter-toolbar")
            .flex_shrink_0()
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::border())
            .on_click(move |_event, window, cx| {
                window.focus(&filter_focus_for_click, cx);
                cx.stop_propagation();
            })
            .child(
                filter_row("git-changes-filter-row").child(
                    filter_text_input(
                        "git-changes-filter",
                        filter_focus,
                        self.changes_filter.value.clone(),
                        i18n::text("git.changes_filter"),
                        self.changes_filter.ime_marked_text.clone(),
                        self.changes_filter.selection(),
                        self.changes_filter.cursor,
                    )
                    .entity(cx.entity())
                    .on_key_down(cx.listener(Self::handle_changes_filter_key))
                    .on_pointer_select(cx.listener(Self::handle_changes_filter_pointer)),
                ),
            )
            .into_any_element()
    }

    fn render_section_header(
        &self,
        staged: bool,
        count: usize,
        paths: Vec<String>,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if staged {
            i18n::text("git.staged_changes")
        } else {
            i18n::text("git.changes")
        };
        div()
            .id(if staged {
                "git-section-staged"
            } else {
                "git-section-working"
            })
            .h(px(theme::ROW_HEIGHT))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if staged {
                theme::accent()
            } else {
                theme::text()
            })
            .hover(|style| style.bg(theme::raised()))
            .child(icons::icon(
                if collapsed {
                    icons::IconName::ChevronRight
                } else {
                    icons::IconName::ChevronDown
                },
                13.,
            ))
            .child(SharedString::from(label))
            .child(CountBadge::new(count.to_string()))
            .child(div().flex_1())
            .child(
                Button::new(if staged {
                    "git-unstage-all"
                } else {
                    "git-stage-all"
                })
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .disabled(paths.is_empty())
                .tooltip(if staged {
                    i18n::text("git.unstage_all")
                } else {
                    i18n::text("git.stage_all")
                })
                .icon(
                    icons::icon(
                        if staged {
                            icons::IconName::Minus
                        } else {
                            icons::IconName::Plus
                        },
                        13.,
                    )
                    .text_color(theme::muted_text()),
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    if staged {
                        this.unstage_paths(paths.clone(), cx);
                    } else {
                        this.stage_paths(paths.clone(), cx);
                    }
                    cx.stop_propagation();
                })),
            )
            .on_click(cx.listener(move |this, _event, _window, cx| {
                if staged {
                    this.staged_collapsed = !this.staged_collapsed;
                } else {
                    this.working_collapsed = !this.working_collapsed;
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_change_row(&self, entry: &FileChange, cx: &mut Context<Self>) -> AnyElement {
        let key = ChangeKey::from(entry);
        let selected = self.session.is_selected(&key);
        let staged = entry.staged;
        let path = Path::new(&entry.path);
        let basename = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.path.clone());
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.to_string_lossy().into_owned());

        selectable_row(
            SharedString::from(format!(
                "git-entry-{}-{}",
                if staged { "staged" } else { "working" },
                entry.path
            )),
            selected,
            px(theme::ROW_HEIGHT),
        )
        .pr_2()
        .flex()
        .items_center()
        .gap_2()
        .child(status_glyph(entry.status))
        .child(render_change_name(basename, parent))
        .when_some(render_change_stats(entry), |row, stats| row.child(stats))
        .child(render_change_stage_button(entry, staged, cx))
        .on_click({
            let key = key.clone();
            cx.listener(move |this, event: &ClickEvent, _window, cx| {
                let modifiers = event.modifiers();
                this.select(
                    key.clone(),
                    modifiers.control || modifiers.platform,
                    modifiers.shift,
                    cx,
                );
            })
        })
        .on_mouse_down(MouseButton::Right, {
            let key = key.clone();
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                if !this.session.is_selected(&key) {
                    this.select(key.clone(), false, false, cx);
                }
                this.open_context_menu(event.position, cx);
                cx.stop_propagation();
            })
        })
        .into_any_element()
    }

    fn render_selection_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected_count = self.session.selected_count();
        if selected_count == 0 {
            return div().h(px(0.)).flex_shrink_0().into_any_element();
        }
        let stage_count = self.session.selected_paths(false).len();
        let unstage_count = self.session.selected_paths(true).len();
        let mut toolbar = div()
            .id("git-selection-toolbar")
            .h(px(theme::CONTROL_MD))
            .w_full()
            .flex_shrink_0()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_xs()
                    .text_color(theme::muted_text())
                    .child(SharedString::from(
                        rust_i18n::t!("git.selection_count", count = selected_count).to_string(),
                    )),
            );
        if stage_count > 0 {
            toolbar = toolbar.child(
                Button::new("git-stage-selected-toolbar")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .tooltip(rust_i18n::t!("git.stage_selected", count = stage_count).to_string())
                    .icon(icons::icon(icons::IconName::Plus, 13.).text_color(theme::muted_text()))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.stage_selected(cx);
                    })),
            );
        }
        if unstage_count > 0 {
            toolbar = toolbar.child(
                Button::new("git-unstage-selected-toolbar")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .tooltip(
                        rust_i18n::t!("git.unstage_selected", count = unstage_count).to_string(),
                    )
                    .icon(icons::icon(icons::IconName::Minus, 13.).text_color(theme::muted_text()))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.unstage_selected(cx);
                    })),
            );
        }
        if self.session.can_discard_selection() {
            toolbar = toolbar.child(
                Button::new("git-discard-selected-toolbar")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .tooltip(i18n::text("git.discard_selected"))
                    .icon(icons::icon(icons::IconName::Trash, 13.).text_color(theme::danger()))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.request_discard_selected(cx);
                    })),
            );
        }
        toolbar.into_any_element()
    }

    fn render_discard_confirmation(&self, count: usize, cx: &mut Context<Self>) -> AnyElement {
        Banner::new("git-discard-confirmation")
            .tone(BannerTone::Danger)
            .layout(BannerLayout::Stacked)
            .icon(icons::icon(icons::IconName::CircleX, 14.).text_color(theme::danger()))
            .title(rust_i18n::t!("git.discard_confirm", count = count).to_string())
            .description(i18n::text("git.discard_confirm_detail"))
            .action(
                Button::new("git-discard-cancel")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .label(i18n::text("git.discard_cancel"))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.cancel_discard(cx);
                    })),
            )
            .action(
                Button::new("git-discard-confirm")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Danger)
                    .label(i18n::text("git.discard_confirm_action"))
                    .icon(icons::icon(icons::IconName::Trash, 13.).text_color(theme::canvas()))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.confirm_discard(cx);
                    })),
            )
            .into_any_element()
    }

    fn render_diff_pane(
        &mut self,
        compact: bool,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(entry) = self.selected_entry() else {
            return Hint::new(i18n::text("git.no_selection"))
                .centered()
                .into_any_element();
        };
        let key = ChangeKey::from(entry);
        let staged = entry.staged;
        let path = entry.path.clone();
        let status = entry.status;
        let insertions = entry.insertions;
        let deletions = entry.deletions;

        let header = pane_toolbar()
            .when(compact, |header| {
                header.child(
                    Button::new("git-back-to-changes")
                        .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                        .variant(ButtonVariant::Ghost)
                        .tooltip(i18n::text("git.back_to_changes"))
                        .icon(
                            icons::icon(icons::IconName::ArrowLeft, 14.)
                                .text_color(theme::muted_text()),
                        )
                        .on_click(cx.listener(|this, _event, _window, cx| {
                            this.back_to_changes(cx);
                        })),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(SharedString::from(path.clone())),
            )
            .child(status_glyph(status))
            .child(
                Badge::new(if staged {
                    i18n::text("git.staged")
                } else {
                    i18n::text("git.working")
                })
                .tone(if staged {
                    BadgeTone::Success
                } else {
                    BadgeTone::Neutral
                }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme::muted_text())
                    .child(SharedString::from(format!(
                        "+{} −{}",
                        insertions, deletions
                    ))),
            )
            .child(self.render_wrap_toggle(cx));

        let body = self.render_diff_body(&key, staged, compact, cx);
        let conflict_actions = (status == ChangeStatus::Conflict)
            .then(|| self.render_conflict_actions(compact, path, cx));

        let mut panel = div()
            .id(if compact {
                "git-diff-pane-compact"
            } else {
                "git-diff-pane"
            })
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::canvas())
            .child(header)
            .when_some(conflict_actions, |panel, actions| panel.child(actions));
        panel = self.with_diff_key_handlers(panel, cx);
        // 紧凑模式下左栏提交面板不可见，在此补同一条操作错误（宽布局由左栏 Banner 呈现，避免重复）。
        if compact && let OperationState::Error(message) = &self.session.operation {
            panel = panel.child(pane_operation_error(message.clone().into()));
        }
        panel.child(body).into_any_element()
    }

    /// Diff 头部的带文字折行开关，与状态栏同一 toggle_diff_wrap。
    fn render_wrap_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("git-diff-wrap-toggle")
            .size(ButtonSize::Small)
            .variant(ButtonVariant::Ghost)
            .selected(self.diff_wrap)
            .label(i18n::text("git.wrap"))
            .icon(
                icons::icon(icons::IconName::TextWrap, 13.).text_color(if self.diff_wrap {
                    theme::accent()
                } else {
                    theme::muted_text()
                }),
            )
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.toggle_diff_wrap(cx);
            }))
            .into_any_element()
    }

    /// Diff 面板焦点与滚动键：↑/↓ 单行、Page/HOME/END 翻页与首尾。
    fn with_diff_key_handlers(
        &self,
        panel: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let diff_focus = self.diff_focus.clone();
        panel
            .key_context(GIT_DIFF_CONTEXT)
            .track_focus(&diff_focus)
            .tab_stop(true)
            .focus(|style| style.border_color(theme::focus_ring()))
            .on_click({
                let diff_focus = diff_focus.clone();
                move |_event, window, cx| window.focus(&diff_focus, cx)
            })
            .on_action(cx.listener(|this, _: &MoveDiffUp, _window, cx| {
                this.scroll_diff_by_pixels(-DIFF_ROW_HEIGHT, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveDiffDown, _window, cx| {
                this.scroll_diff_by_pixels(DIFF_ROW_HEIGHT, cx);
            }))
            .on_action(cx.listener(|this, _: &MovePageUp, _window, cx| {
                this.scroll_diff_page(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &MovePageDown, _window, cx| {
                this.scroll_diff_page(1, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveHome, _window, cx| {
                this.scroll_diff_to(false, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveEnd, _window, cx| {
                this.scroll_diff_to(true, cx);
            }))
    }

    /// 按当前 diff 状态渲染面板主体。
    ///
    /// 提示分支提前返回，避免在借用 `self.session.diff` 的同时调用
    /// 需要 `&mut self` 的 diff 行列表渲染。
    fn render_diff_body(
        &mut self,
        key: &ChangeKey,
        staged: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (content_width, line_count) = match &self.session.diff {
            DiffState::Idle => {
                return Hint::new(i18n::text("git.no_selection"))
                    .centered()
                    .into_any_element();
            }
            DiffState::Loading(loading_key) if loading_key == key => {
                return Hint::new(i18n::text("git.loading"))
                    .centered()
                    .into_any_element();
            }
            DiffState::Ready(ready_key, Some(file_diff))
                if ready_key == key && file_diff.binary =>
            {
                return Hint::new(i18n::text("git.binary"))
                    .centered()
                    .into_any_element();
            }
            DiffState::Ready(ready_key, Some(file_diff))
                if ready_key == key && file_diff.lines.is_empty() =>
            {
                return Hint::new(i18n::text("git.no_diff"))
                    .centered()
                    .into_any_element();
            }
            DiffState::Ready(ready_key, Some(file_diff)) if ready_key == key => {
                (diff_content_width(file_diff), file_diff.lines.len())
            }
            DiffState::Ready(ready_key, None) if ready_key == key => {
                return Hint::new(i18n::text("git.no_diff"))
                    .centered()
                    .into_any_element();
            }
            DiffState::Error(error_key, message) if error_key == key => {
                return Hint::new(message.clone()).centered().into_any_element();
            }
            _ => {
                return Hint::new(i18n::text("git.loading"))
                    .centered()
                    .into_any_element();
            }
        };
        self.render_diff_lines(key, staged, content_width, line_count, compact, cx)
    }

    fn render_diff_lines(
        &mut self,
        key: &ChangeKey,
        staged: bool,
        content_width: Pixels,
        line_count: usize,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.diff_wrap {
            return self.render_diff_lines_wrapped(key, staged, compact, cx);
        }
        let key = key.clone();
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .child(
                uniform_list(
                    if compact {
                        "git-diff-scroll-compact"
                    } else {
                        "git-diff-scroll"
                    },
                    line_count,
                    cx.processor(
                        move |this, range: std::ops::Range<usize>, _window, cx| match &this
                            .session
                            .diff
                        {
                            DiffState::Ready(ready_key, Some(file_diff)) if ready_key == &key => {
                                file_diff.lines[range]
                                    .iter()
                                    .map(|line| {
                                        let hunk_action = (line.kind == DiffLineKind::Hunk)
                                            .then_some(line.hunk_index)
                                            .flatten()
                                            .map(|hunk_index| {
                                                this.render_hunk_action(staged, hunk_index, cx)
                                            });
                                        render_diff_line(line, content_width, hunk_action, false)
                                    })
                                    .collect::<Vec<_>>()
                            }
                            _ => Vec::new(),
                        },
                    ),
                )
                .track_scroll(&self.diff_scroll)
                .flex_1()
                .size_full()
                .min_w_0()
                .font_family("Lilex")
                .with_sizing_behavior(ListSizingBehavior::Auto)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained),
            )
            // 常显、加粗的横向滚动条：长行只靠 Shift+滚轮发现不了。
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::horizontal(&self.diff_scroll)
                        .id("git-diff-scrollbar")
                        .mode(ScrollbarMode::Always)
                        .styles(|styles| {
                            styles.thumb(|thumb| thumb.width(px(6.)).bg(theme::accent()))
                        })
                        .viewport_from_layout(),
                ),
            )
            .into_any_element()
    }

    /// 折行模式：不等高行无法用 `uniform_list` 虚拟化，改为普通纵滚容器全量渲染。
    /// ponytail: 万行大 diff 会一次建全部行元素，接受变卡换来最简实现。
    fn render_diff_lines_wrapped(
        &mut self,
        key: &ChangeKey,
        staged: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = match &self.session.diff {
            DiffState::Ready(ready_key, Some(file_diff)) if ready_key == key => file_diff
                .lines
                .iter()
                .map(|line| {
                    let hunk_action = (line.kind == DiffLineKind::Hunk)
                        .then_some(line.hunk_index)
                        .flatten()
                        .map(|hunk_index| self.render_hunk_action(staged, hunk_index, cx));
                    render_diff_line(line, px(0.), hunk_action, true)
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .child(
                scroll_y(&self.diff_wrap_scroll)
                    .id(if compact {
                        "git-diff-wrap-compact"
                    } else {
                        "git-diff-wrap"
                    })
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_y_scroll()
                    .overflow_x_hidden()
                    .font_family("Lilex")
                    .child(div().flex().flex_col().children(rows)),
            )
            .into_any_element()
    }

    fn render_conflict_actions(
        &self,
        compact: bool,
        path: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ours_path = path.clone();
        let theirs_path = path.clone();
        let resolved_path = path;
        Banner::new("git-conflict-actions")
            .tone(BannerTone::Warning)
            .layout(BannerLayout::Inline)
            .compact(compact)
            .icon(icons::icon(icons::IconName::ShieldAlert, 14.).text_color(theme::warning()))
            .title(i18n::text("git.conflict_actions"))
            .action(
                Button::new("git-conflict-ours")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Secondary)
                    .disabled(matches!(self.session.operation, OperationState::Running))
                    .label(i18n::text("git.conflict_use_ours"))
                    .icon(icons::icon(icons::IconName::GitBranch, 13.).text_color(theme::text()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.resolve_conflict(ours_path.clone(), ConflictResolution::Ours, cx);
                        cx.stop_propagation();
                    })),
            )
            .action(
                Button::new("git-conflict-theirs")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Secondary)
                    .disabled(matches!(self.session.operation, OperationState::Running))
                    .label(i18n::text("git.conflict_use_theirs"))
                    .icon(icons::icon(icons::IconName::GitBranch, 13.).text_color(theme::text()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.resolve_conflict(theirs_path.clone(), ConflictResolution::Theirs, cx);
                        cx.stop_propagation();
                    })),
            )
            .action(
                Button::new("git-conflict-resolved")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .disabled(matches!(self.session.operation, OperationState::Running))
                    .label(i18n::text("git.conflict_mark_resolved"))
                    .icon(icons::icon(icons::IconName::Check, 13.).text_color(theme::muted_text()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.resolve_conflict(
                            resolved_path.clone(),
                            ConflictResolution::MarkResolved,
                            cx,
                        );
                        cx.stop_propagation();
                    })),
            )
            .into_any_element()
    }

    fn render_hunk_action(
        &self,
        staged: bool,
        hunk_index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Button::new(SharedString::from(format!(
            "git-{}-hunk-{hunk_index}",
            if staged { "unstage" } else { "stage" }
        )))
        .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
        .variant(ButtonVariant::Ghost)
        .disabled(matches!(self.session.operation, OperationState::Running))
        .tooltip(if staged {
            i18n::text("git.unstage_hunk")
        } else {
            i18n::text("git.stage_hunk")
        })
        .icon(
            icons::icon(
                if staged {
                    icons::IconName::Minus
                } else {
                    icons::IconName::Plus
                },
                12.,
            )
            .text_color(theme::muted_text()),
        )
        .on_click(cx.listener(move |this, _event, _window, cx| {
            this.toggle_hunk(hunk_index, cx);
            cx.stop_propagation();
        }))
        .into_any_element()
    }

    /// 提交信息多行编辑器：加高上限并挂常显纵向滚动条，文本量大时可见。
    fn render_commit_editor(
        &self,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.commit_editor.focus.is_focused(window);
        let focus = self.commit_editor.focus.clone();
        let mut editor = div()
            .id("git-commit-message")
            .min_w_0()
            .w_full()
            .min_h(px(52.))
            .max_h(px(144.))
            .px_3()
            .py_2()
            .relative()
            .overflow_y_scroll()
            .bg(theme::canvas())
            .border_1()
            .border_color(theme::border())
            .rounded(px(theme::RADIUS_SM))
            .text_xs()
            .text_color(theme::text())
            .track_focus(&focus)
            .track_scroll(&self.commit_editor.scroll)
            .tab_stop(true)
            .focus(|style| {
                style
                    .border_color(theme::accent())
                    .shadow(theme::elevation_low())
            })
            .on_click({
                let focus = focus.clone();
                move |_event, window, cx| window.focus(&focus, cx)
            })
            .on_key_down(cx.listener(Self::handle_commit_editor_key));
        editor = editor.child(render_commit_editor_text(&self.commit_editor, focused));
        editor = editor.child(ime_input_canvas(focus, cx.entity()));
        let mut editor_wrap = div().relative().min_w_0().child(editor).child(
            div().absolute().inset_0().child(
                Scrollbar::vertical(&self.commit_editor.scroll)
                    .id("git-commit-scrollbar")
                    .mode(ScrollbarMode::Always)
                    .styles(|styles| styles.thumb(|thumb| thumb.width(px(6.)).bg(theme::accent())))
                    .viewport_from_layout(),
            ),
        );
        editor_wrap = if compact {
            editor_wrap.flex_1()
        } else {
            editor_wrap.w_full()
        };
        editor_wrap.into_any_element()
    }

    fn render_commit_panel(
        &mut self,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editor_wrap = self.render_commit_editor(compact, window, cx);
        let staged_count = self.staged_count();
        let running = matches!(self.session.operation, OperationState::Running);
        let commit_label = rust_i18n::t!("git.commit_files", count = staged_count).to_string();

        let mut commit_button = Button::new("git-commit")
            .size(ButtonSize::Medium)
            .variant(ButtonVariant::Primary)
            .disabled(!self.can_commit())
            .loading(running)
            .icon(icons::icon(icons::IconName::Check, 14.).text_color(theme::canvas()))
            .label(commit_label)
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.commit_changes(cx);
            }));
        if !compact {
            commit_button = commit_button.full_width();
        }
        let blocker = if self.can_commit() {
            None
        } else {
            self.commit_blocker()
        };
        if let Some(hint) = &blocker {
            commit_button = commit_button.tooltip(hint.clone());
        }
        let mut button_column = div()
            .flex()
            .flex_col()
            .gap_1()
            .when(!compact, |column| column.w_full())
            .child(commit_button);
        if let Some(hint) = blocker {
            button_column = button_column.child(
                div()
                    .id("git-commit-blocker")
                    .min_w_0()
                    .text_xs()
                    .text_color(theme::muted_text())
                    .child(SharedString::from(hint)),
            );
        }
        let controls = div()
            .w_full()
            .flex()
            .gap_2()
            .when(compact, |controls| controls.items_end())
            .when(!compact, |controls| controls.flex_col())
            .child(editor_wrap)
            .child(button_column);
        let mut panel = div()
            .id("git-commit-panel")
            .flex_shrink_0()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::border())
            .child(controls);
        if let OperationState::Error(message) = &self.session.operation {
            panel = panel.child(
                Banner::new("git-operation-error")
                    .tone(BannerTone::Danger)
                    .icon(icons::icon(icons::IconName::CircleX, 14.).text_color(theme::danger()))
                    .title(message.clone())
                    .into_any_element(),
            );
        }
        panel
            .on_click(|_event, _window, cx| cx.stop_propagation())
            .into_any_element()
    }
}

fn render_commit_editor_text(editor: &CommitEditor, focused: bool) -> AnyElement {
    if editor.state.value.is_empty() {
        let mut row = div().h(px(18.)).flex().items_center();
        if focused {
            row = row.child(text_caret(px(15.)));
        }
        if editor.state.ime_marked_text.is_empty() {
            row = row.child(
                div()
                    .text_color(theme::faint_text())
                    .child(SharedString::from(i18n::text(
                        "git.commit_message_placeholder",
                    ))),
            );
        } else {
            row = row.child(marked_text_span(editor.state.ime_marked_text.as_str()));
        }
        return row.into_any_element();
    }

    let selection = editor.state.selection();
    let value_len = editor.state.value.len();
    // ponytail: 陈旧 cursor/selection 先钳到文本内字符边界，再按行切分，不 panic。
    let clip = |mut offset: usize| -> usize {
        offset = offset.min(value_len);
        while !editor.state.value.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    };
    let selection = selection.map(|(start, end)| (clip(start), clip(end)));
    let cursor = clip(editor.state.cursor);
    let mut content = div().flex().flex_col();
    let mut line_start = 0;
    for line in editor.state.value.split('\n') {
        let line_end = line_start + line.len();
        let mut row = div().h(px(18.)).flex().items_center();
        if let Some((selection_start, selection_end)) = selection {
            let selected_start = selection_start.clamp(line_start, line_end);
            let selected_end = selection_end.clamp(line_start, line_end);
            row = row
                .child(text_span(&editor.state.value[line_start..selected_start]))
                .when(selected_start < selected_end, |row| {
                    row.child(div().flex_shrink_0().bg(theme::accent_soft()).child(
                        SharedString::from(
                            editor.state.value[selected_start..selected_end].to_string(),
                        ),
                    ))
                })
                .child(text_span(&editor.state.value[selected_end..line_end]));
        } else if (line_start..=line_end).contains(&cursor) {
            row = row.child(text_span(&editor.state.value[line_start..cursor]));
            if focused {
                row = row.child(text_caret(px(15.)));
            }
            if !editor.state.ime_marked_text.is_empty() {
                row = row.child(marked_text_span(editor.state.ime_marked_text.as_str()));
            }
            row = row.child(text_span(&editor.state.value[cursor..line_end]));
        } else {
            row = row.child(text_span(line));
        }
        content = content.child(row);
        line_start = line_end + 1;
    }
    content.into_any_element()
}

const DIFF_GUTTER_WIDTH: f32 = 112.;
const DIFF_CHARACTER_WIDTH: f32 = 12.;
pub(super) const DIFF_ROW_HEIGHT: f32 = 20.;

/// 单等宽字符按 12px 预留宽度，避免为每一行调用文本布局系统。
/// 这个上界覆盖中日韩全角字符；横向滚动范围略宽于实际文本是可接受的。
pub(super) fn diff_content_width(file_diff: &crossh_core::git::FileDiff) -> Pixels {
    let widest_chars = file_diff
        .lines
        .iter()
        .map(|line| line.text.chars().count())
        .max()
        .unwrap_or_default();
    px(DIFF_GUTTER_WIDTH + widest_chars as f32 * DIFF_CHARACTER_WIDTH)
}

pub(super) fn render_diff_line(
    line: &DiffLine,
    content_width: Pixels,
    hunk_action: Option<AnyElement>,
    wrap: bool,
) -> AnyElement {
    let (background, foreground, rail) = match line.kind {
        DiffLineKind::Hunk => (theme::surface(), theme::muted_text(), theme::info()),
        DiffLineKind::Added => (theme::diff_add_bg(), theme::diff_add_fg(), theme::accent()),
        DiffLineKind::Removed => (theme::diff_del_bg(), theme::diff_del_fg(), theme::danger()),
        DiffLineKind::Context => (theme::canvas(), theme::text(), theme::canvas()),
    };
    if wrap {
        return render_diff_line_wrapped(line, background, foreground, rail, hunk_action);
    }
    if line.kind == DiffLineKind::Hunk {
        // Hunk 按钮锚定在固定左槽，宽 diff 横滚时仍可见；无按钮时同宽占位使 @@ 对齐。
        let mut row = div()
            .min_w(content_width)
            .h(px(DIFF_ROW_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .bg(background)
            .child(div().w(px(2.)).flex_shrink_0().bg(rail));
        row = match hunk_action {
            Some(action) => row.child(action),
            None => row.child(hunk_gutter_spacer()),
        };
        return row
            .child(
                div()
                    .px_2()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(foreground)
                    .child(SharedString::from(line.text.clone())),
            )
            .into_any_element();
    }
    let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default();
    div()
        .min_w(content_width)
        .h(px(DIFF_ROW_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .bg(background)
        .child(div().w(px(2.)).flex_shrink_0().bg(rail))
        .child(line_number(number(line.old_ln), foreground))
        .child(line_number(number(line.new_ln), foreground))
        .child(
            div()
                .flex_shrink_0()
                .px_2()
                .whitespace_nowrap()
                .text_sm()
                .text_color(foreground)
                .child(SharedString::from(line.text.clone())),
        )
        .into_any_element()
}

/// 折行模式的单行：高度随换行增长，行号顶对齐；不设最小宽度，无横向滚动。
/// ponytail: 无空格超长行换不断，由容器 `overflow_x_hidden` 裁掉，保证不错位；
/// 可能被裁剪的行在右缘加淡省略号提示（阈值见 `nav::WRAP_CLIP_TOKEN_CHARS`）。
fn render_diff_line_wrapped(
    line: &DiffLine,
    background: gpui::Rgba,
    foreground: gpui::Rgba,
    rail: gpui::Rgba,
    hunk_action: Option<AnyElement>,
) -> AnyElement {
    if line.kind == DiffLineKind::Hunk {
        let mut row = div()
            .min_h(px(DIFF_ROW_HEIGHT))
            .flex()
            .items_start()
            .bg(background)
            .child(div().w(px(2.)).flex_shrink_0().self_stretch().bg(rail));
        row = match hunk_action {
            Some(action) => row.child(action),
            None => row.child(hunk_gutter_spacer()),
        };
        row = row.child(
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .py(px(2.))
                .whitespace_normal()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(foreground)
                .child(SharedString::from(line.text.clone())),
        );
        return row
            .when(wrap_may_clip(&line.text), |row| row.child(wrap_clip_hint()))
            .into_any_element();
    }
    let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default();
    div()
        .min_h(px(DIFF_ROW_HEIGHT))
        .flex()
        .items_start()
        .bg(background)
        .child(div().w(px(2.)).flex_shrink_0().self_stretch().bg(rail))
        .child(line_number(number(line.old_ln), foreground))
        .child(line_number(number(line.new_ln), foreground))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .py(px(2.))
                .whitespace_normal()
                .text_sm()
                .text_color(foreground)
                .child(SharedString::from(line.text.clone())),
        )
        .when(wrap_may_clip(&line.text), |row| row.child(wrap_clip_hint()))
        .into_any_element()
}

/// 无 Hunk 按钮时与按钮同宽的左槽占位。
fn hunk_gutter_spacer() -> Div {
    div().w(px(theme::ICON_BUTTON)).flex_shrink_0()
}

/// 折行模式可能被裁剪的长行右缘省略号：仅提示，不改文本内容。
fn wrap_clip_hint() -> Div {
    div()
        .flex_shrink_0()
        .px_1()
        .py(px(2.))
        .text_xs()
        .text_color(theme::faint_text())
        .child(SharedString::from("…"))
}

fn line_number(text: String, color: gpui::Rgba) -> AnyElement {
    div()
        .w(px(42.))
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .flex()
        .justify_end()
        .bg(theme::sidebar())
        .border_r_1()
        .border_color(theme::border())
        .text_xs()
        .text_color(color)
        .child(SharedString::from(text))
        .into_any_element()
}

fn status_color(status: ChangeStatus) -> gpui::Rgba {
    match status {
        ChangeStatus::Modified => theme::warning(),
        ChangeStatus::Added | ChangeStatus::Renamed => theme::accent(),
        ChangeStatus::Deleted | ChangeStatus::Conflict => theme::danger(),
        ChangeStatus::Untracked => theme::faint_text(),
    }
}

fn status_glyph(status: ChangeStatus) -> AnyElement {
    div()
        .w(px(18.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(status_color(status))
        .child(SharedString::from(status.glyph()))
        .into_any_element()
}

fn render_change_name(basename: String, parent: Option<String>) -> AnyElement {
    div()
        .min_w_0()
        .flex_1()
        .flex()
        .items_baseline()
        .gap_1()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme::text())
                .child(SharedString::from(basename)),
        )
        .when_some(parent, |row, parent| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme::faint_text())
                    .child(SharedString::from(parent)),
            )
        })
        .into_any_element()
}

fn render_change_stats(entry: &FileChange) -> Option<AnyElement> {
    (entry.insertions > 0 || entry.deletions > 0).then(|| {
        div()
            .flex_shrink_0()
            .text_xs()
            .text_color(theme::muted_text())
            .child(SharedString::from(format!(
                "+{} −{}",
                entry.insertions, entry.deletions
            )))
            .into_any_element()
    })
}

fn render_change_stage_button(
    entry: &FileChange,
    staged: bool,
    cx: &mut Context<GitWindow>,
) -> AnyElement {
    Button::new(SharedString::from(format!(
        "git-toggle-stage-{}-{}",
        if staged { "staged" } else { "working" },
        entry.path
    )))
    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
    .variant(ButtonVariant::Ghost)
    .tooltip(if staged {
        i18n::text("git.unstage")
    } else {
        i18n::text("git.stage")
    })
    .icon(
        icons::icon(
            if staged {
                icons::IconName::Minus
            } else {
                icons::IconName::Plus
            },
            13.,
        )
        .text_color(theme::muted_text()),
    )
    .on_click({
        let path = entry.path.clone();
        cx.listener(move |this, _event, _window, cx| {
            if staged {
                this.unstage_paths(vec![path.clone()], cx);
            } else {
                this.stage_paths(vec![path.clone()], cx);
            }
            cx.stop_propagation();
        })
    })
    .into_any_element()
}
