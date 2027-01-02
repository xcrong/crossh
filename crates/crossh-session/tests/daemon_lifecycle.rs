#![cfg(unix)]
//! daemon 生命周期集成测试（3.4）：spawn 二进制 → 握手 → 建会话 → 输入输出 → 结束。
//!
//! 同时覆盖 2.4（observer 首输入丢弃+接管）、多客户端尺寸取逐维最小
//!（observer 目标尺寸也计入，`stty size` 证明）、AutoInput 不抢输入权、
//! 2.6（`exit 3` 退出码透出）。
//! 单测独立隔离：`CROSSH_CACHE_DIR` 与 `CROSSH_CONFIG_DIR` 指向临时目录。

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossh_session::handshake::{HandshakeOk, HandshakeRequest, PROTOCOL_VERSION};
use crossh_session::protocol::{
    AttachRequest, AttachedReply, CloseRequest, CreateRequest, CreatedReply, ExitedNotice,
    ListReply, MessageKind, decode_output, encode_frame,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

struct Conn {
    id: u64,
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    out_buf: Vec<u8>,
}

async fn read_frame(reader: &mut OwnedReadHalf) -> io::Result<(MessageKind, Vec<u8>)> {
    // 未知帧跳过（新 daemon 的 `Size=22` 等，旧读路径不断连）。
    loop {
        let mut head = [0u8; 5];
        reader.read_exact(&mut head).await?;
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if len < 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad len"));
        }
        let mut rest = vec![0u8; len - 1];
        reader.read_exact(&mut rest).await?;
        match MessageKind::from_u8(head[4]) {
            Some(kind) => return Ok((kind, rest)),
            None => continue,
        }
    }
}

async fn send(writer: &mut OwnedWriteHalf, kind: MessageKind, payload: &[u8]) -> io::Result<()> {
    let frame = encode_frame(kind, payload)?;
    writer.write_all(&frame).await
}

fn json<T: serde::Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

async fn connect(port: u16, token: &str) -> io::Result<Conn> {
    connect_with_caps(port, token, vec![]).await
}

async fn connect_with_caps(port: u16, token: &str, caps: Vec<&str>) -> io::Result<Conn> {
    let sock = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let (mut reader, mut writer) = sock.into_split();
    let hello = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: caps.into_iter().map(str::to_string).collect(),
        token: token.to_string(),
    };
    send(&mut writer, MessageKind::Hello, &json(&hello)).await?;
    let (kind, payload) = read_frame(&mut reader).await?;
    assert_eq!(kind, MessageKind::Welcome);
    let ok: HandshakeOk = serde_json::from_slice(&payload).unwrap();
    assert_eq!(ok.version, PROTOCOL_VERSION);
    Ok(Conn {
        id: ok.client_id,
        reader,
        writer,
        out_buf: Vec::new(),
    })
}

/// 读帧直到 `pred` 对累计输出成立（`Output` 载荷解码累加；跳过其他帧）。
/// 返回新收到的 `Exited`（若有）。
async fn collect_until(
    conn: &mut Conn,
    pred: impl Fn(&[u8]) -> bool,
    timeout: Duration,
) -> io::Result<Option<ExitedNotice>> {
    let deadline = Instant::now() + timeout;
    loop {
        if pred(&conn.out_buf) {
            return Ok(None);
        }
        let remain = deadline.saturating_duration_since(Instant::now());
        if remain.is_zero() {
            panic!(
                "timeout waiting for output; got {:?}",
                String::from_utf8_lossy(&conn.out_buf)
            );
        }

        let (kind, payload) = tokio::time::timeout(remain, read_frame(&mut conn.reader))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "read timeout"))??;
        match kind {
            MessageKind::Output => {
                let (_, bytes) = decode_output(&payload)?;
                conn.out_buf.extend_from_slice(&bytes);
            }
            MessageKind::Exited => {
                let ntf: ExitedNotice = serde_json::from_slice(&payload).unwrap();
                return Ok(Some(ntf));
            }
            _ => {}
        }
    }
}

