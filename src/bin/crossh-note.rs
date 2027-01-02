//! 独立笔记查看器入口。
//!
//! 纯装配层：窗口内容来自 `crossh-note-view`，存储层来自 `crossh-note`，
//! 文本编辑语义与启动器来自 `crossh-core`，主题来自 `crossh-ui`。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use crossh_core::{note_launcher, single_instance};
use crossh_note_view as note;
use crossh_session::data::{DataClient, DataTarget, NoteBackend};
use crossh_session::remote::RemoteBinding;

use gpui::{App, QuitMode};

enum Launch {
    Local,
    Remote {
        binding: RemoteBinding,
        target: DataTarget,
        port_file: PathBuf,
    },
}

fn main() {
    // 公共前缀见 `crossh_core::bin_boot::early_init`：必须早于 `parse_cli`（任何 warn 都要有 sink）。
    // 启动记录不记在这里：`--help` / 参数错误这类立刻退出的路径也是同一入口，在这里记 INFO
    // 会让它比 `crossh --help` / `crossh-git --help` 多打一行；真正开窗时再记。
    crossh_core::bin_boot::early_init();

    let args = std::env::args().skip(1);
    let command = match note_launcher::parse_viewer_cli(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("crossh-note: {error}\n");
            note_launcher::print_help("crossh-note");
            std::process::exit(2);
        }
    };

    let launch = match command {
        note_launcher::NoteCliCommand::Help => {
            note_launcher::print_help("crossh-note");
            return;
        }
        note_launcher::NoteCliCommand::Open => {
            // 已有本地实例直接转发后退出，避免每点一次多一个进程/窗口。
            // 被拒时直接报错退出，不再另起实例——与主实例一致。
            match single_instance::try_forward_note() {
                single_instance::ForwardOutcome::Forwarded => {
                    println!("crossh-note is already running");
                    return;
                }
                single_instance::ForwardOutcome::Rejected(error) => {
                    eprintln!("crossh-note: {error}");
                    std::process::exit(2);
                }
                single_instance::ForwardOutcome::NoInstance => {}
            }
            Launch::Local
        }
        note_launcher::NoteCliCommand::OpenRemote { binding } => {
            let config = crossh_session::remote::load_config().unwrap_or_default();
            let binding = match crossh_session::remote::resolve_binding(&config, &binding) {
                Ok(binding) => binding,
                Err(error) => {
                    eprintln!("crossh-note: {error}");
                    std::process::exit(2);
                }
            };
            let target = DataTarget::from_binding(&binding);
            let port_file = single_instance::note_port_file_for(target.port_key().as_deref());
            match single_instance::try_forward_note_to(&port_file) {
                single_instance::ForwardOutcome::Forwarded => {
                    println!("crossh-note: focused running remote note viewer");
                    return;
                }
                single_instance::ForwardOutcome::Rejected(error) => {
                    eprintln!("crossh-note: {error}");
                    std::process::exit(2);
                }
                single_instance::ForwardOutcome::NoInstance => {}
            }
            Launch::Remote {
                binding,
                target,
                port_file,
            }
        }
    };

    // 跟随主应用的语言设置（见 `crossh_core::bin_boot::apply_persisted_locale`）。
    crossh_core::bin_boot::apply_persisted_locale();

    // 真正要开窗了才记启动记录：`--help` / 参数错误 / 单实例转发都已在上面的分支
    // 退出，它们的输出保持与其它 bin 一样安静。
    log::info!("---- crossh-note startup (pid {}) ----", std::process::id());

    launch_viewer(launch);
}

fn launch_viewer(launch: Launch) {
    let app = gpui_platform::application()
        .with_assets(crossh_ui::assets::UiAssetSource::default())
        .with_quit_mode(QuitMode::LastWindowClosed);
    match launch {
        Launch::Local => app.run(move |cx: &mut App| {
            cx.set_app_identity("me.xcrong.crossh.note", "Crossh Note");
            cx.init_colors();
            crossh_ui::theme::install_crossh_theme(cx);
            crossh_core::bin_boot::load_fonts_or_warn(crossh_ui::assets::load_fonts(cx));
            note::init(cx);
            note::open_note_window(cx);
            // 单实例投递桥：监听线程只做阻塞收包，前台任务经 open_note_window 落地
            // （同进程复用窗口，见 window.rs）。与主实例同构（main.rs）。
            let (open_tx, open_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
            if let Err(error) = single_instance::serve_note(move || {
                let _ = open_tx.send(());
            }) {
                // 监听失败不阻断启动：退化为无复用，新窗口照常打开。
                log::warn!("note single-instance listener unavailable: {error}");
            }
            cx.spawn(async move |cx| {
                let mut open_rx = open_rx;
                while open_rx.recv().await.is_some() {
                    cx.update(note::open_note_window);
                }
            })
            .detach();
        }),
        Launch::Remote {
            binding,
            target,
            port_file,
        } => {
            let client = Arc::new(DataClient::new(&binding));
            let backend = NoteBackend::from_client(client);
            let binding_name = binding.name.clone();
            app.run(move |cx: &mut App| {
                cx.set_app_identity("me.xcrong.crossh.note", "Crossh Note");
                cx.init_colors();
                crossh_ui::theme::install_crossh_theme(cx);
                crossh_core::bin_boot::load_fonts_or_warn(crossh_ui::assets::load_fonts(cx));
                note::init(cx);
                let title = note::remote_window_title(&binding_name);
                // 远端模式只用 daemon 侧 backend，绝不打开/回退本机笔记库。
                note::open_note_window_with_backend(
                    cx,
                    backend.clone(),
                    target.clone(),
                    title.clone(),
                );
                let (open_tx, open_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
                if let Err(error) = single_instance::serve_note_at(port_file, true, move || {
                    let _ = open_tx.send(());
                }) {
                    log::warn!("note single-instance listener unavailable: {error}");
                }
                let open_backend = backend.clone();
                let open_target = target.clone();
                let open_title = title.clone();
                cx.spawn(async move |cx| {
                    let mut open_rx = open_rx;
                    while open_rx.recv().await.is_some() {
                        let backend = open_backend.clone();
                        let target = open_target.clone();
                        let title = open_title.clone();
                        cx.update(|cx| {
                            note::open_note_window_with_backend(cx, backend, target, title);
                        });
                    }
                })
                .detach();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossh_session::remote::RemoteConfig;

    #[test]
    fn unknown_remote_binding_reports_structured_error() {
        let error =
            crossh_session::remote::resolve_binding(&RemoteConfig::default(), "ghost").unwrap_err();
        assert_eq!(error, "unknown remote binding: ghost");
    }

    #[test]
    fn configured_remote_binding_preserves_identity() {
        let binding = RemoteBinding {
            name: "mac".to_string(),
            host: "127.0.0.1".to_string(),
            port: 42731,
            fingerprint: "f".repeat(64),
            token: "tok".to_string(),
        };
        let config = RemoteConfig {
            remotes: vec![binding.clone()],
            active: None,
            ..RemoteConfig::default()
        };
        let resolved = crossh_session::remote::resolve_binding(&config, "mac").unwrap();
        assert_eq!(resolved.name, "mac");
        assert_eq!(resolved.fingerprint, binding.fingerprint);
        assert_eq!(
            DataTarget::from_binding(&resolved),
            DataTarget::from_binding(&binding)
        );
    }
}
