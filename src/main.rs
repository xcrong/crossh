//! crossh —— 基于 gpui 的本地优先终端工作环境（macOS / Linux / Windows）。
//!
//! 以项目目录组织多会话本地终端为核心，工作区内置终端与独立的
//! `crossh-git` / `crossh-note` / `crossh-updater` 二进制共同组成应用。
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod features;
mod infrastructure;

use crossh_shortcuts::global as shortcuts;
use gpui::{App, actions};

rust_i18n::i18n!("locales", fallback = "en");

actions!(
    crossh,
    [
        About,
        CheckForUpdates,
        CloseActiveTab,
        CloseWindow,
        Hide,
        HideOthers,
        MinimizeWindow,
        NewTerminal,
        OpenProject,
        OpenSettings,
        Quit,
        ShowAll,
        ToggleFullScreen,
        ToggleHostSidebar,
        ToggleScratchTerminal,
        ToggleCommandPalette,
        ZoomWindow
    ]
);

fn main() {
    // Windows GUI 子系统下无控制台：挂回父控制台，保证 --help/--version 等
    // CLI 输出在终端里仍然可见；从资源管理器启动时此调用无操作。
    crossh_core::process::attach_parent_console();
    let cli = app::cli::parse_cli(
        std::env::args().skip(1),
        std::env::current_dir().map_err(|error| error.to_string()),
    );
    // 各 CLI 分支返回 `true` 表示落到 GUI 启动；`process::exit` 分支类型为 `!`。
    // 会话执行收敛在 `app::session`，main 只做装配。
    let continue_gui = match cli {
        app::cli::CliCommand::Help => {
            app::cli::print_help();
            false
        }
        app::cli::CliCommand::Version => {
            println!("crossh {}", env!("CARGO_PKG_VERSION"));
            false
        }
        app::cli::CliCommand::Git(result) => app::session::dispatch_git(result),
        app::cli::CliCommand::Note(result) => app::session::dispatch_note(result),
        app::cli::CliCommand::Daemon(action) => {
            std::process::exit(app::session::run_daemon_command(action))
        }
        app::cli::CliCommand::Remote(action) => {
            std::process::exit(app::session::run_remote_command(action))
        }
        app::cli::CliCommand::Ls => std::process::exit(app::session::run_ls_command()),
        app::cli::CliCommand::Run(argv) => {
            if argv.is_empty() {
                eprintln!("usage: crossh run -- <command> [args...]");
                std::process::exit(2);
            }
            std::process::exit(app::session::run_run_command(&argv));
        }
        app::cli::CliCommand::Capture(id) => {
            std::process::exit(app::session::run_capture_command(&id))
        }
        app::cli::CliCommand::Unknown(argument) => {
            eprintln!("unknown argument: {argument}\n");
            eprintln!("try `crossh open <path>` or `crossh --help`");
            std::process::exit(2);
        }
        app::cli::CliCommand::Open(raw) => app::session::dispatch_open(raw),
        app::cli::CliCommand::Main => app::session::dispatch_main(),
    };
    if continue_gui {
        run_gui();
    }
}

/// 启动 GUI：日志、tokio 运行时、GPUI 应用装配与窗口初始化。
fn run_gui() {
    app::bootstrap::init();

    // 预热 tokio 运行时（单例，限 2 worker 线程，控内存）。
    let _rt = app::bootstrap::runtime();

    let app = gpui_platform::application().with_assets(crossh_ui::assets::UiAssetSource::default());
    app.on_reopen(move |cx| {
        // Reuse an existing window, including a hidden one. Only create a
        // window when the application has no windows left.
        if let Some(window) = cx.windows().into_iter().next() {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        } else {
            crate::features::workspace::open_main_window(cx);
        }
    });
    app.run(move |cx: &mut App| {
        cx.set_app_identity("me.xcrong.crossh", "Crossh");
        cx.init_colors();
        crossh_ui::theme::install_crossh_theme(cx);
        crossh_core::bin_boot::load_fonts_or_warn(crossh_ui::assets::load_fonts(cx));
        let settings_snapshot = features::settings::init();
        // GPUI 默认 reduce_motion=false 且不跟随系统偏好：boot 时按持久化偏好显式同步。
        cx.set_reduce_motion(settings_snapshot.workspace.reduce_motion);
        crossh_terminal_view::set_text_resolver(crossh_core::i18n::text);
        crossh_terminal_view::init(cx);
        features::workspace::shell::init(cx);
        cx.bind_keys([
            gpui::KeyBinding::new(
                shortcuts::TOGGLE_SCRATCH.chord(),
                ToggleScratchTerminal,
                Some("AppShell"),
            ),
            // Cmd+J 仅 mac 额外形态；非 mac 用 Ctrl+Alt+J，避开终端 Ctrl+J(LF)。
            gpui::KeyBinding::new(
                shortcuts::TOGGLE_SCRATCH_ALT.chord(),
                ToggleScratchTerminal,
                Some("AppShell"),
            ),
        ]);
        infrastructure::app_menu::install(cx);
        // 托盘（macOS 菜单栏 / Windows、Linux 通知区域）：主线程任务驱动，失败只记日志。
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let tray_active = crate::infrastructure::tray::spawn(cx);
        // 非 macOS 默认关闭最后一个窗口就退出进程；托盘建成常驻后保留进程，
        // 关窗退到托盘，托盘“打开终端窗口”再重建主窗口。
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if tray_active {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
        }
        #[cfg(target_os = "macos")]
        let _ = tray_active;
        // 单实例投递桥：监听线程只做阻塞收包（serve），前台消费与项目激活
        // 收敛在 app_menu，main 只做装配。
        let (open_tx, open_rx) =
            tokio::sync::mpsc::unbounded_channel::<Option<std::path::PathBuf>>();
        if let Err(error) = app::single_instance::serve(move |request| {
            let _ = open_tx.send(request);
        }) {
            // 监听失败不阻断启动：退化为无复用，新窗口照常打开。
            log::warn!("single-instance listener unavailable: {error}");
        }
        // 启动即“确保主窗口并激活”：无窗口时 show_main_window 会建主窗口。
        infrastructure::app_menu::show_main_window(cx);
        infrastructure::app_menu::serve_project_requests(cx, open_rx);
    });
}
