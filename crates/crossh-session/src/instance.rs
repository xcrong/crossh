//! 单实例与令牌载体：身份锁 + 端口文件。
//!
//! - 身份锁（`daemon.lock`）：OS 排他锁，进程退出即释放。它是"同一时刻只有
//!   一个 daemon"的唯一保证——端口文件会被误删/覆盖，锁不会。
//! - 端口文件（`daemon.port`）只承担"发现"职责：客户端读它拿到 port+token。
//! - `daemon.port` 与 `instance.port` / `git.port` / `note.port` 互不影响：
//!   新文件名 + 新解析函数，不动既有三份文件的读取路径（D4，任务 5.3）。
//! - 端口文件用 `create_new` 独占创建；令牌与端口同文件；Unix 下目录 `0700`、
//!   文件 `0600`；Windows 依赖每用户目录默认 ACL（`#[cfg(unix)]` 分支）。
//! - 只有"拒绝连接"才证明端口上没有监听者（见 [`port_is_dead`]）：超时等未知
//!   错误 MUST NOT 删端口文件、MUST NOT 另起 daemon——误判死亡会拉起第二个
//!   daemon，两个实例各自持有会话并互踩同一份 `workspace.json`。

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 端口探活的连接超时：Unix 回环拒绝连接是即时的；Windows 连接被关闭的
/// loopback 端口会重传 SYN 约 2 秒后才返回 `ConnectionRefused`，超时过短会
/// 得到 `TimedOut` 并被误判为「对端可能还活着」。5 秒留足系统报拒绝连接的预算。
#[cfg(windows)]
pub(crate) const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(not(windows))]
pub(crate) const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// daemon 端口文件名（与 `instance.port` 区分，避免旧版残留被误读）。
pub const DAEMON_PORT_FILE: &str = "daemon.port";

/// daemon 身份锁文件名：同一时刻只允许一个 daemon 持有。
pub const DAEMON_LOCK_FILE: &str = "daemon.lock";

fn cache_root() -> PathBuf {
    // 测试钩子：集成测试用临时目录隔离，不碰用户真实缓存。
    if let Some(dir) = std::env::var_os("CROSSH_CACHE_DIR") {
        return PathBuf::from(dir);
    }
    let suffix = if cfg!(debug_assertions) { "-dev" } else { "" };
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("crossh{suffix}"))
}

/// daemon 专用子目录（不是共享的 `port_dir`，见 D4）。
pub fn daemon_dir() -> PathBuf {
    cache_root().join("daemon")
}

/// `daemon.port` 完整路径。
pub fn daemon_port_file_path() -> PathBuf {
    daemon_dir().join(DAEMON_PORT_FILE)
}

/// 端口文件内容：`{port}\n{token}\n`。令牌只从文件读取，不落日志。
///
/// `host` 与 `tls_fingerprint` 仅用于远端直连；本机发现恒为 `127.0.0.1` + `None`。
#[derive(Clone, PartialEq, Eq)]
pub struct DaemonAddr {
    pub host: String,
    pub port: u16,
    pub token: String,
    pub tls_fingerprint: Option<String>,
}

impl std::fmt::Debug for DaemonAddr {
    /// 手写脱敏：token 与指纹不进入日志。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonAddr")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .field(
                "tls_fingerprint",
                &self.tls_fingerprint.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl DaemonAddr {
    pub fn local(port: u16, token: impl Into<String>) -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port,
            token: token.into(),
            tls_fingerprint: None,
        }
    }

    pub fn is_remote(&self) -> bool {
        self.tls_fingerprint.is_some()
    }

    pub fn socket_addr(&self) -> std::io::Result<SocketAddr> {
        use std::net::ToSocketAddrs;
        (self.host.as_str(), self.port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "cannot resolve host")
            })
    }
}

pub fn read_daemon_addr() -> Option<DaemonAddr> {
    read_addr_in(&daemon_dir())
}

fn read_addr_in(dir: &Path) -> Option<DaemonAddr> {
    let text = std::fs::read_to_string(dir.join(DAEMON_PORT_FILE)).ok()?;
    parse_daemon_addr(&text)
}

fn parse_daemon_addr(text: &str) -> Option<DaemonAddr> {
    let mut lines = text.lines();
    let port: u16 = lines.next()?.trim().parse().ok()?;
    let token = lines.next()?.trim().to_string();
    if token.is_empty() {
        return None;
    }
    Some(DaemonAddr::local(port, token))
}

/// 独占创建端口文件（`create_new`）：文件已存在即 `AlreadyExists`。
/// daemon 自检发现文件被误删时也用它重新登记。
pub(crate) fn write_daemon_addr(port: u16, token: &str) -> std::io::Result<()> {
    write_addr_in(&daemon_dir(), port, token)
}

