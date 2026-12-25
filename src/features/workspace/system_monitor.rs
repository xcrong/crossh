use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};

use crossh_core::format::{format_bytes, format_gb};
use crossh_core::i18n;
use crossh_core::system_stats::SystemSnapshot;
use crossh_ui::{icons, theme};
use crossh_ui_component::{Badge, Button, ButtonSize, ButtonVariant};

use crate::features::workspace::shell::AppShell;

const CARD_WIDTH: f32 = 288.0;
const BAR_HEIGHT: f32 = 6.0;

/// 卡片高度上限：视口高扣状态栏与上下边距，磁盘多时列表内部滚动而非溢出顶边。
fn system_monitor_max_height(viewport_height: f32) -> f32 {
    (viewport_height - theme::STATUS_BAR_HEIGHT - 24.).max(0.)
}

/// 使用率语义色：≥90% 危险、≥75% 警告，其余用强调色；进度条与数值共用同一判定。
fn usage_color(percent: Option<f32>) -> gpui::Rgba {
    match percent {
        Some(p) if p >= 90.0 => theme::danger(),
        Some(p) if p >= 75.0 => theme::warning(),
        _ => theme::accent(),
    }
}

pub(crate) fn render_system_monitor_card(
    shell: &AppShell,
    window: &Window,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    if !shell.system_monitor.visible || shell.remote_mode {
        return None;
    }
    let snapshot = shell.system_monitor.snapshot.clone();

    let card = div()
        .absolute()
        .bottom(px(theme::STATUS_BAR_HEIGHT + 8.))
        .right(px(10.))
        .w(px(CARD_WIDTH))
        .max_w(px(CARD_WIDTH))
        .max_h(px(system_monitor_max_height(
            window.viewport_size().height.as_f32(),
        )))
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(theme::RADIUS_MD))
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border_strong())
        .shadow(theme::elevation_mid())
        .child(render_header(cx))
        .child(render_cpu(&snapshot))
        .child(render_memory(&snapshot))
        .child(render_disk(&snapshot))
        .child(render_network(&snapshot));

    Some(card.into_any_element())
}

fn render_header(cx: &mut Context<AppShell>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icons::icon(icons::IconName::Activity, 14.).text_color(theme::accent()))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(SharedString::from(i18n::text("system_monitor.title"))),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(Badge::new(i18n::text("system_monitor.local")))
                .child(
                    Button::new("system-monitor-close")
                        .size(ButtonSize::Icon(px(theme::ICON_BUTTON)))
                        .variant(ButtonVariant::Ghost)
                        .icon(icons::icon(icons::IconName::X, 14.).text_color(theme::muted_text()))
                        .tooltip(i18n::text("system_monitor.close"))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.toggle_system_monitor(cx);
                        })),
                ),
        )
        .into_any_element()
}

fn section_label(title: String) -> AnyElement {
    div()
        .text_xs()
        .text_color(theme::muted_text())
        .child(SharedString::from(title))
        .into_any_element()
}

/// 数值用等宽字体（Lilex）保证位数跳动时不抖。
fn metric_value(text: String, percent: Option<f32>) -> AnyElement {
    div()
        .flex_shrink_0()
        .font_family("Lilex")
        .text_size(px(12.))
        .text_color(usage_color(percent))
        .child(SharedString::from(text))
        .into_any_element()
}

fn secondary_value(text: String) -> AnyElement {
    div()
        .font_family("Lilex")
        .text_size(px(10.))
        .text_color(theme::faint_text())
        .child(SharedString::from(text))
        .into_any_element()
}

fn section_row(label: String, value: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(section_label(label))
        .child(value)
        .into_any_element()
}

fn bar(percent: Option<f32>) -> AnyElement {
    let pct = percent.unwrap_or(0.0).clamp(0.0, 100.0);
    // 胶囊条：圆角取半高，几何决定，不用 RADIUS 常量。
    let pill = px(BAR_HEIGHT / 2.);
    div()
        .w_full()
        .h(px(BAR_HEIGHT))
        .rounded(pill)
        .bg(theme::canvas())
        .border_1()
        .border_color(theme::border())
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded(pill)
                .bg(usage_color(percent))
                .w(relative(pct / 100.0)),
        )
        .into_any_element()
}

fn placeholder() -> String {
    "--".to_string()
}

fn format_percent(v: Option<f32>) -> String {
    v.map(|p| format!("{:.1}%", p)).unwrap_or_else(placeholder)
}

fn format_rate(rate: Option<u64>) -> String {
    match rate {
        None => placeholder(),
        Some(b) => format!("{}/s", format_bytes(b)),
    }
}