async fn list(conn: &mut Conn) -> Vec<crossh_session::protocol::SessionInfo> {
    conn.out_buf.clear();
    send(&mut conn.writer, MessageKind::List, &[])
        .await
        .unwrap();
    // 实时 Output 可能抢先到达：跳过它们直到 `Listed`。
    loop {
        let (kind, payload) = read_frame(&mut conn.reader).await.unwrap();
        match kind {
            MessageKind::Listed => {
                return serde_json::from_slice::<ListReply>(&payload)
                    .unwrap()
                    .sessions;
            }
            MessageKind::Output => {
                let (_, bytes) = decode_output(&payload).unwrap();
                conn.out_buf.extend_from_slice(&bytes);
            }
            // 刚结束的会话的退出通知可能抢先：调用方另行断言，这里跳过。
            MessageKind::Exited => {}
            other => panic!("expected Listed, got {other:?}"),
        }
    }
}
async fn drain_replay(conn: &mut Conn) {
    loop {
        let (kind, payload) = read_frame(&mut conn.reader).await.unwrap();
        match kind {
            MessageKind::Output => {
                let (_, bytes) = decode_output(&payload).unwrap();
                conn.out_buf.extend_from_slice(&bytes);
            }
            MessageKind::ReplayEnd => return,
            // 分段几何只做标记：旧单流测试只拼 `Output` 字节。
            MessageKind::Size => {}
            MessageKind::Unknown => {}
            other => panic!("expected replay/output, got {other:?}"),
        }
    }
}

fn cache_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crossh-daemon-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 无令牌拿不到会话列表（3.2/规格 R 认证）。
async fn assert_auth_required(port: u16) {
    let sock = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let (mut r, mut w) = sock.into_split();
    let bad = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: vec![],
        token: "wrong".to_string(),
    };
    send(&mut w, MessageKind::Hello, &json(&bad)).await.unwrap();
    let (kind, _) = read_frame(&mut r).await.unwrap();
    assert_eq!(kind, MessageKind::Error);
}

/// 建会话（创建者自动绑定 + 回放 + 边界帧），返回 session id。
async fn create_session(c1: &mut Conn) -> String {
    let create = CreateRequest {
        shell: Some("/bin/sh".to_string()),
        cwd: None,
        cols: 80,
        rows: 24,
        command: None,
        env: None,
        scratch: false,
    };
    send(&mut c1.writer, MessageKind::Create, &json(&create))
        .await
        .unwrap();
    let (kind, payload) = read_frame(&mut c1.reader).await.unwrap();
    assert_eq!(kind, MessageKind::Created);
    let created: CreatedReply = serde_json::from_slice(&payload).unwrap();
    let sid = created.session.id.clone();
    let (kind, _) = read_frame(&mut c1.reader).await.unwrap();
    assert_eq!(kind, MessageKind::Attached);
    // 回放（可能非空：prompt 先到）+ 边界。
    drain_replay(c1).await;
    sid
}

