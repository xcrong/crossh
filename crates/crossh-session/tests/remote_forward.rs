//! 远端端口转发真实 daemon/TLS 集成测试：临时配置/缓存目录与随机回环端口。

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossh_session::handshake::{
    ErrorPayload, HandshakeOk, HandshakeRequest, PROTOCOL_VERSION, capabilities,
};
use crossh_session::instance::DaemonAddr;
use crossh_session::port_forward::{ForwardEvent, ForwardJob, run_port_forward};
use crossh_session::protocol::{
    ForwardOpenRequest, ListReply, MAX_FRAME, MessageKind, decode_frame, encode_frame,
};
use crossh_session::remote::{
    self, DaemonCredentials, DaemonStream, PortForwardRule, RemoteBinding,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream as AsyncTcpStream;
use tokio::sync::{mpsc, watch};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

struct CaptureLogger(Arc<Mutex<Vec<String>>>);

impl log::Log for CaptureLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        if let Ok(mut logs) = self.0.lock() {
            logs.push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

struct TestRoot(PathBuf);

impl TestRoot {
    fn new() -> Self {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "crossh-remote-forward-{}-{suffix}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Daemon {
    cache: PathBuf,
    cred: DaemonCredentials,
    child: Option<Child>,
}

impl Daemon {
    fn spawn_with_config(config: &Path, cache: PathBuf, cred: DaemonCredentials) -> Self {
        std::fs::create_dir_all(&cache).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_crossh-daemon"))
            .env("CROSSH_CONFIG_DIR", config)
            .env("CROSSH_CACHE_DIR", &cache)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn crossh-daemon");
        let mut daemon = Self {
            cache,
            cred,
            child: Some(child),
        };
        daemon.wait_ready();
        daemon
    }

    fn wait_ready(&mut self) {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.cred.port));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                panic!("daemon exited before becoming ready: {status}");
            }
            if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok()
                && self.cache.join("daemon").join("daemon.port").is_file()
            {
                return;
            }
            if Instant::now() >= deadline {
                panic!(
                    "daemon LAN listener never became ready on {}",
                    self.cred.port
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn loopback_addr(&self) -> (u16, String) {
        let path = self.cache.join("daemon").join("daemon.port");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let mut lines = text.lines();
                if let (Some(port), Some(token)) = (lines.next(), lines.next())
                    && let Ok(port) = port.trim().parse::<u16>()
                    && TcpStream::connect(("127.0.0.1", port)).is_ok()
                {
                    return (port, token.trim().to_string());
                }
            }
            if Instant::now() >= deadline {
                panic!("daemon loopback port file never appeared");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn binding(&self, name: &str) -> RemoteBinding {
        RemoteBinding {
            name: name.to_string(),
            host: "127.0.0.1".to_string(),
            port: self.cred.port,
            fingerprint: self.cred.fingerprint().unwrap(),
            token: self.cred.token.clone(),
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

async fn read_async_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<(MessageKind, Vec<u8>)> {
    let mut head = [0u8; 5];
    reader.read_exact(&mut head).await?;
    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad frame length",
        ));
    }
    let mut whole = vec![0u8; 4 + len];
    whole[..5].copy_from_slice(&head);
    reader.read_exact(&mut whole[5..]).await?;
    decode_frame(&whole).map_err(io::Error::other)
}

async fn send_async_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    kind: MessageKind,
    payload: &[u8],
) -> io::Result<()> {
    writer.write_all(&encode_frame(kind, payload)?).await?;
    writer.flush().await
}

async fn hello_and_read<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    token: &str,
    caps: &[&str],
) -> (MessageKind, Vec<u8>) {
    let hello = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: caps.iter().map(|cap| cap.to_string()).collect(),
        token: token.to_string(),
    };
    send_async_frame(
        writer,
        MessageKind::Hello,
        &serde_json::to_vec(&hello).unwrap(),
    )
    .await
    .unwrap();
    read_async_frame(reader).await.unwrap()
}

async fn handshake_ok<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    token: &str,
    caps: &[&str],
) -> HandshakeOk {
    let (kind, payload) = hello_and_read(reader, writer, token, caps).await;
    assert_eq!(kind, MessageKind::Welcome);
    serde_json::from_slice(&payload).unwrap()
}

