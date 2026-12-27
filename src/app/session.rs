//! 会话类 CLI 的执行层：`main` 只做装配，分发与退出码收敛于此。
//!
//! 所有 daemon 会话调用共用一个 current-thread 运行时（一次性短进程），
//! 各分支经 [`block_on`] 收敛，不再各自重复 `session_runtime` 样板。

use super::cli::{DaemonAction, RemoteAction};
use crossh_session::remote::Pairing;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 会话类 CLI 的 tokio 执行器（一次性短进程，current-thread 即可）。
static SESSION_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
fn session_runtime() -> &'static tokio::runtime::Runtime {
    SESSION_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("session cli runtime")
    })
}

/// 全部会话阻塞点的唯一入口：调用方只传 future，不再各自建运行时。
fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    session_runtime().block_on(future)
}

/// `crossh git`：成功后已交由子进程处理，主进程退出；返回 `false` 阻止 GUI 启动。
pub(crate) fn dispatch_git(
    result: Result<crossh_core::git_launcher::GitCliCommand, String>,
) -> bool {
    match result {
        Ok(crossh_core::git_launcher::GitCliCommand::Open(cwd)) => {
            if let Err(error) = crossh_core::git_launcher::spawn_git_process(&cwd) {
                eprintln!("crossh git: failed to start crossh-git: {error}");
                std::process::exit(1);
            }
            false
        }
        Ok(crossh_core::git_launcher::GitCliCommand::Help) => {
            crossh_core::git_launcher::print_help("crossh git");
            false
        }
        Ok(crossh_core::git_launcher::GitCliCommand::OpenRemote { .. }) => {
            eprintln!(
                "crossh git: --remote-binding is only accepted by the standalone crossh-git viewer"
            );
            std::process::exit(2);
        }
        Err(error) => {
            eprintln!("crossh git: {error}\n");
            crossh_core::git_launcher::print_help("crossh git");
            std::process::exit(2);
        }
    }
}

/// `crossh note`：与 [`dispatch_git`] 同语义。
pub(crate) fn dispatch_note(
    result: Result<crossh_core::note_launcher::NoteCliCommand, String>,
) -> bool {
    match result {
        Ok(crossh_core::note_launcher::NoteCliCommand::Open) => {
            if let Err(error) = crossh_core::note_launcher::spawn_note_process() {
                eprintln!("crossh note: failed to start crossh-note: {error}");
                std::process::exit(1);
            }
            false
        }
        Ok(crossh_core::note_launcher::NoteCliCommand::Help) => {
            crossh_core::note_launcher::print_help("crossh note");
            false
        }
        Ok(crossh_core::note_launcher::NoteCliCommand::OpenRemote { .. }) => {
            eprintln!(
                "crossh note: --remote-binding is only accepted by the standalone crossh-note viewer"
            );
            std::process::exit(2);
        }
        Err(error) => {
            eprintln!("crossh note: {error}\n");
            crossh_core::note_launcher::print_help("crossh note");
            std::process::exit(2);
        }
    }
}

