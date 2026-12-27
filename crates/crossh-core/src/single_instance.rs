//! 单实例复用：回环 TCP + 端口文件。
//!
//! 第二个进程把请求发给已在运行的首个实例后退出；
//! 无运行实例时返回 [`ForwardOutcome::NoInstance`]，调用方继续以主实例启动。
//! 主窗口（`instance.port`）、Git Viewer（`git.port`）、Note Viewer（`note.port`）
//! 共用同一机制，只是端口文件不同，经各自的 `try_forward_*` / `serve_*` 接入。
//!
//! 本模块零 `gpui` 依赖。线程到前台的投递桥（channel → `cx.spawn`
//! 前台循环）由调用方组装，`serve` 只接受 `Fn` 回调。
//!
//! 设计取舍（保持无聊、可测）：
//! - 只用 `std::net` 阻塞 IO + 一个 accept 线程，不引入新依赖；
//!   跨平台统一走 `127.0.0.1` 回环，避免 Unix socket / Windows 命名管道两套实现。
//! - 端口文件放在每用户缓存目录，避免 `/tmp` 多用户串扰；
//!   崩溃残留的过期文件无需清理——连接失败即视为无实例，新主实例直接覆盖。
//! - 本模块零 `gpui` 依赖。线程到前台的投递桥（channel → `cx.spawn`
//!   前台循环）由 `main` 组装，`serve` 只接受 `Fn` 回调。
//! - 同时启动的两个主实例后写者胜出，先写者成为收不到转发的孤儿窗口；
//!   窗口级去重不在本轮范围。
//! - 回环端口无认证：同机任意进程可请求打开目录。影响面限于打开目录与恢复
//!   用户自己的固定标签（含其自配 `default_command`），接受该风险。
//! - 非 UTF-8 路径：CLI 取参已是 `String`（`env::args` 有损），全链路按
//!   UTF-8 处理；根治需 `args_os` 重排 `parse_cli` 签名，暂不做。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 连接超时：主实例必然同机回环，超限即视为无实例。
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// 单连接读写超时：载荷仅一行路径，超限即丢弃该连接。
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// 请求行上限（含换行）：绝对路径远小于此值，超限按拒绝处理。
const MAX_REQUEST_BYTES: usize = 8192;
/// 第二行 PATH 转发的读取等待：旧客户端只发一行就等回包，
/// 短超时后按无 PATH 处理，避免按全额 `IO_TIMEOUT` 挂 2s。
const FORWARDED_PATH_TIMEOUT: Duration = Duration::from_millis(80);

/// 转发结果。
#[derive(Debug, PartialEq, Eq)]
pub enum ForwardOutcome {
    /// 已投递给运行中实例。
    Forwarded,
    /// 无运行中实例，调用方应以主实例启动。
    NoInstance,
    /// 运行中实例拒绝了请求（目录在其侧已失效等），不应再启动新实例。
    Rejected(String),
}

/// 主窗口端口文件路径：每用户缓存目录下的固定位置。
pub fn port_file_path() -> PathBuf {
    port_dir().join("instance.port")
}

/// Git Viewer 端口文件：与主窗口分文件，避免互相抢占。
pub fn git_port_file_path() -> PathBuf {
    port_dir().join("git.port")
}

/// Note Viewer 端口文件：与主窗口分文件，避免互相抢占。
pub fn note_port_file_path() -> PathBuf {
    port_dir().join("note.port")
}

/// 按目标派生 Git Viewer 端口文件：本地保持 `git.port`，远端按 `name:fingerprint`
/// 稳定哈希出独立端口文件，使不同目标互不聚焦、旧本地实例不受远端请求影响。
pub fn git_port_file_for(target_key: Option<&str>) -> PathBuf {
    match target_key {
        None => git_port_file_path(),
        Some(key) => port_dir().join(format!("git-remote-{}.port", target_hash(key))),
    }
}

/// 按目标派生 Note Viewer 端口文件（本地保持 `note.port`）。
pub fn note_port_file_for(target_key: Option<&str>) -> PathBuf {
    match target_key {
        None => note_port_file_path(),
        Some(key) => port_dir().join(format!("note-remote-{}.port", target_hash(key))),
    }
}