async fn open_tls(addr: &DaemonAddr) -> (ReadHalf<DaemonStream>, WriteHalf<DaemonStream>) {
    let stream = remote::connect_stream(addr).await.unwrap();
    tokio::io::split(stream)
}

async fn expect_error<R: AsyncRead + Unpin>(reader: &mut R) -> ErrorPayload {
    let (kind, payload) = read_async_frame(reader).await.unwrap();
    assert_eq!(kind, MessageKind::Error);
    serde_json::from_slice(&payload).unwrap()
}

async fn expect_list_ok<R: AsyncRead + Unpin>(reader: &mut R) {
    let (kind, payload) = read_async_frame(reader).await.unwrap();
    assert_eq!(kind, MessageKind::Listed);
    let _: ListReply = serde_json::from_slice(&payload).unwrap();
}

async fn spawn_eof_counter_on(port: u16) -> (tokio::task::JoinHandle<()>, u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let closed = Arc::new(AtomicUsize::new(0));
    let closed_clone = closed.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let closed = closed_clone.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => {
                            closed.fetch_add(1, Ordering::SeqCst);
                            break;
                        }
                        Ok(_) => {}
                    }
                }
            });
        }
    });
    (handle, port, closed)
}

async fn check_disconnect_cleanup(binding: &RemoteBinding) {
    let (server, target_port, closed) = spawn_eof_counter_on(0).await;
    let (mut reader, mut writer) = open_tls(&binding.addr()).await;
    handshake_forward(&mut reader, &mut writer, binding).await;
    send_forward_request(&mut reader, &mut writer, target_port).await;
    send_async_frame(&mut writer, MessageKind::ForwardData, b"x")
        .await
        .unwrap();
    drop(reader);
    drop(writer);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while closed.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        closed.load(Ordering::SeqCst),
        1,
        "daemon must close the target socket when the tunnel disconnects"
    );
    server.abort();
}

async fn spawn_echo_on(port: u16) -> (tokio::task::JoinHandle<()>, u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_clone = accepted.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            accepted_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut request = Vec::new();
                let _ = socket.read_to_end(&mut request).await;
                let mut reply = b"echo:".to_vec();
                reply.extend_from_slice(&request);
                let _ = socket.write_all(&reply).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (handle, port, accepted)
}

async fn send_forward_request<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    port: u16,
) {
    let req = ForwardOpenRequest { port };
    send_async_frame(
        writer,
        MessageKind::ForwardOpen,
        &serde_json::to_vec(&req).unwrap(),
    )
    .await
    .unwrap();
    let (kind, payload) = read_async_frame(reader).await.unwrap();
    assert_eq!(
        kind,
        MessageKind::ForwardOpened,
        "unexpected payload: {payload:?}"
    );
}

fn spawn_worker(
    job: ForwardJob,
) -> (
    watch::Sender<bool>,
    mpsc::UnboundedReceiver<ForwardEvent>,
    tokio::task::JoinHandle<()>,
) {
    let (stop, stop_rx) = watch::channel(false);
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(run_port_forward(job, stop_rx, events_tx));
    (stop, events_rx, handle)
}

async fn next_event(events: &mut mpsc::UnboundedReceiver<ForwardEvent>) -> ForwardEvent {
    tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("timed out waiting for forward event")
        .expect("forward event channel closed")
}

async fn stop_worker(stop: watch::Sender<bool>, handle: tokio::task::JoinHandle<()>) {
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("worker did not stop")
        .unwrap();
}

async fn echo_roundtrip(local_port: u16, payload: &[u8]) -> Vec<u8> {
    let local = AsyncTcpStream::connect(("127.0.0.1", local_port))
        .await
        .unwrap();
    let (mut reader, mut writer) = local.into_split();
    writer.write_all(payload).await.unwrap();
    writer.shutdown().await.unwrap();
    let mut reply = Vec::new();
    reader.read_to_end(&mut reply).await.unwrap();
    reply
}

