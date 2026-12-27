//! Inbox 悬浮层：跨 tab 聚合程序状态，按需拉全量并标记 `stale`。
//!
//! 聚合行来自快照（`inbox_entries`），全量记录经 `ProgramRecordsGet` 按需拉取；
//! 拉取 revision 与当前快照 revision 不一致时行标 `stale`，且不展示过期详情。

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use crossh_core::i18n;
use crossh_session::workspace::PaneId;
use crossh_terminal::{ProgramState, ProgramStatus};
use crossh_ui::{icons, theme};
use crossh_ui_component::{Button, ButtonSize, ButtonVariant, CountBadge, scroll_y};

use crate::features::workspace::inbox::{self, InboxEntry, InboxFetch};
use crate::features::workspace::shell::AppShell;
use crate::features::workspace::status::program_state_label;

impl AppShell {
    pub(crate) fn toggle_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox_visible {
            self.close_inbox(cx);
        } else {
            self.open_inbox(window, cx);
        }
    }

    pub(crate) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox_visible {
            return;
        }
        self.inbox_visible = true;
        // 根焦点接管按键，Esc 关闭且不把字符漏进背后的终端。
        self.shell_focus.focus(window, cx);
        self.refresh_inbox(cx);
        cx.notify();
    }

    pub(crate) fn close_inbox(&mut self, cx: &mut Context<Self>) {
        if !self.inbox_visible {
            return;
        }
        self.inbox_visible = false;
        self.inbox_task = None;
        self.refocus_active_terminal(cx);
        cx.notify();
    }

    /// 打开/刷新 Inbox：经当前工作区的连接逐 pane 拉全量，携带当前快照 revision。
    pub(crate) fn refresh_inbox(&mut self, cx: &mut Context<Self>) {
        if !self.workspace.is_connected() {
            return;
        }
        let Some(connection) = self.active_connection() else {
            return;
        };
        let revision = self.workspace.snapshot.revision;
        let pane_ids: Vec<u64> = self
            .workspace
            .snapshot
            .projects
            .iter()
            .flat_map(|project| project.tabs.iter())
            .flat_map(|tab| tab.layout.leaves())
            .filter(|pane| pane.program_status.is_some())
            .map(|pane| pane.id.0)
            .collect();
        if pane_ids.is_empty() {
            return;
        }
        let target_key = self.active_workspace_key();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        crate::app::bootstrap::runtime().spawn(async move {
            let mut results = Vec::with_capacity(pane_ids.len());
            for pane_id in pane_ids {
                if let Ok(reply) = connection
                    .program_records_get(pane_id, Some(revision))
                    .await
                {
                    results.push(reply);
                }
            }
            let _ = tx.send(results);
        });
        let task = cx.spawn(async move |weak, cx| {
            let Some(results) = rx.recv().await else {
                return;
            };
            let _ = weak.update(cx, |this, cx| {
                if this.active_workspace_key() != target_key {
                    return;
                }
                for reply in results {
                    this.workspace.inbox_fetched.insert(
                        PaneId(reply.pane_id),
                        InboxFetch {
                            revision: reply.revision,
                            records: reply.records,
                        },
                    );
                }
                cx.notify();
            });
        });
        self.inbox_task = Some(task);
    }

    fn open_inbox_entry(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        self.close_inbox(cx);
        self.reveal_pane(pane_id, cx);
    }
}

/// 侧栏标题栏入口：有未读程序状态时打提醒点。
pub(crate) fn render_inbox_button(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let unread = inbox::has_unread_entries(&shell.workspace.snapshot);
    let active = shell.inbox_visible;
    div()
        .relative()
        .child(
            Button::new("inbox-toggle")
                .size(ButtonSize::Icon(px(26.)))
                .variant(ButtonVariant::Ghost)
                .selected(active)
                .icon(
                    icons::icon(icons::IconName::Mailbox, 15.).text_color(if active {
                        theme::accent()
                    } else {
                        theme::muted_text()
                    }),
                )
                .tooltip(i18n::text("inbox.title"))
                .on_click(cx.listener(|this, _ev, window, cx| {
                    this.toggle_inbox(window, cx);
                })),
        )
        .when(unread, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .right(px(4.))
                    .size(px(7.))
                    .rounded_full()
                    .bg(theme::accent())
                    .border_1()
                    .border_color(theme::sidebar()),
            )
        })
        .into_any_element()
}

