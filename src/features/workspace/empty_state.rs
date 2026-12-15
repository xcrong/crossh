//! 空工作区的快速启动入口：打开项目与继续最近项目。

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, transparent_black,
};

use crate::features::workspace::projection::project_display_name;
use crate::features::workspace::shell::AppShell;
use crossh_core::i18n;
use crossh_session::workspace::ProjectSnapshot;
use crossh_ui::{icons, theme};
use crossh_ui_component::{Button, ButtonSize, ButtonVariant, CountBadge};

const CONTINUE_ENTRY_LIMIT: usize = 8;
const COMPACT_LAYOUT_BREAKPOINT: f32 = 520.;

// 与状态栏/面板同一 cfg 口径：macOS 用 ⌘，其余平台用 Win（cmd 绑定即平台键）。
#[cfg(target_os = "macos")]
const OPEN_PROJECT_HINT: &str = "⌘O";
#[cfg(not(target_os = "macos"))]
const OPEN_PROJECT_HINT: &str = "Win+O";
#[cfg(target_os = "macos")]
const COMMAND_PALETTE_HINT: &str = "⌘K";
#[cfg(not(target_os = "macos"))]
const COMMAND_PALETTE_HINT: &str = "Win+K";

fn visible_entry_count(total: usize, show_all: bool) -> usize {
    if show_all {
        total
    } else {
        total.min(CONTINUE_ENTRY_LIMIT)
    }
}

fn uses_compact_layout(available_width: gpui::Pixels) -> bool {
    available_width.as_f32() < COMPACT_LAYOUT_BREAKPOINT
}

fn top_padding(compact: bool) -> gpui::Pixels {
    px(if compact { 16. } else { 32. })
}

pub(crate) fn render(
    shell: &AppShell,
    available_width: gpui::Pixels,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let compact = uses_compact_layout(available_width);
    let visible = visible_entry_count(
        shell.workspace.snapshot.projects.len(),
        shell.empty_state_show_all,
    );
    let projects = shell
        .workspace
        .snapshot
        .projects
        .iter()
        .take(visible)
        .collect::<Vec<_>>();

    let mut panel = div()
        .w_full()
        .max_w(px(560.))
        .flex()
        .flex_col()
        .items_start();
    panel = if compact { panel.px_4() } else { panel.px_6() };
    panel = panel
        .child(render_hero())
        .child(render_actions(compact, cx))
        .child(
            div()
                .mt_3()
                .text_xs()
                .text_color(theme::faint_text())
                .child(SharedString::from(
                    rust_i18n::t!(
                        "empty_state.hint",
                        open = OPEN_PROJECT_HINT,
                        palette = COMMAND_PALETTE_HINT
                    )
                    .to_string(),
                )),
        );

    if let Some(list) = render_recent_projects(shell, &projects, compact, cx) {
        panel = panel.child(list);
    }

    let root = div()
        .id("empty-state")
        .size_full()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(top_padding(compact))
        .pb_4()
        .overflow_y_scroll();
    root.child(panel).into_any_element()
}

/// 主 CTA 行：紧凑时纵列满宽，标准时横排。
fn render_actions(compact: bool, cx: &mut Context<AppShell>) -> AnyElement {
    let mut open_project = Button::new("empty-open-folder")
        .size(ButtonSize::Large)
        .variant(ButtonVariant::Primary)
        .icon(icons::icon(icons::IconName::FolderOpen, 15.).text_color(theme::canvas()))
        .label(i18n::text("project.open_folder"))
        .on_click(cx.listener(|this, _ev, _window, cx| {
            this.choose_project_directory(cx);
        }));
    // 次级入口复用 new_tab：无项目时其内部回退为当前目录开项目，不在此重复目录逻辑。
    let mut new_terminal = Button::new("empty-new-terminal")
        .size(ButtonSize::Large)
        .variant(ButtonVariant::Secondary)
        .icon(icons::icon(icons::IconName::Terminal, 15.))
        .label(i18n::text("empty_state.new_terminal_here"))
        .on_click(cx.listener(|this, _ev, _window, cx| {
            this.new_tab(cx);
        }));
    if compact {
        open_project = open_project.full_width();
        new_terminal = new_terminal.full_width();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(open_project)
            .child(new_terminal)
            .into_any_element()
    } else {
        div()
            .w_full()
            .flex()
            .flex_row()
            .gap_2()
            .child(open_project)
            .child(new_terminal)
            .into_any_element()
    }
}