/// 基本输入输出。
async fn assert_basic_io(c1: &mut Conn) {
    send(&mut c1.writer, MessageKind::Input, b"echo hello-daemon\n")
        .await
        .unwrap();
    collect_until(
        c1,
        |b| String::from_utf8_lossy(b).contains("hello-daemon"),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
}

/// 第二个客户端只观察；首输入被丢弃但完成接管（2.4）。
async fn assert_observer_takeover(port: u16, token: &str, c1: &mut Conn, sid: &str) -> Conn {
    let mut c2 = connect(port, token).await.unwrap();
    send(
        &mut c2.writer,
        MessageKind::Attach,
        &json(&AttachRequest {
            id: sid.to_string(),
        }),
    )
    .await
    .unwrap();
    let (kind, payload) = read_frame(&mut c2.reader).await.unwrap();
    assert_eq!(kind, MessageKind::Attached);
    let attached: AttachedReply = serde_json::from_slice(&payload).unwrap();
    assert_eq!(attached.session.controller, Some(c1.id));
    drain_replay(&mut c2).await;
    // observer 首输入不进 PTY。
    c2.out_buf.clear();
    send(&mut c2.writer, MessageKind::Input, b"echo dropped-marker\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    // 排空这 1s 内到达 c2 的帧，确认无 marker。
    while let Ok(Ok((kind, payload))) =
        tokio::time::timeout(Duration::from_millis(100), read_frame(&mut c2.reader)).await
    {
        if kind == MessageKind::Output {
            let (_, bytes) = decode_output(&payload).unwrap();
            c2.out_buf.extend_from_slice(&bytes);
        }
    }
    assert!(
        !String::from_utf8_lossy(&c2.out_buf).contains("dropped-marker"),
        "observer first input must not enter pty"
    );
    // 但接管已完成：列表 controller 易手，从此进入。
    let sessions = list(c1).await;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].controller, Some(c2.id));
    send(&mut c2.writer, MessageKind::Input, b"echo taken-marker\n")
        .await
        .unwrap();
    collect_until(
        &mut c2,
        |b| String::from_utf8_lossy(b).contains("taken-marker"),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    c2
}

/// 尺寸：所有接入客户端的目标尺寸逐维取最小（observer 也计入）。
async fn assert_resize(c1: &mut Conn, c2: &mut Conn) {
    send(
        &mut c1.writer,
        MessageKind::Resize,
        &json(&crossh_session::protocol::ResizeRequest { cols: 10, rows: 10 }),
    )
    .await
    .unwrap();
    send(
        &mut c2.writer,
        MessageKind::Resize,
        &json(&crossh_session::protocol::ResizeRequest {
            cols: 100,
            rows: 40,
        }),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // observer 的 AutoInput 不写 PTY、不抢输入权。
    send(
        &mut c1.writer,
        MessageKind::AutoInput,
        b"echo auto-observer-dropped\n",
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sessions = list(c2).await;
    assert_eq!(sessions[0].controller, Some(c2.id));
    // controller 的 AutoInput 正常进入 PTY（不改变所有权）。
    send(&mut c2.writer, MessageKind::AutoInput, b"stty size\n")
        .await
        .unwrap();
    collect_until(
        c2,
        |b| String::from_utf8_lossy(b).contains("10 10"),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    assert!(
        !String::from_utf8_lossy(&c2.out_buf).contains("auto-observer-dropped"),
        "observer AutoInput must not enter pty"
    );
    // observer 调大后，最小尺寸回到 controller 的 100x40（逐维最小随上报更新）。
    send(
        &mut c1.writer,
        MessageKind::Resize,
        &json(&crossh_session::protocol::ResizeRequest {
            cols: 200,
            rows: 50,
        }),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    send(&mut c2.writer, MessageKind::AutoInput, b"stty size\n")
        .await
        .unwrap();
    collect_until(
        c2,
        |b| String::from_utf8_lossy(b).contains("40 100"),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
}

/// 新能力客户端：接入拿到权威几何，上报更小目标后收到实时 `Size`；
/// 断开后剩余客户端的最小尺寸恢复生效。
async fn assert_smallest_size_broadcast(port: u16, token: &str, sid: &str, c2: &mut Conn) {
    let mut c3 = connect_with_caps(
        port,
        token,
        vec![
            crossh_session::handshake::capabilities::SMALLEST_SIZE_V1,
            crossh_session::handshake::capabilities::AUTO_INPUT_V1,
        ],
    )
    .await
    .unwrap();
    send(
        &mut c3.writer,
        MessageKind::Attach,
        &json(&AttachRequest {
            id: sid.to_string(),
        }),
    )
    .await
    .unwrap();
    let (kind, payload) = read_frame(&mut c3.reader).await.unwrap();
    assert_eq!(kind, MessageKind::Attached);
    let attached: AttachedReply = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        attached.size,
        Some(crossh_session::workspace::TermSize {
            cols: 100,
            rows: 40,
        })
    );
    drain_replay(&mut c3).await;
    // c3 observer 上报更小目标：权威几何降为 80x30 并实时广播。
    send(
        &mut c3.writer,
        MessageKind::Resize,
        &json(&crossh_session::protocol::ResizeRequest { cols: 80, rows: 30 }),
    )
    .await
    .unwrap();
    let size = loop {
        let (kind, payload) =
            tokio::time::timeout(Duration::from_secs(5), read_frame(&mut c3.reader))
                .await
                .unwrap()
                .unwrap();
        match kind {
            MessageKind::Size => {
                break serde_json::from_slice::<crossh_session::workspace::TermSize>(&payload)
                    .unwrap();
            }
            MessageKind::Output | MessageKind::Exited => {}
            other => panic!("unexpected frame while waiting for Size: {other:?}"),
        }
    };
    assert_eq!(
        size,
        crossh_session::workspace::TermSize { cols: 80, rows: 30 }
    );
    // 断开最小客户端：剩余 c1(200x50)/c2(100x40) 恢复 100x40。
    drop(c3);
    tokio::time::sleep(Duration::from_millis(300)).await;
    c2.out_buf.clear();
    send(&mut c2.writer, MessageKind::AutoInput, b"stty size\n")
        .await
        .unwrap();
    collect_until(
        c2,
        |b| String::from_utf8_lossy(b).contains("40 100"),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
}

/// 结束会话：在接双方都收到 Exited，随后列表为空（2.6）。
async fn assert_close_session(c1: &mut Conn, c2: &mut Conn, sid: &str) {
    send(
        &mut c1.writer,
        MessageKind::Close,
        &json(&CloseRequest {
            id: sid.to_string(),
        }),
    )
    .await
    .unwrap();
    let exited = collect_until(c2, |_| false, Duration::from_secs(10))
        .await
        .unwrap();
    let exited = exited.expect("expected Exited");
    assert_eq!(exited.id, sid);
    assert!(list(c1).await.is_empty());
}

/// 退出码透出：`exit 3`。
async fn assert_exit_code(c1: &mut Conn) {
    // 再建会话：Created → Attached → 回放边界，随后注入 exit。
    let sid = create_session(c1).await;
    send(&mut c1.writer, MessageKind::Input, b"exit 3\n")
        .await
        .unwrap();
    let exited = collect_until(c1, |_| false, Duration::from_secs(10))
        .await
        .unwrap();
    let exited = exited.expect("expected Exited");
    assert_eq!(exited.id, sid);
}

/// GUI 退出只 detach 不杀会话：建会话后直接断开 TCP（不发 Close，
/// 模拟 view 销毁时 `cmd` 通道关闭），会话必须仍在且可被新连接列出。
/// 若客户端在断开时误发 Close，这里会直接断言失败。
/// 老客户端线形：无 env 字段，daemon 回落自身环境（必须继续建会话成功）。
async fn assert_detach_keeps_session(port: u16, token: &str, mut c1: Conn) {
    send(
        &mut c1.writer,
        MessageKind::Create,
        &serde_json::to_vec(&serde_json::json!({
            "shell": "/bin/sh",
            "cwd": null,
            "cols": 80,
            "rows": 24,
            "command": null
        }))
        .unwrap(),
    )
    .await
    .unwrap();
    let (kind, payload) = read_frame(&mut c1.reader).await.unwrap();
    assert_eq!(kind, MessageKind::Created);
    let created: CreatedReply = serde_json::from_slice(&payload).unwrap();
    let orphan = created.session.id.clone();
    let (kind, _) = read_frame(&mut c1.reader).await.unwrap();
    assert_eq!(kind, MessageKind::Attached);
    drain_replay(&mut c1).await;
    drop(c1);
    let mut c3 = connect(port, token).await.unwrap();
    let sessions = list(&mut c3).await;
    assert!(
        sessions.iter().any(|s| s.id == orphan && s.alive),
        "dropped connection must not end the session: {sessions:?}"
    );
    // 显式 Close 仍结束会话（与 detach 语义区分）。
    send(
        &mut c3.writer,
        MessageKind::Close,
        &json(&CloseRequest { id: orphan.clone() }),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(list(&mut c3).await.iter().all(|s| s.id != orphan));
}

#[tokio::test]
#[serial_test::file_serial(crossh_env)]
async fn daemon_full_cycle() {
    let dir = cache_dir();
    let config = dir.join("config");
    std::fs::create_dir_all(&config).unwrap();
    // SAFETY: 测试进程内最早设置，后续只读。
    unsafe {
        std::env::set_var("CROSSH_CACHE_DIR", &dir);
        std::env::set_var("CROSSH_CONFIG_DIR", &config);
    }
    let daemon_bin = env!("CARGO_BIN_EXE_crossh-daemon");
    let child = std::process::Command::new(daemon_bin)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn daemon");

    struct Guard {
        child: std::process::Child,
        dir: PathBuf,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    let mut _guard = Guard {
        child,
        dir: dir.clone(),
    };
    let child = &mut _guard.child;

    // 等端口文件出现并读令牌。
    let port_file = dir.join("daemon").join("daemon.port");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !port_file.exists() {
        if Instant::now() > deadline {
            panic!("daemon port file never appeared");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let text = std::fs::read_to_string(&port_file).unwrap();
    let mut lines = text.lines();
    let port: u16 = lines.next().unwrap().parse().unwrap();
    let token = lines.next().unwrap().to_string();

    // 阶段顺序固定、串行执行（共享同一 daemon 与 cache 目录）。
    assert_auth_required(port).await;

    // 空列表起步。
    let mut c1 = connect(port, &token).await.unwrap();
    assert!(list(&mut c1).await.is_empty());

    let sid = create_session(&mut c1).await;
    assert_basic_io(&mut c1).await;
    let mut c2 = assert_observer_takeover(port, &token, &mut c1, &sid).await;
    assert_resize(&mut c1, &mut c2).await;
    assert_smallest_size_broadcast(port, &token, &sid, &mut c2).await;
    assert_close_session(&mut c1, &mut c2, &sid).await;
    assert_exit_code(&mut c1).await;
    // 该 helper 接管 `c1` 的所有权，以便在内部 `drop(c1)` 关闭 TCP。
    assert_detach_keeps_session(port, &token, c1).await;

    let _ = child.kill();
}
