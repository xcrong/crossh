use gpui::{App, IntoElement, ParentElement, RenderOnce, SharedString, Styled};

use crate::badge::BadgeTone;
use crate::layout::h_flex;
use crate::theme;

/// A compact text-only metric for status bars and other dense chrome.
#[derive(IntoElement)]
pub struct StatusMetric {
    label: SharedString,
    tone: BadgeTone,
}

impl StatusMetric {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            tone: BadgeTone::default(),
        }
    }

    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for StatusMetric {
    fn render(self, _window: &mut gpui::Window, _cx: &mut App) -> impl IntoElement {
        let foreground = match self.tone.canonical() {
            BadgeTone::Neutral => theme::muted_text(),
            BadgeTone::Accent => theme::accent(),
            BadgeTone::Info => theme::info(),
            BadgeTone::Warning => theme::warning(),
            BadgeTone::Danger => theme::danger(),
            BadgeTone::Success => unreachable!("canonical() maps Success to Accent"),
        };
        h_flex()
            .flex_shrink_0()
            .text_xs()
            .text_color(foreground)
            .child(self.label)
    }
}

/// Git 工作区状态计数的唯一渲染入口（ahead/behind/staged/modified/untracked/conflicts）。
/// 调用方保留分支名/commit/i18n clean 文案，只把计数映射收敛到这里，避免两处 `StatusMetric` 逐行重复。
pub fn git_status_metrics(
    ahead: usize,
    behind: usize,
    staged: usize,
    modified: usize,
    untracked: usize,
    conflicts: usize,
    clean_label: Option<impl Into<SharedString>>,
) -> Vec<StatusMetric> {
    let mut metrics = Vec::new();
    if ahead > 0 {
        metrics.push(StatusMetric::new(format!("↑{ahead}")).tone(BadgeTone::Info));
    }
    if behind > 0 {
        metrics.push(StatusMetric::new(format!("↓{behind}")).tone(BadgeTone::Info));
    }
    if staged > 0 {
        metrics.push(StatusMetric::new(format!("+{staged}")).tone(BadgeTone::Accent));
    }
    if modified > 0 {
        metrics.push(StatusMetric::new(format!("~{modified}")).tone(BadgeTone::Warning));
    }
    if untracked > 0 {
        metrics.push(StatusMetric::new(format!("?{untracked}")).tone(BadgeTone::Neutral));
    }
    if conflicts > 0 {
        metrics.push(StatusMetric::new(format!("!{conflicts}")).tone(BadgeTone::Danger));
    }
    if let Some(label) = clean_label {
        metrics.push(StatusMetric::new(label).tone(BadgeTone::Success));
    }
    metrics
}

/// 总变更行数摘要 `+N -M` 的唯一渲染入口，随 `git_status_metrics` 追加使用。
/// 口径与 Git 窗口每文件 `insertions`/`deletions` 一致：已追踪 `numstat` 求和
/// 加未追踪文件新增行，冲突文件为 0；均为 0 时返回 `None`（隐藏），
/// 与其他计数为 0 时隐藏的风格一致。单标签不断行（`flex_shrink_0`），
/// 窄窗口下不挤占分支名。`+N` 用新增绿，`-M` 用删除红。
#[derive(IntoElement)]
pub struct GitLineMetric {
    insertions: usize,
    deletions: usize,
}

impl RenderOnce for GitLineMetric {
    fn render(self, _window: &mut gpui::Window, _cx: &mut App) -> impl IntoElement {
        h_flex()
            .flex_shrink_0()
            .text_xs()
            .gap_1()
            .child(
                gpui::div()
                    .text_color(theme::diff_add_fg())
                    .child(format!("+{}", self.insertions)),
            )
            .child(
                gpui::div()
                    .text_color(theme::diff_del_fg())
                    .child(format!("-{}", self.deletions)),
            )
    }
}

pub fn git_line_metric(insertions: usize, deletions: usize) -> Option<GitLineMetric> {
    (insertions > 0 || deletions > 0).then_some(GitLineMetric {
        insertions,
        deletions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_metric_hides_when_both_zero() {
        assert!(git_line_metric(0, 0).is_none());
    }

    #[test]
    fn line_metric_shows_partial_zero() {
        assert!(git_line_metric(2, 0).is_some());
        assert!(git_line_metric(0, 1).is_some());
        assert!(git_line_metric(111, 222).is_some());
    }
}