/// 收起侧栏的 rail 入口：与展开态同一开关。
pub(crate) fn render_rail_inbox_button(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let unread = inbox::has_unread_entries(&shell.workspace.snapshot);
    let active = shell.inbox_visible;
    div()
        .relative()
        .mb_1()
        .child(
            Button::new("rail-inbox-toggle")
                .size(ButtonSize::Icon(px(30.)))
                .variant(ButtonVariant::Ghost)
                .selected(active)
                .icon(
                    icons::icon(icons::IconName::Mailbox, 15.).text_color(if active {
                        theme::accent()
                    } else {
                        theme::muted_text()
                    }),
                )
                .tooltip(i18n::text("inbox.title"))
                .on_click(cx.listener(|this, _ev, window, cx| {
                    this.toggle_inbox(window, cx);
                })),
        )
        .when(unread, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .size(px(7.))
                    .rounded_full()
                    .bg(theme::accent())
                    .border_1()
                    .border_color(theme::sidebar()),
            )
        })
        .into_any_element()
}

pub(crate) fn render_inbox(
    shell: &AppShell,
    window: &Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let snapshot = &shell.workspace.snapshot;
    let entries = inbox::inbox_entries(snapshot);
    let revision = snapshot.revision;
    let viewport = window.viewport_size();
    let top = (viewport.height.as_f32() * 0.10).clamp(16., 120.);
    let list = render_inbox_list(&entries, shell, revision, cx);
    let header = render_inbox_header(entries.len(), cx);

    let max_height = (viewport.height.as_f32() * 0.75).max(160.);
    div()
        .id("inbox-scrim")
        .absolute()
        .inset_0()
        .flex()
        .items_start()
        .justify_center()
        .pt(px(top))
        .bg(theme::scrim())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _ev, _window, cx| {
                this.close_inbox(cx);
            }),
        )
        .child(
            div()
                .id("inbox-card")
                .w(px(560.))
                .max_w(px((viewport.width.as_f32() * 0.9).max(240.)))
                .max_h(px(max_height))
                .flex()
                .flex_col()
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border_strong())
                .rounded(px(theme::RADIUS_LG))
                .shadow(theme::elevation_high())
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _ev, _window, cx| {
                        cx.stop_propagation();
                    }),
                )
                .child(header)
                .child(div().h(px(1.)).w_full().flex_shrink_0().bg(theme::border()))
                .child(list),
        )
        .into_any_element()
}

fn render_inbox_header(count: usize, cx: &mut Context<AppShell>) -> AnyElement {
    div()
        .flex_shrink_0()
        .px_4()
        .py_3()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icons::icon(icons::IconName::Mailbox, 15.).text_color(theme::info()))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(SharedString::from(i18n::text("inbox.title"))),
                )
                .child(CountBadge::new(count.to_string())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new("inbox-refresh")
                        .size(ButtonSize::Icon(px(26.)))
                        .variant(ButtonVariant::Ghost)
                        .icon(
                            icons::icon(icons::IconName::RefreshCw, 14.)
                                .text_color(theme::muted_text()),
                        )
                        .tooltip(i18n::text("inbox.refresh"))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.refresh_inbox(cx);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("inbox-close")
                        .size(ButtonSize::Icon(px(26.)))
                        .variant(ButtonVariant::Ghost)
                        .icon(icons::icon(icons::IconName::X, 14.).text_color(theme::muted_text()))
                        .tooltip(i18n::text("context_menu.close"))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.close_inbox(cx);
                        })),
                ),
        )
        .into_any_element()
}