async fn handshake_forward<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    binding: &RemoteBinding,
) -> HandshakeOk {
    let welcome = handshake_ok(
        reader,
        writer,
        &binding.token,
        &[capabilities::PORT_FORWARD_V1],
    )
    .await;
    assert!(
        welcome
            .capabilities
            .iter()
            .any(|cap| cap == capabilities::PORT_FORWARD_V1)
    );
    welcome
}

async fn check_capability_and_auth_gates(
    binding: &RemoteBinding,
    loopback: (u16, String),
    echo_port: u16,
    accepted: &AtomicUsize,
) {
    let addr = binding.addr();
    // 未协商 port-forward-v1 的远端连接：拒绝且不连接目标，连接保持可用。
    {
        let (mut reader, mut writer) = open_tls(&addr).await;
        let welcome = handshake_ok(
            &mut reader,
            &mut writer,
            &binding.token,
            &[capabilities::GIT_V1],
        )
        .await;
        assert!(
            !welcome
                .capabilities
                .iter()
                .any(|cap| cap == capabilities::PORT_FORWARD_V1)
        );
        send_async_frame(
            &mut writer,
            MessageKind::ForwardOpen,
            &serde_json::to_vec(&ForwardOpenRequest { port: echo_port }).unwrap(),
        )
        .await
        .unwrap();
        let error = expect_error(&mut reader).await;
        assert_eq!(error.code, "capability_required");
        assert_eq!(accepted.load(Ordering::SeqCst), 0);
        send_async_frame(&mut writer, MessageKind::List, &[])
            .await
            .unwrap();
        expect_list_ok(&mut reader).await;
    }

    // 本机回环连接即便声明能力也拒绝 forward 打开，且不连接目标。
    {
        let (loopback_port, loopback_token) = loopback;
        let socket = AsyncTcpStream::connect(("127.0.0.1", loopback_port))
            .await
            .unwrap();
        let (mut reader, mut writer) = tokio::io::split(socket);
        let hello = HandshakeRequest {
            version: PROTOCOL_VERSION,
            capabilities: vec![capabilities::PORT_FORWARD_V1.to_string()],
            token: loopback_token.clone(),
        };
        send_async_frame(
            &mut writer,
            MessageKind::Hello,
            &serde_json::to_vec(&hello).unwrap(),
        )
        .await
        .unwrap();
        let (kind, payload) = read_async_frame(&mut reader).await.unwrap();
        assert_eq!(kind, MessageKind::Welcome);
        let welcome: HandshakeOk = serde_json::from_slice(&payload).unwrap();
        assert!(
            welcome
                .capabilities
                .iter()
                .any(|cap| cap == capabilities::PORT_FORWARD_V1)
        );
        assert_ne!(loopback_token, binding.token);
        send_async_frame(
            &mut writer,
            MessageKind::ForwardOpen,
            &serde_json::to_vec(&ForwardOpenRequest { port: echo_port }).unwrap(),
        )
        .await
        .unwrap();
        let error = expect_error(&mut reader).await;
        assert_eq!(error.code, "capability_required");
        assert_eq!(accepted.load(Ordering::SeqCst), 0);
        send_async_frame(&mut writer, MessageKind::List, &[])
            .await
            .unwrap();
        expect_list_ok(&mut reader).await;
    }

    // 错误令牌握手失败，不泄露目标。
    {
        let (mut reader, mut writer) = open_tls(&addr).await;
        let (kind, payload) = hello_and_read(
            &mut reader,
            &mut writer,
            "wrong-token",
            &[capabilities::PORT_FORWARD_V1],
        )
        .await;
        assert_eq!(kind, MessageKind::Error);
        let error: ErrorPayload = serde_json::from_slice(&payload).unwrap();
        assert_eq!(error.code, "handshake");
        assert_eq!(accepted.load(Ordering::SeqCst), 0);
    }
}

