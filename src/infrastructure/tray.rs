//! 托盘（macOS 菜单栏 / Windows、Linux 通知区域）：daemon 可见性。
//!
//! - 图标常驻托盘：绿 = daemon 可达，灰 = 未运行/不可达；首项显示存活会话数
//!   或“Daemon 不可达”（有端口文件但探不通，失败落 `warn` 不再静默）。
//! - 菜单：状态行（禁用）、打开终端窗口、停止 daemon（停完连 GUI 一起退）、
//!   退出 Crossh（只退 GUI，daemon 与会话照旧）。
//! - 纯观察 + 停止：tray 永不自动拉起 daemon（`connect_to` 只连不建，
//!   `ensure_daemon` 的拉起语义这里禁用）；拉起仍走按需建会话与 CLI。
//! - `tray-icon`/`muda` 的句柄是 `!Send`（主线程亲和）：全部状态机跑在
//!   GPUI 主线程任务里，网络阻塞段（connect/list/stop）交 `background_executor`，
//!   不卡 UI。
//! - 菜单与点击事件经 `set_event_handler` 投递到 tokio channel，主线程任务用
//!   `select!` 同时等待事件与 2s 轮询，点击即响应。
//! - Windows：左键单击打开主窗口、右键弹菜单；固定 GUID 让用户的“显示在
//!   任务栏”偏好随二进制更新保留。
//! - Linux：走 KSNI（StatusNotifierItem，纯 Rust D-Bus，不引 GTK/AppIndicator
//!   系统依赖；GNOME 需 AppIndicator 扩展才能显示）。左键行为由 host 决定：
//!   KDE 触发 Activate 打开主窗口，GNOME 扩展点击弹菜单。

use std::time::Duration;

use gpui::App;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuId, MenuItem, MenuItemBuilder, PredefinedMenuItem},
};
#[cfg(any(target_os = "windows", target_os = "linux"))]
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

use crossh_session::{Client, instance::read_daemon_addr};

/// 存活轮询间隔：`ls` 级别的轻请求，2s 一次不 disturb daemon。
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Windows 托盘图标的稳定身份 GUID（tray-icon 要求每个图标一枚固定值）：
/// 任务栏“显示/隐藏图标”偏好按它记忆，二进制路径不变时升级后不丢。
#[cfg(target_os = "windows")]
const TRAY_GUID: u128 = 0x9c90be25_f9c7_4ff9_81db_8f95dd566024;

/// 托盘事件：平台回调只做投递（Send），不碰 GPUI 状态。
enum TrayEvent {
    OpenWindow,
    StopDaemon,
    Quit,
}

/// 主线程调用（`NSStatusItem` / Windows 托盘隐藏窗口要求主线程建；
/// `app.run` 闭包里调）。返回托盘是否建立成功；失败只记日志，
/// 绝不阻塞应用启动。
pub(crate) fn spawn(cx: &mut App) -> bool {
    let status = MenuItemBuilder::new()
        .id(MenuId::new("status"))
        .text(status_stopped())
        .enabled(false)
        .build();
    let open = MenuItemBuilder::new()
        .id(MenuId::new("open"))
        .text(rust_i18n::t!("tray.open_window").to_string())
        .build();
    let stop = MenuItemBuilder::new()
        .id(MenuId::new("stop"))
        .text(rust_i18n::t!("tray.stop_daemon").to_string())
        .enabled(false)
        .build();
    let quit = MenuItemBuilder::new()
        .id(MenuId::new("quit"))
        .text(rust_i18n::t!("tray.quit").to_string())
        .build();
    let menu = Menu::new();
    if menu.append(&status).is_err()
        || menu.append(&PredefinedMenuItem::separator()).is_err()
        || menu.append(&open).is_err()
        || menu.append(&stop).is_err()
        || menu.append(&PredefinedMenuItem::separator()).is_err()
        || menu.append(&quit).is_err()
    {
        log::warn!("tray: menu build failed");
        return false;
    }
    // 首帧图标构造失败只记日志，tray 整体降级，绝不阻塞应用启动。
    let Some(initial_icon) = status_icon(false) else {
        log::warn!("tray: initial icon unavailable, tray disabled");
        return false;
    };
    let builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(status_stopped())
        .with_icon(initial_icon);
    // Windows 习惯：左键开窗口（菜单只在右键弹）；固定 GUID 保留任务栏显示偏好。
    #[cfg(target_os = "windows")]
    let builder = builder.with_menu_on_left_click(false).with_guid(TRAY_GUID);
    // Linux KSNI 的 title 用作 tooltip 标题与可访问名称。
    #[cfg(target_os = "linux")]
    let builder = builder.with_title("Crossh");
    let icon = match builder.build() {
        Ok(icon) => icon,
        Err(error) => {
            log::warn!("tray: icon build failed: {error}");
            return false;
        }
    };

    let mut events_rx = event_stream();

    cx.spawn(async move |cx| {
        let mut state = State {
            icon,
            status,
            open,
            stop,
            quit,
            last: None,
        };
        loop {
            let poll = cx.background_executor().timer(POLL_INTERVAL);
            let event = tokio::select! {
                biased;
                Some(event) = events_rx.recv() => Some(event),
                _ = poll => None,
            };
            if let Some(event) = event {
                state.on_event(event, cx);
                continue;
            }
            // 网络段放 background 线程，主线程只做状态呈现。
            let snapshot = cx
                .background_executor()
                .spawn(async move { State::snapshot() })
                .await;
            state.refresh(snapshot);
        }
    })
    .detach();
    true
}