/// 目标键的稳定哈希（FNV-1a 64）：跨进程/重启一致，仅用于端口文件名。
fn target_hash(key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn port_dir() -> PathBuf {
    // ponytail: debug/release 共用端口文件会导致开发版无法与运行中的正式版并存；用 -dev 后缀隔离，够用，独立多开再加 flag。
    let suffix = if cfg!(debug_assertions) { "-dev" } else { "" };
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("crossh{suffix}"))
}

/// 把 CLI 原始路径解析为可打开的项目目录：相对路径相对 `cwd`，
/// 必须已存在且为目录，并经 `dunce::canonicalize` 规范化
/// （去掉 Windows `\\?\` 前缀，与 `local_paths` 保持一致）。
pub fn resolve_open_path(raw: &Path, cwd: &Path) -> Result<PathBuf, String> {
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    };
    if !joined.is_dir() {
        return Err(format!("not a directory: {}", joined.display()));
    }
    dunce::canonicalize(&joined)
        .map_err(|error| format!("cannot resolve {}: {error}", joined.display()))
}

/// 尝试把打开请求转发给运行中实例（`None` 表示裸 `crossh` 的仅聚焦）。
pub fn try_forward(request: Option<&Path>) -> ForwardOutcome {
    try_forward_to(&port_file_path(), request)
}

/// 把 Git Viewer 打开请求转发给已在运行的 `crossh-git` 实例。
pub fn try_forward_git(cwd: &Path) -> ForwardOutcome {
    try_forward_to(&git_port_file_path(), Some(cwd))
}

/// 把 Git Viewer 请求转发到显式端口文件（目标隔离入口）。
pub fn try_forward_git_to(port_file: &Path, cwd: &Path) -> ForwardOutcome {
    try_forward_to(port_file, Some(cwd))
}

/// 把远端 Git 路径转发到该目标专属端口文件：不做本机路径解析/存在性检查。
pub fn try_forward_git_remote(port_file: &Path, remote_path: &str) -> ForwardOutcome {
    if let Err(message) = crate::process::validate_remote_path(remote_path) {
        return ForwardOutcome::Rejected(message);
    }
    try_forward_line_to(port_file, Some(remote_path))
}

/// 把 Note Viewer 打开请求转发给已在运行的 `crossh-note` 实例。
pub fn try_forward_note() -> ForwardOutcome {
    try_forward_to(&note_port_file_path(), None)
}

/// 把 Note Viewer 聚焦请求转发到显式端口文件（目标隔离入口）。
pub fn try_forward_note_to(port_file: &Path) -> ForwardOutcome {
    try_forward_to(port_file, None)
}

fn try_forward_to(port_file: &Path, request: Option<&Path>) -> ForwardOutcome {
    let request = request.map(|path| path.as_os_str().to_string_lossy().into_owned());
    try_forward_line_to(port_file, request.as_deref())
}

fn try_forward_line_to(port_file: &Path, request: Option<&str>) -> ForwardOutcome {
    let Some(port) = read_port(port_file) else {
        return ForwardOutcome::NoInstance;
    };
    let address: SocketAddr = match format!("127.0.0.1:{port}").parse() {
        Ok(address) => address,
        Err(_) => return ForwardOutcome::NoInstance,
    };
    let Ok(stream) = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) else {
        // 端口文件过期（主实例已崩溃）：视为无实例，调用方接管。
        return ForwardOutcome::NoInstance;
    };
    if stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .and(stream.set_write_timeout(Some(IO_TIMEOUT)))
        .is_err()
    {
        return ForwardOutcome::NoInstance;
    }
    let stream = match write_request(stream, request) {
        Ok(stream) => stream,
        Err(_) => return ForwardOutcome::NoInstance,
    };
    match read_reply(&stream) {
        // 连接已建立且发送成功后应答丢失：主实例大概率已收到请求，
        // 按已转发处理，避免再起一个窗口造成重复打开。
        None => ForwardOutcome::Forwarded,
        Some(reply) if reply == "ok" => ForwardOutcome::Forwarded,
        Some(reply) => ForwardOutcome::Rejected(
            reply
                .strip_prefix("err ")
                .unwrap_or("request rejected")
                .to_string(),
        ),
    }
}

fn write_request(mut stream: TcpStream, request: Option<&str>) -> std::io::Result<TcpStream> {
    let mut payload = request.unwrap_or_default().to_string();
    payload.push('\n');
    // 第二行：发送方合并后 PATH（新协议）；旧服务端只读首行，天然兼容。
    payload.push_str(&crate::env::effective_path().to_string_lossy());
    payload.push('\n');
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(stream)
}