fn render_inbox_list(
    entries: &[InboxEntry],
    shell: &AppShell,
    revision: u64,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let mut list = scroll_y(&shell.inbox_scroll)
        .id("inbox-list")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap_1()
        .p_3();
    if entries.is_empty() {
        return list
            .child(
                div()
                    .py_8()
                    .flex()
                    .justify_center()
                    .text_sm()
                    .text_color(theme::muted_text())
                    .child(SharedString::from(i18n::text("inbox.empty"))),
            )
            .into_any_element();
    }
    let blocked: Vec<&InboxEntry> = entries
        .iter()
        .filter(|entry| entry.status.state == ProgramState::Blocked)
        .collect();
    if !blocked.is_empty() {
        list = list.child(render_section_header(i18n::text("inbox.blocked_group")));
        for entry in blocked {
            list = list.child(render_entry_row(entry, shell, revision, cx));
        }
    }
    for entry in entries
        .iter()
        .filter(|entry| entry.status.state != ProgramState::Blocked)
    {
        list = list.child(render_entry_row(entry, shell, revision, cx));
    }
    list.into_any_element()
}

fn render_section_header(label: String) -> AnyElement {
    div()
        .px_2()
        .pt_2()
        .pb_1()
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme::warning())
        .child(SharedString::from(label))
        .into_any_element()
}

fn render_entry_row(
    entry: &InboxEntry,
    shell: &AppShell,
    revision: u64,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let fetch = shell.workspace.inbox_fetched.get(&entry.pane_id);
    let stale = fetch.is_some_and(|fetch| inbox::is_stale(fetch.revision, revision));
    let fresh_fetch = fetch.filter(|_| !stale);
    let dot = program_status_color(&entry.status);
    let msg = entry.status.msg.clone().unwrap_or_default();
    let mut summary = entry.tab_title.clone();
    if let Some(app) = entry
        .status
        .app
        .as_deref()
        .filter(|app| !app.trim().is_empty())
    {
        summary.push_str(" · ");
        summary.push_str(app.trim());
    }
    summary.push_str(" · ");
    summary.push_str(&program_state_label(entry.status.state));
    let pane_id = entry.pane_id;
    let details: Vec<String> = fresh_fetch.map(fetch_detail_lines).unwrap_or_default();

    div()
        .id(("inbox-row", pane_id.0))
        .flex()
        .flex_col()
        .gap_1()
        .px_2()
        .py_2()
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .hover(|style| style.bg(theme::raised()))
        .on_click(cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.open_inbox_entry(pane_id, cx);
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(dot))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme::text())
                        .child(SharedString::from(summary)),
                )
                .when(entry.has_unread, |el| {
                    el.child(
                        div()
                            .size(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(theme::accent()),
                    )
                })
                .when(stale, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::warning())
                            .child(SharedString::from(i18n::text("inbox.stale"))),
                    )
                }),
        )
        .when(!msg.trim().is_empty(), |el| {
            el.child(
                div()
                    .pl(px(15.))
                    .text_xs()
                    .text_color(theme::muted_text())
                    .child(SharedString::from(msg)),
            )
        })
        .when(!stale && !details.is_empty(), |el| {
            el.child(
                div()
                    .pl(px(15.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(details.into_iter().map(|line| {
                        div()
                            .text_xs()
                            .text_color(theme::faint_text())
                            .child(SharedString::from(line))
                    })),
            )
        })
        .into_any_element()
}

fn program_status_color(status: &ProgramStatus) -> gpui::Rgba {
    match status.state {
        ProgramState::Working => theme::accent(),
        ProgramState::Blocked => theme::warning(),
        ProgramState::Done => theme::diff_add_fg(),
        ProgramState::Error => theme::danger(),
        ProgramState::Idle => theme::faint_text(),
    }
}

/// 全量记录详情（仅新鲜时展示；多条记录时给聚合行补充明细）。
fn fetch_detail_lines(fetch: &InboxFetch) -> Vec<String> {
    if fetch.records.len() <= 1 {
        return Vec::new();
    }
    fetch
        .records
        .iter()
        .filter(|record| record.state != ProgramState::Idle)
        .map(|record| {
            let mut line = program_state_label(record.state);
            if let Some(title) = record.title.as_deref().filter(|s| !s.trim().is_empty()) {
                line.push_str(" · ");
                line.push_str(title.trim());
            }
            if let Some(msg) = record.msg.as_deref().filter(|s| !s.trim().is_empty()) {
                line.push_str(": ");
                line.push_str(msg);
            }
            line
        })
        .collect()
}