/// 最近项目列表；零项目时返回 `None`（hero CTA 已足够，不叠「暂无项目」）。
fn render_recent_projects(
    shell: &AppShell,
    projects: &[&ProjectSnapshot],
    compact: bool,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    let recent_total = shell.workspace.snapshot.projects.len();
    if recent_total == 0 {
        return None;
    }
    let mut list = div().w_full().flex().flex_col().gap_1().child(
        div()
            .mb_2()
            .px_1()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::muted_text())
                    .child(SharedString::from(i18n::text(
                        "empty_state.recent_projects",
                    ))),
            )
            .child(CountBadge::new(recent_total.to_string())),
    );
    list = if compact { list.mt_4() } else { list.mt_6() };
    for (row_index, project) in projects.iter().enumerate() {
        list = list.child(render_continue_entry(row_index, project, cx));
    }
    if !shell.empty_state_show_all && recent_total > CONTINUE_ENTRY_LIMIT {
        list = list.child(
            Button::new("empty-state-show-all")
                .variant(ButtonVariant::Ghost)
                .full_width()
                .label(rust_i18n::t!("empty_state.show_all", count = recent_total).to_string())
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.empty_state_show_all = true;
                    cx.notify();
                })),
        );
    }
    Some(list.into_any_element())
}

/// 品牌 + 标题 + 描述：hero logo 用 accent_soft 平铺色块，不引入新插画依赖。
fn render_hero() -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .child(
            div()
                .w(px(52.))
                .h(px(52.))
                .mb_4()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_LG))
                .bg(theme::accent_soft())
                .child(icons::logo(34.)),
        )
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(SharedString::from(i18n::text("empty_state.title"))),
        )
        .child(
            div()
                .max_w(px(420.))
                .mt_2()
                .mb_6()
                .text_sm()
                .text_color(theme::muted_text())
                .child(SharedString::from(i18n::text("empty_state.description"))),
        )
}

fn render_continue_entry(
    row_index: usize,
    project: &ProjectSnapshot,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    // 显示名唯一入口：见 `projection::project_display_name`，不留内联 fallback。
    let label = project_display_name(project);
    let detail = project.root.to_string_lossy().into_owned();
    let project_id = project.id;
    let icon = icons::IconName::FolderOpen;
    let available = project.available;

    div()
        .id(("empty-continue-entry", row_index))
        .w_full()
        .h(px(46.))
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        // 常驻透明边框占位，hover 时只换色不抖动，配 surface 底。
        .border_1()
        .border_color(transparent_black())
        .hover(|style| style.bg(theme::surface()).border_color(theme::border()))
        .child(
            div()
                .w(px(30.))
                .h(px(30.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::accent_soft())
                .child(icons::icon(icon, 14.).text_color(if available {
                    theme::accent()
                } else {
                    theme::danger()
                })),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(theme::text())
                        .child(SharedString::from(label)),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme::faint_text())
                        .child(SharedString::from(detail)),
                ),
        )
        .child(icons::icon(icons::IconName::ChevronRight, 14.).text_color(theme::faint_text()))
        .on_click(cx.listener(move |this, _ev, _window, cx| {
            this.open_project_entry(project_id, cx);
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_state_layout_and_entry_cap_share_one_regression() {
        // 合并 2 个空态单测为 1：上限 + 紧凑布局，只留核心回归。
        assert_eq!(visible_entry_count(0, false), 0);
        assert_eq!(visible_entry_count(3, false), 3);
        assert_eq!(visible_entry_count(10, false), CONTINUE_ENTRY_LIMIT);
        assert_eq!(visible_entry_count(10, true), 10);
        assert!(uses_compact_layout(px(COMPACT_LAYOUT_BREAKPOINT - 1.)));
        assert!(!uses_compact_layout(px(COMPACT_LAYOUT_BREAKPOINT)));
        assert_eq!(top_padding(true), px(16.));
        assert_eq!(top_padding(false), px(32.));
    }
}