async fn check_open_errors(binding: &RemoteBinding) {
    let (mut reader, mut writer) = open_tls(&binding.addr()).await;
    handshake_forward(&mut reader, &mut writer, binding).await;
    send_async_frame(
        &mut writer,
        MessageKind::ForwardOpen,
        &serde_json::to_vec(&ForwardOpenRequest { port: 0 }).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(expect_error(&mut reader).await.code, "bad_request");
    send_async_frame(&mut writer, MessageKind::List, &[])
        .await
        .unwrap();
    expect_list_ok(&mut reader).await;

    send_async_frame(&mut writer, MessageKind::ForwardOpen, b"{")
        .await
        .unwrap();
    assert_eq!(expect_error(&mut reader).await.code, "bad_request");
    send_async_frame(&mut writer, MessageKind::List, &[])
        .await
        .unwrap();
    expect_list_ok(&mut reader).await;

    let unreachable = free_port();
    send_async_frame(
        &mut writer,
        MessageKind::ForwardOpen,
        &serde_json::to_vec(&ForwardOpenRequest { port: unreachable }).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        expect_error(&mut reader).await.code,
        "forward_connect_failed"
    );
    send_async_frame(&mut writer, MessageKind::List, &[])
        .await
        .unwrap();
    expect_list_ok(&mut reader).await;
}

async fn check_locked_and_attached_gates(
    binding: &RemoteBinding,
    echo_port: u16,
    accepted: &AtomicUsize,
) {
    // 转发激活后锁定连接：其它帧回 bad_request，但转发方向仍可完成半关闭回显。
    {
        let (mut reader, mut writer) = open_tls(&binding.addr()).await;
        handshake_forward(&mut reader, &mut writer, binding).await;
        send_forward_request(&mut reader, &mut writer, echo_port).await;
        assert_eq!(accepted.load(Ordering::SeqCst), 1);
        send_async_frame(&mut writer, MessageKind::List, &[])
            .await
            .unwrap();
        let error = expect_error(&mut reader).await;
        assert_eq!(error.code, "bad_request");
        assert!(error.message.contains("dedicated"));
        send_async_frame(&mut writer, MessageKind::ForwardData, b"lock-check")
            .await
            .unwrap();
        send_async_frame(&mut writer, MessageKind::ForwardClose, &[])
            .await
            .unwrap();
        let mut echoed = Vec::new();
        loop {
            let (kind, payload) = read_async_frame(&mut reader).await.unwrap();
            match kind {
                MessageKind::ForwardData => echoed.extend_from_slice(&payload),
                MessageKind::ForwardClose => break,
                other => panic!("unexpected frame {other:?}"),
            }
        }
        assert_eq!(echoed, b"echo:lock-check");
    }

    // 已订阅工作区的连接不是专用连接：拒绝 ForwardOpen。
    {
        let (mut reader, mut writer) = open_tls(&binding.addr()).await;
        handshake_forward(&mut reader, &mut writer, binding).await;
        send_async_frame(&mut writer, MessageKind::WorkspaceAttach, &[])
            .await
            .unwrap();
        let (kind, _) = read_async_frame(&mut reader).await.unwrap();
        assert_eq!(kind, MessageKind::WorkspaceSnapshot);
        let before = accepted.load(Ordering::SeqCst);
        send_async_frame(
            &mut writer,
            MessageKind::ForwardOpen,
            &serde_json::to_vec(&ForwardOpenRequest { port: echo_port }).unwrap(),
        )
        .await
        .unwrap();
        let error = loop {
            let (kind, payload) = read_async_frame(&mut reader).await.unwrap();
            match kind {
                MessageKind::Error => {
                    break serde_json::from_slice::<ErrorPayload>(&payload).unwrap();
                }
                // 工作区 attach 会让前台先收到 initial/后续 snapshot 更新。
                MessageKind::WorkspaceSnapshot => continue,
                other => panic!("unexpected frame {other:?}"),
            }
        };
        assert_eq!(error.code, "bad_request");
        assert!(error.message.contains("dedicated"));
        assert_eq!(accepted.load(Ordering::SeqCst), before);
    }
}

async fn check_worker_roundtrip_and_recovery(
    binding: &RemoteBinding,
    echo_port: u16,
    payload: &[u8],
) {
    // 真实客户端隧道：半关闭后响应完整返回。
    let local_port = free_port();
    let job = ForwardJob {
        id: 1,
        addr: binding.addr(),
        rule: PortForwardRule {
            local_port,
            remote_port: echo_port,
        },
    };
    let (stop, mut events, handle) = spawn_worker(job);
    assert!(matches!(
        next_event(&mut events).await,
        ForwardEvent::Bound { job_id: 1, .. }
    ));
    let reply = echo_roundtrip(local_port, payload).await;
    assert_eq!(reply, [b"echo:".as_slice(), payload].concat());
    stop_worker(stop, handle).await;

    // 远端目标不可达时本地连接失败、监听器保留；远端恢复后新连接成功。
    let retry_remote = free_port();
    let retry_local = free_port();
    let retry_job = ForwardJob {
        id: 2,
        addr: binding.addr(),
        rule: PortForwardRule {
            local_port: retry_local,
            remote_port: retry_remote,
        },
    };
    let (stop, mut events, handle) = spawn_worker(retry_job);
    assert!(matches!(
        next_event(&mut events).await,
        ForwardEvent::Bound { job_id: 2, .. }
    ));
    {
        let local = AsyncTcpStream::connect(("127.0.0.1", retry_local))
            .await
            .unwrap();
        let (mut reader, mut writer) = local.into_split();
        let _ = writer.write_all(payload).await;
        let _ = writer.shutdown().await;
        let mut reply = Vec::new();
        let _ = reader.read_to_end(&mut reply).await;
        assert!(reply.is_empty());
    }
    match next_event(&mut events).await {
        ForwardEvent::TunnelFailed { job_id, message } => {
            assert_eq!(job_id, 2);
            assert!(!message.is_empty());
        }
        other => panic!("expected tunnel failure, got {other:?}"),
    }
    let (retry_echo, _, _) = spawn_echo_on(retry_remote).await;
    let reply = echo_roundtrip(retry_local, b"recovered").await;
    assert_eq!(reply, b"echo:recovered");
    stop_worker(stop, handle).await;
    retry_echo.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_daemon_port_forward_gates_roundtrip_half_close_and_recovery() {
    let logs = Arc::new(Mutex::new(Vec::new()));
    assert!(
        log::set_boxed_logger(Box::new(CaptureLogger(logs.clone()))).is_ok(),
        "integration test captures client logs"
    );
    log::set_max_level(log::LevelFilter::Trace);

    let root = TestRoot::new();
    let config = root.0.join("config");
    let cache = root.0.join("cache");
    std::fs::create_dir_all(&config).unwrap();
    let port = free_port();
    let cred = remote::generate_credentials(port).unwrap();
    remote::save_daemon_credentials_in(&config, &cred).unwrap();
    let daemon = Daemon::spawn_with_config(&config, cache, cred.clone());
    let binding = daemon.binding("linux");
    let (echo_server, echo_port, accepted) = spawn_echo_on(0).await;
    let payload = b"PORT-FORWARD-SECRET-PAYLOAD";

    let loopback = daemon.loopback_addr();
    check_capability_and_auth_gates(&binding, loopback, echo_port, &accepted).await;
    check_open_errors(&binding).await;
    check_locked_and_attached_gates(&binding, echo_port, &accepted).await;
    check_disconnect_cleanup(&binding).await;
    check_worker_roundtrip_and_recovery(&binding, echo_port, payload).await;

    // 日志只含端口/通用错误，不含令牌与转发载荷。
    let captured = logs.lock().unwrap();
    assert!(
        captured
            .iter()
            .any(|line| line.contains("port forward job")),
        "expected client forward failure log, got: {captured:?}"
    );
    for line in captured.iter() {
        assert!(!line.contains(&binding.token), "token leaked: {line}");
        assert!(
            !line.contains("PORT-FORWARD-SECRET-PAYLOAD"),
            "payload leaked: {line}"
        );
    }
    drop(captured);
    echo_server.abort();
}