fn read_reply(stream: &TcpStream) -> Option<String> {
    read_line(stream, MAX_REQUEST_BYTES)
}

/// 以主实例身份启动监听：绑定回环随机端口、落盘端口文件、派生 accept 线程。
/// `on_request` 在监听线程被调用（`Some` 为目录，`None` 为仅聚焦），
/// 调用方负责转交到 UI 线程；返回前监听已就绪，可立即接受转发。
pub fn serve(on_request: impl Fn(Option<PathBuf>) + Send + 'static) -> std::io::Result<()> {
    serve_to(port_file_path(), on_request)
}

/// 以 Git 主实例身份监听：`None` 请求不该出现，收到时直接忽略。
pub fn serve_git(on_request: impl Fn(PathBuf) + Send + 'static) -> std::io::Result<()> {
    serve_git_at(git_port_file_path(), false, on_request)
}

/// 以 Git 主实例身份监听显式端口文件；`remote=true` 时请求路径按远端字符串校验，
/// 不要求本机绝对路径/目录存在。
pub fn serve_git_at(
    port_file: PathBuf,
    remote: bool,
    on_request: impl Fn(PathBuf) + Send + 'static,
) -> std::io::Result<()> {
    serve_to_with_mode(
        port_file,
        RequestMode::from_remote(remote),
        move |request| {
            if let Some(directory) = request {
                on_request(directory);
            }
        },
    )
}

/// 以 Note 主实例身份监听：载荷无意义，任何请求都视为聚焦。
pub fn serve_note(on_request: impl Fn() + Send + 'static) -> std::io::Result<()> {
    serve_note_at(note_port_file_path(), false, on_request)
}

/// 以 Note 主实例身份监听显式端口文件（远端目标每目标独立端口）。
pub fn serve_note_at(
    port_file: PathBuf,
    remote: bool,
    on_request: impl Fn() + Send + 'static,
) -> std::io::Result<()> {
    serve_to_with_mode(port_file, RequestMode::from_remote(remote), move |_| {
        on_request()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestMode {
    Local,
    Remote,
}

impl RequestMode {
    fn from_remote(remote: bool) -> Self {
        if remote { Self::Remote } else { Self::Local }
    }
}

fn serve_to(
    port_file: PathBuf,
    on_request: impl Fn(Option<PathBuf>) + Send + 'static,
) -> std::io::Result<()> {
    serve_to_with_mode(port_file, RequestMode::Local, on_request)
}

fn serve_to_with_mode(
    port_file: PathBuf,
    mode: RequestMode,
    on_request: impl Fn(Option<PathBuf>) + Send + 'static,
) -> std::io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    if let Some(parent) = port_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&port_file, port.to_string())?;
    std::thread::spawn(move || accept_loop(listener, mode, &on_request));
    Ok(())
}

fn accept_loop(listener: TcpListener, mode: RequestMode, on_request: &impl Fn(Option<PathBuf>)) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        handle_connection(stream, mode, on_request);
    }
}

fn handle_connection(
    mut stream: TcpStream,
    mode: RequestMode,
    on_request: &impl Fn(Option<PathBuf>),
) {
    if stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .and(stream.set_write_timeout(Some(IO_TIMEOUT)))
        .is_err()
    {
        return;
    }
    let reply = match read_and_validate(&stream, mode) {
        Ok(request) => {
            on_request(request);
            "ok\n".to_string()
        }
        Err(message) => format!("err {message}\n"),
    };
    let _ = stream.write_all(reply.as_bytes());
}