fn render_cpu(snapshot: &Option<SystemSnapshot>) -> AnyElement {
    let (usage_str, load_str, pct) = match snapshot {
        Some(s) => {
            let usage = format_percent(s.cpu_usage);
            let load = s
                .load_avg
                .as_ref()
                .map(|la| format!("{:.2} / {:.2} / {:.2}", la.one, la.five, la.fifteen))
                .unwrap_or_else(placeholder);
            (usage, load, s.cpu_usage)
        }
        None => (placeholder(), placeholder(), None),
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(section_row(
            i18n::text("system_monitor.cpu"),
            metric_value(usage_str, pct),
        ))
        .child(bar(pct))
        .child(secondary_value(
            rust_i18n::t!("system_monitor.load", value = load_str).to_string(),
        ))
        .into_any_element()
}

fn render_memory(snapshot: &Option<SystemSnapshot>) -> AnyElement {
    let (used_str, pct) = match snapshot {
        Some(s) => {
            let used = rust_i18n::t!(
                "system_monitor.used_free",
                used = format_gb(s.memory_used),
                free = format_gb(s.memory_total.saturating_sub(s.memory_used))
            )
            .to_string();
            (used, s.memory_usage_percent)
        }
        None => (placeholder(), None),
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(section_row(
            i18n::text("system_monitor.memory"),
            metric_value(format_percent(pct), pct),
        ))
        .child(bar(pct))
        .child(secondary_value(used_str))
        .into_any_element()
}

fn render_disk(snapshot: &Option<SystemSnapshot>) -> AnyElement {
    match snapshot {
        None => render_disk_placeholder(),
        Some(s) if s.disks.is_empty() => render_disk_placeholder(),
        Some(s) => render_disks_list(s),
    }
}

fn render_disks_list(s: &SystemSnapshot) -> AnyElement {
    let disks = &s.disks;
    let mut col = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(section_label(i18n::text("system_monitor.disk")));
    for (idx, disk) in disks.iter().enumerate() {
        col = col.child(render_single_disk_entry(disk, idx, disks.len()));
    }
    // 磁盘数无上限：列表区可缩并内部滚动，卡片其余区（CPU/内存/网络）保持可见。
    div()
        .id("system-monitor-disks")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(col)
        .into_any_element()
}

fn disk_label(disk: &crossh_core::system_stats::DiskSnapshot, idx: usize, total: usize) -> String {
    if total > 1 {
        rust_i18n::t!(
            "system_monitor.disk_named",
            index = idx + 1,
            mount = disk.mount_point
        )
        .to_string()
    } else if disk.mount_point == "/" || disk.mount_point == "C:\\" {
        i18n::text("system_monitor.disk")
    } else {
        rust_i18n::t!("system_monitor.disk_mount", mount = disk.mount_point).to_string()
    }
}

fn render_single_disk_entry(
    disk: &crossh_core::system_stats::DiskSnapshot,
    idx: usize,
    total: usize,
) -> AnyElement {
    let label = disk_label(disk, idx, total);
    let used_str = disk
        .used_space
        .map(|used| {
            rust_i18n::t!(
                "system_monitor.used_free",
                used = format_bytes(used),
                free = format_bytes(disk.total_space.saturating_sub(used))
            )
            .to_string()
        })
        .unwrap_or_else(placeholder);
    let pct = disk.usage_percent;
    let read_str = format_rate(disk.read_rate);
    let write_str = format_rate(disk.write_rate);
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(section_row(label, metric_value(format_percent(pct), pct)))
        .child(bar(pct))
        .child(secondary_value(used_str))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(secondary_value(format!("R {}", read_str)))
                .child(secondary_value(format!("W {}", write_str))),
        )
        .into_any_element()
}

fn render_disk_placeholder() -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(section_row(
            i18n::text("system_monitor.disk"),
            metric_value(placeholder(), None),
        ))
        .child(bar(None))
        .child(secondary_value(placeholder()))
        .into_any_element()
}

fn render_network(snapshot: &Option<SystemSnapshot>) -> AnyElement {
    let (down_str, up_str) = match snapshot {
        Some(s) => (
            format_rate(s.network_rx_rate),
            format_rate(s.network_tx_rate),
        ),
        None => (placeholder(), placeholder()),
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(section_label(i18n::text("system_monitor.network")))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(section_row(
                    i18n::text("system_monitor.down"),
                    secondary_value(down_str),
                ))
                .child(section_row(
                    i18n::text("system_monitor.up"),
                    secondary_value(up_str),
                )),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::system_monitor_max_height;
    use crossh_ui::theme;

    #[test]
    fn max_height_deducts_status_bar_and_margins() {
        assert_eq!(
            system_monitor_max_height(420.),
            420. - theme::STATUS_BAR_HEIGHT - 24.
        );
        assert_eq!(system_monitor_max_height(10.), 0.);
    }
}