/// `crossh open <path>`：daemon 打开项目后尝试转发；`true` 表示本地启动 GUI。
pub(crate) fn dispatch_open(raw: std::path::PathBuf) -> bool {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
    let directory = match super::single_instance::resolve_open_path(&raw, &cwd) {
        Ok(directory) => directory,
        Err(error) => {
            eprintln!("crossh: {error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run_open_command(directory.clone()) {
        eprintln!("crossh open: {error}");
        std::process::exit(1);
    }
    match super::single_instance::try_forward(None) {
        super::single_instance::ForwardOutcome::Forwarded => {
            println!(
                "crossh: opened {} in the running instance",
                directory.display()
            );
            false
        }
        super::single_instance::ForwardOutcome::Rejected(error) => {
            eprintln!("crossh: {error}");
            std::process::exit(2);
        }
        super::single_instance::ForwardOutcome::NoInstance => true,
    }
}

/// 无子命令启动：已有实例则转发并退出，否则返回 `true` 继续 GUI。
pub(crate) fn dispatch_main() -> bool {
    match super::single_instance::try_forward(None) {
        super::single_instance::ForwardOutcome::Forwarded => {
            println!("crossh is already running");
            false
        }
        super::single_instance::ForwardOutcome::Rejected(error) => {
            eprintln!("crossh: {error}");
            std::process::exit(2);
        }
        super::single_instance::ForwardOutcome::NoInstance => true,
    }
}

fn run_open_command(root: std::path::PathBuf) -> Result<(), String> {
    use crossh_session::protocol::WorkspaceMutateRequest;
    use crossh_session::workspace::{MutateOutcome, WorkspaceOp};

    block_on(async move {
        let addr = crossh_session::connect_configured()
            .await
            .map_err(|error| error.to_string())?;
        let mut client = crossh_session::Client::connect_to(&addr)
            .await
            .map_err(|error| error.to_string())?;
        let reply = client
            .workspace_mutate(WorkspaceMutateRequest {
                request_id: 1,
                expected_revision: None,
                op: WorkspaceOp::OpenProject { root },
            })
            .await
            .map_err(|error| error.to_string())?;
        match reply.outcome {
            MutateOutcome::Applied | MutateOutcome::Unchanged => Ok(()),
            MutateOutcome::Rejected | MutateOutcome::Conflict => Err(reply
                .error
                .map(|error| error.message)
                .unwrap_or_else(|| format!("workspace mutation {:?}", reply.outcome))),
        }
    })
}

pub(crate) fn run_daemon_command(action: DaemonAction) -> i32 {
    match action {
        // ponytail: 探测与连接收敛在单次 block_on 内，原先 status 分支占两次。
        DaemonAction::Status => block_on(daemon_status()),
        DaemonAction::Start => block_on(daemon_start()),
        DaemonAction::Stop => block_on(daemon_stop_cmd()),
        DaemonAction::RemoteOn { port, host } => block_on(remote_on(port, host)),
        DaemonAction::RemoteOff => block_on(remote_off()),
        DaemonAction::RemotePair { host } => remote_pair(host),
        DaemonAction::RemoteCode { host } => block_on(remote_code(host)),
    }
}

/// 开启局域网监听：凭证落盘后等 daemon 控制器实际绑定端口，再打印配对串。
async fn remote_on(port: Option<u16>, host: Option<String>) -> i32 {
    use crossh_session::remote as r;
    let port = port.unwrap_or(r::DEFAULT_LAN_PORT);
    if port == 0 {
        eprintln!("crossh daemon remote on: port must be non-zero");
        return 2;
    }
    if let Err(error) = crossh_session::ensure_daemon().await {
        eprintln!("crossh daemon remote on: {error}");
        return 1;
    }
    let cred = match r::generate_credentials(port) {
        Ok(cred) => cred,
        Err(error) => {
            eprintln!("crossh daemon remote on: {error}");
            return 1;
        }
    };
    let fingerprint = match cred.fingerprint() {
        Ok(f) => f,
        Err(error) => {
            eprintln!("crossh daemon remote on: {error}");
            return 1;
        }
    };
    r::clear_remote_error();
    if let Err(error) = r::save_daemon_credentials(&cred) {
        eprintln!("crossh daemon remote on: {error}");
        return 1;
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(root) = crossh_core::config::config_root() {
            if let Some(err) = r::load_remote_error_in(&root) {
                eprintln!("crossh daemon remote on: {err}");
                return 1;
            }
            if r::load_active_lan_in(&root)
                .is_some_and(|active| active.port == port && active.fingerprint == fingerprint)
            {
                let host = host
                    .clone()
                    .unwrap_or_else(|| r::preferred_lan_host_in(&root));
                match cred.pairing(&host) {
                    Ok(pair) => println!("{}", pair.format()),
                    Err(error) => {
                        eprintln!("crossh daemon remote on: {error}");
                        return 1;
                    }
                }
                return 0;
            }
        }
        if Instant::now() >= deadline {
            eprintln!("crossh daemon remote on: daemon did not enable LAN listener");
            return 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

async fn remote_off() -> i32 {
    use crossh_session::remote as r;
    if let Err(error) = r::clear_daemon_credentials() {
        eprintln!("crossh daemon remote off: {error}");
        return 1;
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let gone = crossh_core::config::config_root()
            .map(|root| r::load_active_lan_in(&root).is_none())
            .unwrap_or(true);
        if gone {
            println!("remote disabled");
            return 0;
        }
        if Instant::now() >= deadline {
            eprintln!("crossh daemon remote off: daemon did not close LAN listener");
            return 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn current_lan_pairing(host: Option<String>) -> Result<crossh_session::remote::Pairing, String> {
    let root = crossh_core::config::config_root().ok_or_else(|| "no config root".to_string())?;
    let cred = crossh_session::remote::load_daemon_credentials_in(&root)
        .filter(|cred| cred.enabled)
        .ok_or_else(|| "LAN listening is off (run `crossh daemon remote on`)".to_string())?;
    let active = crossh_session::remote::load_active_lan_in(&root)
        .ok_or_else(|| "daemon is not listening on LAN".to_string())?;
    let host = host.unwrap_or_else(|| crossh_session::remote::preferred_lan_host_in(&root));
    let pairing = cred.pairing(&host).map_err(|error| error.to_string())?;
    if pairing.fingerprint != active.fingerprint {
        return Err("credentials differ from active listener".to_string());
    }
    Ok(pairing)
}

fn remote_pair(host: Option<String>) -> i32 {
    match current_lan_pairing(host) {
        Ok(pairing) => {
            println!("{}", pairing.format());
            0
        }
        Err(error) => {
            eprintln!("crossh daemon remote pair: {error}");
            1
        }
    }
}

async fn remote_code(host: Option<String>) -> i32 {
    let pairing = match current_lan_pairing(host) {
        Ok(pairing) => pairing,
        Err(error) => {
            eprintln!("crossh daemon remote code: {error}");
            return 1;
        }
    };
    match crossh_session::publish_pairing_code(&pairing.format()).await {
        Ok(code) => {
            let minutes = (code.expires_in_seconds / 60).max(1);
            println!("{}  (valid for {minutes} minutes)", code.code);
            eprintln!(
                "pairing URI (including token) is stored temporarily by the pairing service; anyone with this code can run commands on this device"
            );
            0
        }
        Err(error) => {
            eprintln!("crossh daemon remote code: {error}");
            1
        }
    }
}

fn add_remote_binding(command: &str, name: String, pairing: Pairing) -> i32 {
    if name.is_empty() || name.contains(char::is_whitespace) {
        eprintln!("{command}: name must be non-empty without whitespace");
        return 2;
    }
    let mut cfg = crossh_session::remote::load_config().unwrap_or_default();
    cfg.add(crossh_session::remote::RemoteBinding::from_pairing(
        name.clone(),
        &pairing,
    ));
    if let Err(error) = crossh_session::remote::save_config(&cfg) {
        eprintln!("{command}: {error}");
        return 1;
    }
    println!("added {name}");
    0
}

pub(crate) fn run_remote_command(action: RemoteAction) -> i32 {
    use crossh_session::remote;
    match action {
        RemoteAction::Add { name, uri } => {
            let pairing = match Pairing::parse(&uri) {
                Ok(pairing) => pairing,
                Err(error) => {
                    eprintln!("crossh remote add: {error}");
                    return 2;
                }
            };
            add_remote_binding("crossh remote add", name, pairing)
        }
        RemoteAction::AddCode { name, code } => {
            if name.is_empty() || name.contains(char::is_whitespace) {
                eprintln!("crossh remote add-code: name must be non-empty without whitespace");
                return 2;
            }
            if !crossh_session::is_valid_pair_code(code.trim()) {
                eprintln!("crossh remote add-code: pairing code must be 4 digits");
                return 2;
            }
            let pairing = match block_on(crossh_session::redeem_pairing_code(&code)) {
                Ok(pairing) => pairing,
                Err(error) => {
                    eprintln!("crossh remote add-code: {error}");
                    return 1;
                }
            };
            add_remote_binding("crossh remote add-code", name, pairing)
        }
        RemoteAction::List => {
            let cfg = remote::load_config().unwrap_or_default();
            for binding in &cfg.remotes {
                let mark = if cfg.active.as_deref() == Some(binding.name.as_str()) {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{mark} {:<16} {}:{} {}",
                    binding.name, binding.host, binding.port, binding.fingerprint
                );
            }
            0
        }
        RemoteAction::Remove(name) => {
            let mut cfg = remote::load_config().unwrap_or_default();
            if !cfg.remove(&name) {
                eprintln!("crossh remote remove: unknown remote {name}");
                return 1;
            }
            if let Err(error) = remote::save_config(&cfg) {
                eprintln!("crossh remote remove: {error}");
                return 1;
            }
            println!("removed {name}");
            0
        }
        RemoteAction::Use(name) => {
            let mut cfg = remote::load_config().unwrap_or_default();
            cfg.active = match name.as_deref() {
                None | Some("local") => None,
                Some(name) => {
                    if !cfg.remotes.iter().any(|r| r.name == name) {
                        eprintln!("crossh remote use: unknown remote {name}");
                        return 1;
                    }
                    Some(name.to_string())
                }
            };
            if let Err(error) = remote::save_config(&cfg) {
                eprintln!("crossh remote use: {error}");
                return 1;
            }
            println!("using {}", cfg.active.as_deref().unwrap_or("local daemon"));
            0
        }
    }
}

async fn daemon_status() -> i32 {
    use crossh_session::DaemonState;
    match crossh_session::probe_daemon().await {
        DaemonState::Ready(addr) => daemon_ready_status(addr).await,
        DaemonState::Absent { stale } => daemon_absent_status(stale),
        DaemonState::Incompatible { message } => daemon_incompatible_status(&message),
    }
}

async fn daemon_ready_status(addr: crossh_session::instance::DaemonAddr) -> i32 {
    let connected = async {
        let mut client = crossh_session::Client::connect_to(&addr).await?;
        let sessions = client.list().await?;
        let workspace = client.workspace_get().await?;
        Ok::<_, std::io::Error>((sessions, workspace))
    }
    .await;
    match connected {
        Ok((sessions, workspace)) => {
            println!("running ({} sessions, port {})", sessions.len(), addr.port);
            let tabs = workspace
                .projects
                .iter()
                .map(|project| project.tabs.len())
                .sum::<usize>();
            let panes = workspace
                .projects
                .iter()
                .flat_map(|project| &project.tabs)
                .map(|tab| tab.layout.leaves().count())
                .sum::<usize>();
            println!(
                "workspace: {} projects, {} tabs, {} panes",
                workspace.projects.len(),
                tabs,
                panes
            );
            0
        }
        Err(error) => {
            eprintln!("crossh daemon: {error}");
            1
        }
    }
}

fn daemon_absent_status(stale: bool) -> i32 {
    let base = if stale {
        "not running (stale port file)"
    } else {
        "not running"
    };
    match crossh_session::workspace_store::read_daemon_error() {
        Some(reason) => println!("{base}: {reason}"),
        None => match crossh_session::workspace_store::workspace_format_too_new() {
            Some(found) => println!(
                "{base}: workspace format v{found} is newer than supported v{}; upgrade crossh",
                crossh_session::workspace::WORKSPACE_FORMAT_VERSION
            ),
            None => println!("{base}"),
        },
    }
    1
}

fn daemon_incompatible_status(message: &str) -> i32 {
    let found = {
        let rest = message.split("daemon ").nth(1).unwrap_or_default();
        rest.split(|c: char| !c.is_ascii_digit())
            .next()
            .filter(|digits| !digits.is_empty())
            .map(|digits| format!("v{digits}"))
            .unwrap_or_else(|| "unknown".to_string())
    };
    println!(
        "incompatible: found {found}, expected v{}; run crossh daemon stop",
        crossh_session::handshake::PROTOCOL_VERSION
    );
    1
}

async fn daemon_start() -> i32 {
    match crossh_session::ensure_daemon().await {
        Ok(addr) => {
            println!("started (port {})", addr.port);
            0
        }
        Err(error) => {
            eprintln!("crossh daemon: {error}");
            1
        }
    }
}

async fn daemon_stop_cmd() -> i32 {
    match crossh_session::daemon_stop().await {
        Ok(()) => {
            println!("stopped");
            0
        }
        Err(error) => {
            eprintln!("crossh daemon: {error}");
            1
        }
    }
}

pub(crate) fn run_ls_command() -> i32 {
    // ponytail: 连接与列表收敛在单次 block_on 内，原先占两次。
    block_on(async {
        let addr = match crossh_session::connect_configured().await {
            Ok(addr) => addr,
            Err(error) => {
                eprintln!("crossh ls: {error}");
                return 1;
            }
        };
        let mut client = match crossh_session::Client::connect_to(&addr).await {
            Ok(client) => client,
            Err(error) => {
                eprintln!("crossh ls: {error}");
                return 1;
            }
        };
        match client.list().await {
            Ok(sessions) => {
                println!(
                    "{:<8} {:<10} {:<5} {:<7} {:<8} {:<8} {:<8} CWD",
                    "ID", "ROLE", "ALIVE", "PROGRAM", "PROJECT", "TAB", "PANE"
                );
                for session in &sessions {
                    let id_or_dash = |id: Option<u64>| {
                        id.map(|id| id.to_string())
                            .unwrap_or_else(|| "-".to_string())
                    };
                    println!(
                        "{:<8} {:<10} {:<5} {:<7} {:<8} {:<8} {:<8} {}",
                        session.id,
                        crossh_session::role_of(session, client.client_id),
                        session.alive,
                        session.program.as_deref().unwrap_or("-"),
                        id_or_dash(session.project_id),
                        id_or_dash(session.tab_id),
                        id_or_dash(session.pane_id),
                        session.cwd.as_deref().unwrap_or("-"),
                    );
                }
                0
            }
            Err(error) => {
                eprintln!("crossh ls: {error}");
                1
            }
        }
    })
}

pub(crate) fn run_run_command(argv: &[String]) -> i32 {
    let mut out = std::io::stdout().lock();
    match block_on(crossh_session::run_command(argv, &mut out)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("crossh run: {error}");
            1
        }
    }
}

pub(crate) fn run_capture_command(id: &str) -> i32 {
    let mut out = std::io::stdout().lock();
    match block_on(crossh_session::capture_session(id, &mut out)) {
        Ok(_) => 0,
        Err(error) => {
            eprintln!("crossh capture: {error}");
            1
        }
    }
}