/// 读取一行请求并校验：空行表示仅聚焦；本地模式要求非空必须是绝对路径且仍为目录；
/// 远端模式（目标专属端口文件）只拒绝控制字符，路径存在性由远端 daemon 判定。
/// 第二行（新客户端才有）是发送方合并后 PATH：合入本进程后再校验首行，
/// 让常驻首实例也能找到第二实例侧的 brew 路径；旧客户端无第二行，
/// 短超时后按无 PATH 处理，首行语义不变。
fn read_and_validate(stream: &TcpStream, mode: RequestMode) -> Result<Option<PathBuf>, String> {
    let line = read_line(stream, MAX_REQUEST_BYTES).ok_or("request read failed")?;
    let _ = stream.set_read_timeout(Some(FORWARDED_PATH_TIMEOUT));
    let forwarded = read_line(stream, MAX_REQUEST_BYTES);
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    if let Some(path_value) = forwarded.filter(|s| !s.is_empty()) {
        let merged = crate::env::effective_path_for(std::ffi::OsStr::new(&path_value));
        // SAFETY: 同进程多线程只读 PATH（子进程 spawn 时读），短暂写后即恢复一致；
        // 转发只做合并放大，不删减已有目录。
        unsafe {
            std::env::set_var("PATH", merged);
        }
    }
    if line.is_empty() {
        return Ok(None);
    }
    if mode == RequestMode::Remote {
        if line
            .chars()
            .any(|c| matches!(c, '\n' | '\r' | '\0') || c.is_control())
        {
            return Err("remote path contains control characters".to_string());
        }
        return Ok(Some(PathBuf::from(line)));
    }
    let path = PathBuf::from(line);
    if !path.is_absolute() {
        return Err("path must be absolute".to_string());
    }
    if !path.is_dir() {
        return Err(format!("not a directory: {}", path.display()));
    }
    dunce::canonicalize(&path)
        .map_err(|_| format!("cannot resolve {}", path.display()).to_string())
        .map(Some)
}

/// 读取到换行符为止的一行（去尾部换行，容忍 CRLF 的 `\r`），超限或失败返回 `None`。
fn read_line(mut stream: &TcpStream, cap: usize) -> Option<String> {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if bytes.len() >= cap {
            return None;
        }
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                bytes.push(byte[0]);
            }
            Err(_) => return None,
        }
    }
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    String::from_utf8(bytes).ok()
}

