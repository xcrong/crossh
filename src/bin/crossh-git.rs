//! Standalone Git Viewer entry point.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use crossh_core::{git_launcher, single_instance};
use crossh_git_view as git;
use crossh_session::data::{DataClient, DataTarget, GitBackend};
use crossh_session::remote::RemoteBinding;
use gpui::{App, QuitMode};

enum Launch {
    Local {
        cwd: PathBuf,
    },
    Remote {
        binding: RemoteBinding,
        target: DataTarget,
        port_file: PathBuf,
        path: String,
    },
}

fn main() {
    // 公共前缀见 `crossh_core::bin_boot::early_init`：必须早于 `parse_cli`（任何 warn 都要有 sink）。
    crossh_core::bin_boot::early_init();

    let args = std::env::args().skip(1);
    let command = match git_launcher::parse_viewer_cli(
        args,
        std::env::current_dir().map_err(|error| error.to_string()),
    ) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("crossh-git: {error}\n");
            git_launcher::print_help("crossh-git");
            std::process::exit(2);
        }
    };

    let launch = match command {
        git_launcher::GitCliCommand::Help => {
            git_launcher::print_help("crossh-git");
            return;
        }
        git_launcher::GitCliCommand::Open(cwd) => {
            // 已有本地实例直接转发后退出，避免每点一次多一个进程/窗口。
            // 被拒（目录在实例侧已失效等）时直接报错退出，不再另起实例。
            let forward_cwd = dunce::canonicalize(&cwd).unwrap_or_else(|_| cwd.clone());
            if forward_cwd.is_dir() {
                match single_instance::try_forward_git(&forward_cwd) {
                    single_instance::ForwardOutcome::Forwarded => {
                        println!(
                            "crossh-git: opened {} in the running instance",
                            forward_cwd.display()
                        );
                        return;
                    }
                    single_instance::ForwardOutcome::Rejected(error) => {
                        eprintln!("crossh-git: {error}");
                        std::process::exit(2);
                    }
                    single_instance::ForwardOutcome::NoInstance => {}
                }
            }
            Launch::Local { cwd }
        }
        git_launcher::GitCliCommand::OpenRemote { binding, path } => {
            let config = crossh_session::remote::load_config().unwrap_or_default();
            let binding = match crossh_session::remote::resolve_binding(&config, &binding) {
                Ok(binding) => binding,
                Err(error) => {
                    eprintln!("crossh-git: {error}");
                    std::process::exit(2);
                }
            };
            let target = DataTarget::from_binding(&binding);
            let port_file = single_instance::git_port_file_for(target.port_key().as_deref());
            // 远端目标不经过本机路径解析/目录转发门，始终按目标端口文件尝试转发。
            match single_instance::try_forward_git_remote(&port_file, &path) {
                single_instance::ForwardOutcome::Forwarded => {
                    println!("crossh-git: opened {path} in the running instance");
                    return;
                }
                single_instance::ForwardOutcome::Rejected(error) => {
                    eprintln!("crossh-git: {error}");
                    std::process::exit(2);
                }
                single_instance::ForwardOutcome::NoInstance => {}
            }
            Launch::Remote {
                binding,
                target,
                port_file,
                path,
            }
        }
    };

    // 跟随主应用的语言设置（见 `crossh_core::bin_boot::apply_persisted_locale`）。
    crossh_core::bin_boot::apply_persisted_locale();
    launch_viewer(launch);
}

fn launch_viewer(launch: Launch) {
    let app = gpui_platform::application()
        .with_assets(crossh_ui::assets::UiAssetSource::default())
        .with_quit_mode(QuitMode::LastWindowClosed);
    match launch {
        Launch::Local { cwd } => app.run(move |cx: &mut App| {
            cx.set_app_identity("me.xcrong.crossh.git", "Crossh Git");
            cx.init_colors();
            crossh_core::bin_boot::load_fonts_or_warn(crossh_ui::assets::load_fonts(cx));
            git::init(cx);
            git::open_git_window(cwd.clone(), cx);
            // 单实例投递桥：监听线程只做阻塞收包，前台任务经 open_git_window 落地
            // （目录切换复用窗口，见 window.rs）。与主实例同构（main.rs）。
            let (open_tx, open_rx) = tokio::sync::mpsc::unbounded_channel::<std::path::PathBuf>();
            if let Err(error) = single_instance::serve_git(move |request| {
                let _ = open_tx.send(request);
            }) {
                // 监听失败不阻断启动：退化为无复用，新窗口照常打开。
                log::warn!("git single-instance listener unavailable: {error}");
            }
            cx.spawn(async move |cx| {
                let mut open_rx = open_rx;
                while let Some(directory) = open_rx.recv().await {
                    cx.update(|cx| git::open_git_window(directory, cx));
                }
            })
            .detach();
        }),
        Launch::Remote {
            binding,
            target,
            port_file,
            path,
        } => {
            let client = Arc::new(DataClient::new(&binding));
            let backend = GitBackend::with_client(target, client);
            app.run(move |cx: &mut App| {
                cx.set_app_identity("me.xcrong.crossh.git", "Crossh Git");
                cx.init_colors();
                crossh_core::bin_boot::load_fonts_or_warn(crossh_ui::assets::load_fonts(cx));
                git::init(cx);
                git::open_git_window_with_backend(
                    PathBuf::from(&path),
                    path.clone(),
                    backend.clone(),
                    cx,
                );
                let (open_tx, open_rx) =
                    tokio::sync::mpsc::unbounded_channel::<std::path::PathBuf>();
                if let Err(error) = single_instance::serve_git_at(port_file, true, move |request| {
                    let _ = open_tx.send(request);
                }) {
                    log::warn!("git single-instance listener unavailable: {error}");
                }
                let open_backend = backend.clone();
                cx.spawn(async move |cx| {
                    let mut open_rx = open_rx;
                    while let Some(directory) = open_rx.recv().await {
                        let path = directory.to_string_lossy().into_owned();
                        let backend = open_backend.clone();
                        cx.update(|cx| {
                            git::open_git_window_with_backend(
                                PathBuf::from(&path),
                                path.clone(),
                                backend,
                                cx,
                            );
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
