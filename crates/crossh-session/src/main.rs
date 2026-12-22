//! `crossh-daemon` 装配入口：日志、locale、tokio 运行时、`run()`。
//!
//! 只做装配；协议/会话/单实例逻辑在库里（`crossh_session`）。

use crossh_session::Claim;
use crossh_session::claim_instance;

fn version_string() -> String {
    format!("crossh-daemon {}", env!("CARGO_PKG_VERSION"))
}

fn main() -> std::io::Result<()> {
    // `--version` 先行：不拉起日志/运行时。
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("{}", version_string());
        return Ok(());
    }
    // runtime 启动前设置进程环境：此时仍是单线程，无并发读写 env 竞态。
    set_locale();
    crossh_core::logging::init();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run())
}

fn set_locale() {
    if std::env::var_os("LANG").is_none() {
        // SAFETY: main 入口建 tokio runtime 之前调用，仍是单线程，无其他线程读写 env。
        unsafe { std::env::set_var("LANG", "en_US.UTF-8") };
    }
}

async fn run() -> std::io::Result<()> {
    let token = crossh_session::remote::new_token();
    let store = crossh_session::workspace_store::WorkspaceStore::default_store()
        .ok_or_else(|| std::io::Error::other("no config root"))?;
    // 格式保护必须发生在任何写入与端口发布之前。
    let workspace = match store.load() {
        Ok(workspace) => workspace,
        Err(error) => {
            let reason = error.to_string();
            crossh_session::workspace_store::write_daemon_error(&reason);
            log::error!("{reason}");
            return Err(std::io::Error::other(reason));
        }
    };
    // 认领失败必须留痕：`spawn_detached` 把 stdout/stderr 接了 null，只靠返回值
    // 的话，“已有 daemon 持锁”这种现场会彻底静默。
    let claim = match claim_instance(&token) {
        Ok(claim) => claim,
        Err(error) => {
            let reason = format!("daemon claim failed: {error}");
            crossh_session::workspace_store::write_daemon_error(&reason);
            log::error!("{reason}");
            return Err(std::io::Error::other(reason));
        }
    };
    match claim {
        // `lock` 必须随进程存活：它是"我是唯一 daemon"的凭证，drop 即释放。
        Claim::Owner {
            listener,
            lock: _lock,
        } => {
            log::info!("crossh-daemon owner on {}", listener.local_addr()?);
            crossh_session::workspace_store::clear_daemon_error();
            crossh_session::serve::run(
                tokio::net::TcpListener::from_std(listener).expect("tokio listener"),
                crossh_session::remote::spawn_lan_controller(),
                token,
                workspace,
                std::sync::Arc::new(store),
            )
            .await;
        }
        Claim::Existing(_addr) => {
            // 已有属主：直接退出，调用方接入既有实例（单实例语义）。
            // 不得删除属主的端口文件。
            Ok(())
        }
    }
}