fn write_addr_in(dir: &Path, port: u16, token: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = dir.join(DAEMON_PORT_FILE);
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    // 建文件即 `0600`：赢家 `write_all` 落盘前的窗口里文件也不对外可见。
    #[cfg(unix)]
    opts.mode(0o600);
    let mut f = opts.open(&path)?;
    f.write_all(format!("{port}\n{token}\n").as_bytes())?;
    f.sync_all()?;
    Ok(())
}

/// 原子占位结果。
#[derive(Debug)]
pub enum Claim {
    /// 本进程成为属主：已绑定 `listener` 并落盘。
    /// `lock` 必须随进程存活：它就是"我是唯一 daemon"的凭证。
    Owner { listener: TcpListener, lock: File },
    /// 已有属主在运行：返回其地址，调用方应接入而不是再占位。
    Existing(DaemonAddr),
}

/// 端口探活三态：只有 `Dead` 允许删端口文件。
enum PortProbe {
    /// 有人监听：既有属主，接入即可。
    Alive,
    /// 确认无监听者（拒绝连接）：端口文件是陈旧残留。
    Dead,
    /// 结果未知（超时等）：对端可能还活着，不删文件、不抢身份。
    Unknown(std::io::Error),
}

/// 只有"拒绝连接"证明端口上没有监听者。超时/路由不可达/权限等一律按未知处理：
/// 把未知当死亡会删掉活 daemon 的端口文件并拉起第二个 daemon。
pub(crate) fn port_is_dead(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::ConnectionRefused
}

fn probe_port(addr: &DaemonAddr) -> PortProbe {
    let parsed = match addr.socket_addr() {
        Ok(parsed) => parsed,
        Err(error) => return PortProbe::Unknown(error),
    };
    match TcpStream::connect_timeout(&parsed, PROBE_CONNECT_TIMEOUT) {
        Ok(_) => PortProbe::Alive,
        Err(error) if port_is_dead(&error) => PortProbe::Dead,
        Err(error) => PortProbe::Unknown(error),
    }
}

/// 抢身份锁：拿不到（`WouldBlock`）说明已有活 daemon，直接失败。
fn acquire_lock(dir: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join(DAEMON_LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "another crossh-daemon already holds the daemon lock",
        )),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// 尝试成为会话属主。`token` 为本进程生成的随机令牌。
///
/// 顺序即信任边界：先按端口文件认人（能连上就接入），再抢身份锁（拿不到就
/// 退出），最后才落自己的端口文件。端口文件被误删时锁仍然拦得住第二个 daemon。
pub fn claim_instance(token: &str) -> std::io::Result<Claim> {
    claim_in(&daemon_dir(), token)
}

fn claim_in(dir: &Path, token: &str) -> std::io::Result<Claim> {
    std::fs::create_dir_all(dir)?;
    let mut lock_error = None;
    for _ in 0..4 {
        if let Some(addr) = read_addr_in(dir) {
            match probe_port(&addr) {
                PortProbe::Alive => return Ok(Claim::Existing(addr)),
                // 只删自己探活过、且确认无监听者的地址：期间新主人若已重写
                // 文件则不动（条件删除比对 port+token）。
                PortProbe::Dead => {
                    remove_addr_if_matches_in(dir, &addr);
                }
                PortProbe::Unknown(error) => return Err(error),
            }
        }
        let lock = match acquire_lock(dir) {
            Ok(lock) => lock,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                // 锁被“正在退出的 daemon”短暂占用（它先删端口文件再退出）：
                // 等它退出再试；属主一直活着时最终仍以锁错误失败。
                lock_error = Some(error);
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(error) => return Err(error),
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        // tokio `from_std` 要求非阻塞（daemon run 在 tokio 内转换）。
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        match write_addr_in(dir, port, token) {
            Ok(()) => return Ok(Claim::Owner { listener, lock }),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // 别的进程刚写好端口文件（半截/刚落盘）：让出锁，下一轮重新探测。
                drop(lock);
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
    Err(lock_error.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AddrInUse, "daemon already running")
    }))
}

/// 条件删除：只有文件内容仍等于 `expected`（端口+令牌都相等）才删。
/// 收窄 ABA 窗口：值比对一致才删；读比对→unlink 非原子，仍有极小竞态。
pub fn remove_port_file_if_matches(expected: &DaemonAddr) -> bool {
    remove_addr_if_matches_in(&daemon_dir(), expected)
}