fn read_port(port_file: &Path) -> Option<u16> {
    std::fs::read_to_string(port_file).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "crossh-single-instance-{name}-{}",
            std::process::id()
        ))
    }

    fn port_file(name: &str) -> PathBuf {
        test_dir(name).join("instance.port")
    }

    #[test]
    fn resolve_open_path_accepts_existing_directories() {
        let root = test_dir("resolve");
        let existing = root.join("proj");
        std::fs::create_dir_all(&existing).expect("test directory should be created");

        assert_eq!(
            resolve_open_path(&existing, &root),
            Ok(dunce::canonicalize(&existing).unwrap())
        );
        assert_eq!(
            resolve_open_path(Path::new("proj"), &root),
            Ok(dunce::canonicalize(&existing).unwrap())
        );

        std::fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    #[test]
    fn resolve_open_path_rejects_files_and_missing_paths() {
        let root = test_dir("reject");
        std::fs::create_dir_all(&root).expect("test directory should be created");
        let file = root.join("file");
        std::fs::write(&file, b"not a directory").expect("test file should be created");

        assert!(resolve_open_path(&file, &root).is_err());
        assert!(resolve_open_path(&root.join("missing"), &root).is_err());
        assert!(resolve_open_path(Path::new("missing"), &root).is_err());

        std::fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    #[test]
    fn forward_without_port_file_reports_no_instance() {
        let file = port_file("absent");
        let _ = std::fs::remove_file(&file);
        assert_eq!(try_forward_to(&file, None), ForwardOutcome::NoInstance);
    }

    #[test]
    fn forward_with_stale_port_file_reports_no_instance() {
        let file = port_file("stale");
        std::fs::create_dir_all(file.parent().unwrap()).expect("test dir should be created");
        // 特权端口同机必然连接失败，模拟崩溃残留的过期端口文件。
        std::fs::write(&file, "1").expect("stale port file should be written");
        assert_eq!(try_forward_to(&file, None), ForwardOutcome::NoInstance);
        std::fs::remove_dir_all(test_dir("stale")).expect("test directory should be removed");
    }

    #[test]
    fn serve_and_forward_round_trip_delivers_directory() {
        let root = test_dir("roundtrip");
        let project = root.join("proj");
        std::fs::create_dir_all(&project).expect("test directory should be created");
        let (sender, receiver) = mpsc::channel();

        serve_to(port_file("roundtrip"), move |request| {
            sender.send(request).expect("test receiver should be alive");
        })
        .expect("test server should start");

        let canonical = dunce::canonicalize(&project).unwrap();
        assert_eq!(
            try_forward_to(&port_file("roundtrip"), Some(&canonical)),
            ForwardOutcome::Forwarded
        );
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("request should arrive"),
            Some(canonical)
        );

        std::fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    #[test]
    fn serve_and_forward_round_trip_supports_focus_only() {
        let (sender, receiver) = mpsc::channel();
        serve_to(port_file("focus"), move |request| {
            sender.send(request).expect("test receiver should be alive");
        })
        .expect("test server should start");

        assert_eq!(
            try_forward_to(&port_file("focus"), None),
            ForwardOutcome::Forwarded
        );
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("request should arrive"),
            None
        );

        std::fs::remove_dir_all(test_dir("focus")).expect("test directory should be removed");
    }

    #[test]
    fn serve_rejects_non_directories() {
        serve_to(port_file("reject-conn"), |_| {
            panic!("invalid request must not reach the callback");
        })
        .expect("test server should start");

        match try_forward_to(
            &port_file("reject-conn"),
            Some(Path::new("/definitely/not/a/dir")),
        ) {
            ForwardOutcome::Rejected(_) => {}
            outcome => panic!("expected rejection, got {outcome:?}"),
        }

        std::fs::remove_dir_all(test_dir("reject-conn")).expect("test directory should be removed");
    }

    #[test]
    fn serve_tolerates_crlf_line_endings() {
        let root = test_dir("crlf");
        let project = root.join("proj");
        std::fs::create_dir_all(&project).expect("test directory should be created");
        let (sender, receiver) = mpsc::channel();
        serve_to(port_file("crlf"), move |request| {
            sender.send(request).expect("test receiver should be alive");
        })
        .expect("test server should start");

        // 绕过 `try_forward_to` 的规范写入，直接发 CRLF 行尾。
        let port: u16 = std::fs::read_to_string(port_file("crlf"))
            .expect("port file should exist")
            .trim()
            .parse()
            .expect("port file should hold a port");
        let canonical = dunce::canonicalize(&project).unwrap();
        let mut stream =
            TcpStream::connect(format!("127.0.0.1:{port}")).expect("test server should accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout should apply");
        stream
            .write_all(format!("{}\r\n", canonical.display()).as_bytes())
            .expect("request should send");
        assert_eq!(
            read_line(&stream, MAX_REQUEST_BYTES),
            Some("ok".to_string())
        );
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("request should arrive"),
            Some(canonical)
        );

        std::fs::remove_dir_all(&root).expect("test directory should be removed");
    }

    // 兼容说明：viewer 端口文件名（git.port / note.port / instance.port）由
    // port_file_path 系函数名保证，不再用快照断言锁文件名。

    #[test]
    fn target_port_files_are_stable_and_isolated() {
        let local_git = git_port_file_for(None);
        let local_note = note_port_file_for(None);
        assert_eq!(local_git, git_port_file_path());
        assert_eq!(local_note, note_port_file_path());
        let a = git_port_file_for(Some("mac:aaaa"));
        let a_again = git_port_file_for(Some("mac:aaaa"));
        let b = git_port_file_for(Some("mac:bbbb"));
        let other = git_port_file_for(Some("linux:aaaa"));
        assert_eq!(a, a_again);
        assert_ne!(a, local_git);
        assert_ne!(a, b);
        assert_ne!(a, other);
        assert_ne!(
            git_port_file_for(Some("mac:aaaa")),
            note_port_file_for(Some("mac:aaaa"))
        );
    }

    #[test]
    fn remote_serve_accepts_path_missing_on_client_and_isolates_from_local_port() {
        let root = test_dir("remote-roundtrip");
        let port_file_local = root.join("git-remote-test.port");
        let (sender, receiver) = mpsc::channel();
        serve_git_at(port_file_local.clone(), true, move |path| {
            sender.send(path).expect("test receiver should be alive");
        })
        .expect("remote test server should start");

        // 远端路径在客户端本机不存在、也不是本机绝对目录：仍应被转发/接受。
        let remote_path = "/remote/device/does-not-exist";
        assert_eq!(
            try_forward_git_remote(&port_file_local, remote_path),
            ForwardOutcome::Forwarded
        );
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("request should arrive"),
            PathBuf::from(remote_path)
        );
        // 另一目标的端口文件（不同哈希/本地 git.port）不会投递到这个实例。
        assert_eq!(
            try_forward_git_remote(&root.join("git-remote-other.port"), remote_path),
            ForwardOutcome::NoInstance
        );
        // 控制字符在发送侧就被拒绝。
        assert!(matches!(
            try_forward_git_remote(&port_file_local, "/re\npo"),
            ForwardOutcome::Rejected(_)
        ));
        std::fs::remove_dir_all(&root).expect("test directory should be removed");
    }
}
