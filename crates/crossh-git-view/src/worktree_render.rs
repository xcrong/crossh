//! Git Worktree 页面渲染。

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ListSizingBehavior,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px, uniform_list,
};

use crossh_core::git_worktree::WorktreeSummary;
use crossh_core::i18n;
use crossh_ui::{icons, theme};
use crossh_ui_component::{
    Badge, BadgeTone, Banner, BannerTone, Button, ButtonSize, ButtonVariant, ListStatus,
    PaneToolbar, TextInput, labeled_field, list_pane, list_state_body_preserving_stale,
    pane_operation_error, selectable_row,
};

use super::nav::NavMove;
use super::session::OperationState;
use super::window::{GitWindow, PendingWorktreeRemove};
use super::worktree::WorktreeListState;
use super::{
    GIT_WORKTREE_CONTEXT, MoveEnd, MoveHome, MovePageDown, MovePageUp, MoveWorktreeDown,
    MoveWorktreeUp, OpenSelectedWorktree,
};

impl GitWindow {
    pub(super) fn render_worktree_list(
        &mut self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.worktree_focus.clone();
        let list_state = match &self.session.worktree.list_state {
            WorktreeListState::Idle | WorktreeListState::Loading => {
                ListStatus::Loading(i18n::text("git.loading").into())
            }
            WorktreeListState::Error(error) => ListStatus::Error(error.clone().into()),
            WorktreeListState::Ready if self.session.worktree.entries.is_empty() => {
                ListStatus::Empty(i18n::text("git.worktrees_empty").into())
            }
            WorktreeListState::Ready => ListStatus::Ready,
        };
        let has_stale_rows = !self.session.worktree.entries.is_empty();
        let body = list_state_body_preserving_stale(list_state, has_stale_rows, || {
            let entries = self.session.worktree.entries.clone();
            let count = entries.len();
            uniform_list(
                if compact {
                    "git-worktrees-compact"
                } else {
                    "git-worktrees"
                },
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    entries[range]
                        .iter()
                        .map(|entry| this.render_worktree_row(entry, compact, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.worktree_scroll)
            .flex_1()
            .min_h_0()
            .with_sizing_behavior(ListSizingBehavior::Auto)
            .into_any_element()
        });

        let mut pane = list_pane(
            if compact {
                "git-worktrees-compact"
            } else {
                "git-worktrees-pane"
            },
            focus,
            GIT_WORKTREE_CONTEXT,
        )
        .on_action(cx.listener(|this, _: &MoveWorktreeUp, _window, cx| {
            this.move_worktree_selection(-1, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveWorktreeDown, _window, cx| {
            this.move_worktree_selection(1, cx);
        }))
        .on_action(cx.listener(|this, _: &MovePageUp, _window, cx| {
            this.move_worktree_selection_by(NavMove::PageUp, cx);
        }))
        .on_action(cx.listener(|this, _: &MovePageDown, _window, cx| {
            this.move_worktree_selection_by(NavMove::PageDown, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveHome, _window, cx| {
            this.move_worktree_selection_by(NavMove::Home, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveEnd, _window, cx| {
            this.move_worktree_selection_by(NavMove::End, cx);
        }))
        .on_action(cx.listener(|this, _: &OpenSelectedWorktree, _window, cx| {
            this.open_selected_worktree(cx);
        }))
        .child(self.render_worktree_toolbar(cx));
        if self.worktree_add_open {
            pane = pane.child(self.render_worktree_add_form(cx));
        }
        if let Some(pending) = self.pending_worktree_remove.clone() {
            pane = pane.child(self.render_worktree_remove_confirmation(&pending, cx));
        }
        if let OperationState::Error(message) = &self.session.operation {
            pane = pane.child(pane_operation_error(message.clone().into()));
        }
        pane.child(body).into_any_element()
    }

    fn render_worktree_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.session.operation, OperationState::Running);
        PaneToolbar::new(i18n::text("git.worktrees"), icons::IconName::Folder)
            .child(
                Button::new("git-worktrees-add")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .disabled(running)
                    .tooltip(i18n::text("git.worktrees_add"))
                    .icon(icons::icon(icons::IconName::Plus, 13.).text_color(theme::muted_text()))
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.open_worktree_add(window, cx);
                    })),
            )
            .child(
                Button::new("git-worktrees-prune")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Secondary)
                    .disabled(running)
                    .label(i18n::text("git.worktrees_prune"))
                    .icon(icons::icon(icons::IconName::Trash, 13.).text_color(theme::text()))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.prune_worktrees(cx);
                    })),
            )
            .child(
                Button::new("git-worktrees-refresh")
                    .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                    .variant(ButtonVariant::Ghost)
                    .loading(self.session.worktree.list_state.is_loading())
                    .tooltip(i18n::text("git.refresh"))
                    .icon(
                        icons::icon(icons::IconName::RefreshCw, 13.)
                            .text_color(theme::muted_text()),
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.refresh_worktrees(true, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_worktree_add_form(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::surface())
            .child(labeled_field(
                "git-worktree-add-path-row",
                i18n::text("git.worktrees_path"),
                self.worktree_add_path_focus.clone(),
                TextInput::new(
                    "git-worktree-add-path",
                    self.worktree_add_path_focus.clone(),
                )
                .value(self.worktree_add_path.value.clone())
                .placeholder(i18n::text("git.worktrees_path_placeholder"))
                .ime_marked_text(self.worktree_add_path.ime_marked_text.clone())
                .selection(self.worktree_add_path.selection())
                .cursor(self.worktree_add_path.cursor)
                .bg(theme::canvas())
                .focus_visible_accent()
                .flex_1()
                .entity(cx.entity())
                .on_key_down(cx.listener(Self::handle_worktree_add_path_key))
                .on_pointer_select(cx.listener(Self::handle_worktree_add_path_pointer)),
            ))
            .child(labeled_field(
                "git-worktree-add-branch-row",
                i18n::text("git.worktrees_branch"),
                self.worktree_add_branch_focus.clone(),
                TextInput::new(
                    "git-worktree-add-branch",
                    self.worktree_add_branch_focus.clone(),
                )
                .value(self.worktree_add_branch.value.clone())
                .placeholder(i18n::text("git.worktrees_branch_placeholder"))
                .ime_marked_text(self.worktree_add_branch.ime_marked_text.clone())
                .selection(self.worktree_add_branch.selection())
                .cursor(self.worktree_add_branch.cursor)
                .bg(theme::canvas())
                .focus_visible_accent()
                .flex_1()
                .entity(cx.entity())
                .on_key_down(cx.listener(Self::handle_worktree_add_branch_key))
                .on_pointer_select(cx.listener(Self::handle_worktree_add_branch_pointer)),
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("git-worktree-add-cancel")
                            .size(ButtonSize::Small)
                            .variant(ButtonVariant::Ghost)
                            .label(i18n::text("git.worktrees_cancel"))
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.close_worktree_add(cx);
                            })),
                    )
                    .child(
                        Button::new("git-worktree-add-confirm")
                            .size(ButtonSize::Small)
                            .variant(ButtonVariant::Secondary)
                            .disabled(!self.can_submit_worktree_add())
                            .label(i18n::text("git.worktrees_add"))
                            .icon(icons::icon(icons::IconName::Plus, 13.).text_color(theme::text()))
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.submit_worktree_add(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_worktree_remove_confirmation(
        &self,
        pending: &PendingWorktreeRemove,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let force = pending.dirty;
        let title = if pending.dirty {
            format!(
                "{}: {}",
                i18n::text("git.worktrees_remove_dirty_confirm"),
                pending.path
            )
        } else {
            format!(
                "{}: {}",
                i18n::text("git.worktrees_remove_confirm"),
                pending.path
            )
        };
        Banner::new("git-worktree-remove-confirmation")
            .tone(BannerTone::Danger)
            .icon(icons::icon(icons::IconName::Trash, 14.).text_color(theme::danger()))
            .title(title)
            .action(
                Button::new("git-worktree-remove-cancel")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .label(i18n::text("git.worktrees_cancel"))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.cancel_remove_worktree(cx);
                    })),
            )
            .action(
                Button::new("git-worktree-remove-confirm")
                    .size(ButtonSize::Small)
                    .variant(ButtonVariant::Danger)
                    .label(if force {
                        i18n::text("git.worktrees_force_remove")
                    } else {
                        i18n::text("git.worktrees_remove")
                    })
                    .icon(icons::icon(icons::IconName::Trash, 13.).text_color(theme::canvas()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.confirm_remove_worktree(force, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_worktree_row(
        &self,
        entry: &WorktreeSummary,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.session.worktree.selected.as_deref() == Some(entry.path.as_str());
        let path = entry.path.clone();
        selectable_row(
            SharedString::from(format!("git-worktree-{}", entry.path)),
            selected,
            if compact { px(106.) } else { px(78.) },
        )
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(self.render_worktree_top_line(entry, cx))
        .child(self.render_worktree_detail_line(entry, cx))
        .on_click(cx.listener(move |this, _event, _window, cx| {
            this.select_worktree(path.clone(), cx);
        }))
        .into_any_element()
    }

    fn render_worktree_top_line(
        &self,
        entry: &WorktreeSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open_path = entry.path.clone();
        let mut line = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(SharedString::from(entry.path.clone())),
            )
            .child(
                Button::new(SharedString::from(format!(
                    "git-worktree-open-{}",
                    entry.path
                )))
                .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                .variant(ButtonVariant::Ghost)
                .tooltip(i18n::text("git.worktrees_open"))
                .icon(
                    icons::icon(icons::IconName::ExternalLink, 13.).text_color(theme::muted_text()),
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.open_worktree(open_path.clone(), cx);
                    cx.stop_propagation();
                })),
            );
        if entry.is_main {
            line =
                line.child(Badge::new(i18n::text("git.worktrees_main")).tone(BadgeTone::Success));
        }
        if entry.locked {
            line = line.child(Badge::new(i18n::text("git.worktrees_locked")).tone(BadgeTone::Info));
        }
        if entry.prunable {
            line = line
                .child(Badge::new(i18n::text("git.worktrees_prunable")).tone(BadgeTone::Warning));
        }
        if entry.bare {
            line = line.child(Badge::new(i18n::text("git.worktrees_bare")).tone(BadgeTone::Info));
        }
        line.into_any_element()
    }

    fn render_worktree_detail_line(
        &self,
        entry: &WorktreeSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let running = matches!(self.session.operation, OperationState::Running);
        let remove_path = entry.path.clone();
        let lock_path = entry.path.clone();
        let unlock_path = entry.path.clone();
        let subtitle = match (&entry.branch, entry.detached) {
            (Some(branch), _) => branch.clone(),
            (None, true) => format!("detached {}", entry.head.get(..7).unwrap_or(&entry.head)),
            (None, false) => entry.head.get(..7).unwrap_or(&entry.head).to_string(),
        };
        let mut line = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(theme::faint_text())
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(SharedString::from(subtitle)),
            );
        if entry.locked {
            line = line.child(
                Button::new(SharedString::from(format!(
                    "git-worktree-unlock-{}",
                    entry.path
                )))
                .size(ButtonSize::Small)
                .variant(ButtonVariant::Secondary)
                .disabled(running)
                .label(i18n::text("git.worktrees_unlock"))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.unlock_worktree(unlock_path.clone(), cx);
                    cx.stop_propagation();
                })),
            );
        } else if !entry.is_main {
            line = line.child(
                Button::new(SharedString::from(format!(
                    "git-worktree-lock-{}",
                    entry.path
                )))
                .size(ButtonSize::Small)
                .variant(ButtonVariant::Secondary)
                .disabled(running)
                .label(i18n::text("git.worktrees_lock"))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.lock_worktree(lock_path.clone(), cx);
                    cx.stop_propagation();
                })),
            );
        }
        if !entry.is_main {
            line = line.child(
                Button::new(SharedString::from(format!(
                    "git-worktree-remove-{}",
                    entry.path
                )))
                .size(ButtonSize::Small)
                .variant(ButtonVariant::Danger)
                .disabled(running)
                .label(i18n::text("git.worktrees_remove"))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.request_remove_worktree(remove_path.clone(), cx);
                    cx.stop_propagation();
                })),
            );
        }
        line.into_any_element()
    }
}