fn remove_addr_if_matches_in(dir: &Path, expected: &DaemonAddr) -> bool {
    match read_addr_in(dir) {
        Some(current) if current == *expected => {
            let _ = std::fs::remove_file(dir.join(DAEMON_PORT_FILE));
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    /// 每个用例独占一个临时 daemon 目录：不碰用户真实缓存，也不会被本机
    /// 正在运行的 daemon 的身份锁干扰。
    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "crossh-daemon-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_roundtrip() {
        // 端口文件解析合一：合法往返 + 空令牌/坏端口拒绝（同一信任边界）。
        for (text, expect) in [
            ("1234\nabc\n", Some((1234, "abc"))),
            ("1234\n\n", None),
            ("notaport\nabc\n", None),
            ("", None),
        ] {
            match expect {
                Some((port, token)) => {
                    let addr = parse_daemon_addr(text).expect("valid addr");
                    assert_eq!(addr.port, port);
                    assert_eq!(addr.token, token);
                }
                None => assert!(parse_daemon_addr(text).is_none(), "input={text:?}"),
            }
        }
    }

    #[test]
    fn only_connection_refused_counts_as_dead() {
        // 误判死亡的代价是双 daemon：只有"拒绝连接"能证明端口上没有监听者。
        assert!(port_is_dead(&std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused
        )));
        for kind in [
            std::io::ErrorKind::TimedOut,
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::Other,
        ] {
            assert!(!port_is_dead(&std::io::Error::from(kind)), "{kind:?}");
        }
    }

    #[test]
    fn probe_port_classifies_real_sockets() {
        // 真正的信任边界：真实 socket 上的分类，而不是合成 io::Error。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = DaemonAddr::local(listener.local_addr().unwrap().port(), "t");
        assert!(matches!(probe_port(&addr), PortProbe::Alive));
        drop(listener);
        // 监听者退出 → 拒绝连接 → 只有这一种才算“端口已死”。
        assert!(matches!(probe_port(&addr), PortProbe::Dead));
    }

    #[test]
    fn concurrent_claim_exactly_one_owner() {
        // 可确定复现：并发 N 次占位，恰好一次胜出，其余要么接入、要么被锁拒绝。
        let dir = temp_dir("concurrent");
        let n = 8;
        let handles: Vec<_> = (0..n)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || claim_in(&dir, &format!("tok-{i}")))
            })
            .collect();
        let mut owners = 0;
        let mut others = 0;
        // 属主必须活到全部 join 结束：提前释放锁/监听会让后面的线程重新认领。
        let mut held = Vec::new();
        for handle in handles {
            match handle.join().expect("claim thread") {
                Ok(Claim::Owner { listener, lock }) => {
                    owners += 1;
                    held.push((listener, lock));
                }
                Ok(Claim::Existing(_)) | Err(_) => others += 1,
            }
        }
        assert_eq!(owners, 1, "owners={owners} others={others}");
        assert_eq!(owners + others, n);
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_daemon_is_reused_instead_of_claimed() {
        let dir = temp_dir("existing");
        let Claim::Owner { listener, lock } = claim_in(&dir, "tok-owner").expect("owner") else {
            panic!("first claim must own");
        };
        // 第二个进程读到端口文件且能连上 → 接入既有实例，不抢身份锁。
        let second = claim_in(&dir, "tok-second").expect("second claim");
        assert!(matches!(second, Claim::Existing(_)), "got {second:?}");
        drop((listener, lock));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_daemon_is_refused_after_port_file_is_deleted() {
        // 回归：客户端误判死亡会删掉活 daemon 的端口文件；旧实现随后拉起第二个
        // daemon，两个实例各自持有会话并互踩 workspace.json。身份锁必须拦住。
        let dir = temp_dir("orphan");
        let owner = claim_in(&dir, "tok-owner").expect("owner");
        let _ = std::fs::remove_file(dir.join(DAEMON_PORT_FILE));

        let second = claim_in(&dir, "tok-second");
        // 必须是被身份锁拦下（AddrInUse），而不是别的错误路径。
        assert!(
            matches!(&second, Err(error) if error.kind() == std::io::ErrorKind::AddrInUse),
            "持有身份锁时不得出现第二个 daemon: {second:?}"
        );

        // 属主退出 → 锁释放 → 可以重新认领。
        drop(owner);
        let third = claim_in(&dir, "tok-third").expect("lock released");
        assert!(matches!(third, Claim::Owner { .. }), "got {third:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn port_file_is_0600_when_created_here() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("perm");
        write_addr_in(&dir, 1234, "perm-check-token").unwrap();
        let mode = std::fs::metadata(dir.join(DAEMON_PORT_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