/// 注册全局菜单/托盘点击回调，统一汇入 tray 事件流（回调只做投递）。
fn event_stream() -> tokio::sync::mpsc::UnboundedReceiver<TrayEvent> {
    let (events_tx, events_rx) = tokio::sync::mpsc::unbounded_channel::<TrayEvent>();
    let menu_tx = events_tx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let mapped = match event.id.as_ref() {
            "open" => Some(TrayEvent::OpenWindow),
            "stop" => Some(TrayEvent::StopDaemon),
            "quit" => Some(TrayEvent::Quit),
            _ => None,
        };
        if let Some(event) = mapped {
            let _ = menu_tx.send(event);
        }
    }));
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = events_tx.send(TrayEvent::OpenWindow);
        }
    }));
    #[cfg(target_os = "macos")]
    let _ = events_tx;
    events_rx
}

fn status_stopped() -> String {
    rust_i18n::t!("tray.stopped").to_string()
}

fn status_unreachable() -> String {
    rust_i18n::t!("tray.unreachable").to_string()
}

fn status_running(alive: usize) -> String {
    rust_i18n::t!("tray.running", count = alive).to_string()
}

/// 托盘快照：区分“没有 daemon”与“daemon 在但探不通”。
/// 以前两者完全同形（图标与文案都一样）且失败只落 `debug`，故障因此静默；
/// 现在靠文案 + `warn` 区分（图标仍同为灰色）。
#[derive(Clone)]
enum Snapshot {
    /// daemon 可达，附存活会话数。
    Sessions(usize),
    /// 无端口文件：daemon 确实没在跑。
    Stopped,
    /// 有端口文件但连不上/列举失败：daemon 可能活着，只是探不通。
    Unreachable(String),
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Sessions(a), Self::Sessions(b)) => a == b,
            (Self::Stopped, Self::Stopped) => true,
            // 只比变体：失败文案抖动（refused ↔ timeout）不该每 2s 重绘图标、刷 warn。
            (Self::Unreachable(_), Self::Unreachable(_)) => true,
            _ => false,
        }
    }
}

/// 品牌 glyph（`assets/appicon/icon-master.svg` 的准星本体，透明底）：
/// 薄荷绿 = daemon 可达，灰 = 未运行。几何按 master 等比缩到 32px
///（圆环 r=210/1024、线宽 64/1024、中心圆点 r=44/1024）。
fn status_icon(running: bool) -> Option<Icon> {
    const SIZE: usize = 32;
    const S: f32 = SIZE as f32 / 1024.0;
    const CENTER: f32 = 512.0 * S;
    const RING_R: f32 = 210.0 * S;
    const HALF_STROKE: f32 = 64.0 * S / 2.0;
    const DOT_R: f32 = 44.0 * S;
    // 准星四 tick 起止（master 坐标），顺序 上/下/左/右。
    const TICKS: [((f32, f32), (f32, f32)); 4] = [
        ((512.0, 170.0), (512.0, 262.0)),
        ((512.0, 762.0), (512.0, 854.0)),
        ((170.0, 512.0), (262.0, 512.0)),
        ((762.0, 512.0), (854.0, 512.0)),
    ];
    let (r, g, b) = if running {
        (0x69, 0xD7, 0xB0)
    } else {
        (0x8E, 0x8E, 0x93)
    };
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let on_ring = ((px - CENTER).hypot(py - CENTER) - RING_R).abs() <= HALF_STROKE;
            let on_dot = (px - CENTER).hypot(py - CENTER) <= DOT_R;
            let on_tick = TICKS.iter().any(|&(a, b)| {
                dist_to_segment(px, py, (a.0 * S, a.1 * S), (b.0 * S, b.1 * S)) <= HALF_STROKE
            });
            if on_ring || on_dot || on_tick {
                let i = (y * SIZE + x) * 4;
                rgba[i] = r;
                rgba[i + 1] = g;
                rgba[i + 2] = b;
                rgba[i + 3] = 0xFF;
            }
        }
    }
    // RGBA 由本函数按 SIZE 构造，理论恒合法；失败记错并返回 None，调用方降级。
    match Icon::from_rgba(rgba, SIZE as u32, SIZE as u32) {
        Ok(icon) => Some(icon),
        Err(error) => {
            log::warn!("tray: icon rgba invalid: {error}");
            debug_assert!(false, "tray icon rgba must be valid");
            None
        }
    }
}

/// 点到线段距离（tray glyph tick 光栅化用）。
fn dist_to_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let t = ((px - a.0) * dx + (py - a.1) * dy) / (dx * dx + dy * dy);
    let t = t.clamp(0.0, 1.0);
    (px - (a.0 + t * dx)).hypot(py - (a.1 + t * dy))
}

struct State {
    icon: TrayIcon,
    status: MenuItem,
    open: MenuItem,
    stop: MenuItem,
    quit: MenuItem,
    last: Option<Snapshot>,
}

impl State {
    /// 只连不建：无端口文件 = 未运行，不触发拉起；探不通单独归类。
    /// 跑在 background 线程，可阻塞。
    fn snapshot() -> Snapshot {
        let addr = crossh_session::remote::configured_addr().or_else(read_daemon_addr);
        let Some(addr) = addr else {
            return Snapshot::Stopped;
        };
        crate::app::bootstrap::runtime().block_on(async {
            let mut client = match Client::connect_to(&addr).await {
                Ok(client) => client,
                Err(error) => return Snapshot::Unreachable(error.to_string()),
            };
            match client.list().await {
                Ok(sessions) => Snapshot::Sessions(sessions.iter().filter(|s| s.alive).count()),
                Err(error) => Snapshot::Unreachable(error.to_string()),
            }
        })
    }

    fn refresh(&mut self, current: Snapshot) {
        // 文本每轮按当前语言刷新（语言切换后菜单项不需重建即可跟随）；
        // 图标与使能状态只在状态变化时更新，避免每 2s 重绘图标。
        let status_text = match &current {
            Snapshot::Sessions(alive) => status_running(*alive),
            Snapshot::Stopped => status_stopped(),
            Snapshot::Unreachable(_) => status_unreachable(),
        };
        self.status.set_text(status_text.clone());
        let _ = self.icon.set_tooltip(Some(status_text));
        self.open.set_text(&rust_i18n::t!("tray.open_window"));
        self.stop.set_text(&rust_i18n::t!("tray.stop_daemon"));
        self.quit.set_text(&rust_i18n::t!("tray.quit"));
        if Some(&current) == self.last.as_ref() {
            return;
        }
        // 只在状态变化时落日志：探不通是用户必须看得见的故障，不能停在 debug。
        if let Snapshot::Unreachable(reason) = &current {
            log::warn!("tray: daemon unreachable: {reason}");
        }
        self.last = Some(current.clone());
        match current {
            Snapshot::Sessions(_) => {
                // 图标刷新失败只记日志，保留旧图标，不影响轮询。
                if let Some(icon) = status_icon(true) {
                    let _ = self.icon.set_icon(Some(icon));
                } else {
                    log::warn!("tray: running icon refresh failed");
                }
                self.stop.set_enabled(true);
            }
            Snapshot::Stopped => {
                // 图标刷新失败只记日志，保留旧图标，不影响轮询。
                if let Some(icon) = status_icon(false) {
                    let _ = self.icon.set_icon(Some(icon));
                } else {
                    log::warn!("tray: stopped icon refresh failed");
                }
                self.stop.set_enabled(false);
            }
            Snapshot::Unreachable(_) => {
                // 灰色图标，但“停止 daemon”保持可用：这正是最需要手动恢复的故障态。
                if let Some(icon) = status_icon(false) {
                    let _ = self.icon.set_icon(Some(icon));
                } else {
                    log::warn!("tray: unreachable icon refresh failed");
                }
                self.stop.set_enabled(true);
            }
        }
        // 远端模式下只能停本机 daemon，不能停对端；禁用该项避免误导。
        if crossh_session::remote::configured_addr().is_some() {
            self.stop.set_enabled(false);
        }
    }

    fn on_event(&mut self, event: TrayEvent, cx: &gpui::AsyncApp) {
        match event {
            TrayEvent::OpenWindow => {
                // tray 只在主进程存在：直接聚焦/重建主窗口，不再 fork 新进程
                // 靠单实例转发（多一次进程启停且依赖转发桥）。
                cx.update(crate::infrastructure::app_menu::show_main_window);
            }
            TrayEvent::Quit => {
                // 只退 GUI：daemon 与会话继续存活，下次启动照常 attach。
                cx.update(crate::infrastructure::app_menu::quit_app);
            }
            TrayEvent::StopDaemon => {
                // daemon 没了 GUI 就是空壳：停完连 GUI 一起退。
                // `daemon stop` 含 10s 等待确认：阻塞段扔 background主线程不卡；
                // quit 挂前台任务（AsyncApp 非 Send进不了 background）。
                let stopping = cx.background_executor().spawn(async move {
                    if crossh_session::remote::configured_addr().is_none()
                        && read_daemon_addr().is_some()
                        && let Err(error) =
                            crate::app::bootstrap::runtime().block_on(crossh_session::daemon_stop())
                    {
                        log::warn!("tray: daemon stop failed: {error}");
                    }
                });
                let foreground = cx.foreground_executor().clone();
                let handle = cx.clone();
                foreground
                    .spawn(async move {
                        stopping.await;
                        handle.update(|cx| cx.quit());
                    })
                    .detach();
            }
        }
    }
}
