//! 远端端口转发客户端：本机 `127.0.0.1:<local_port>` → 远端 daemon 回环
//! `127.0.0.1:<remote_port>`。
//!
//! - 每条本地 TCP 连接建立独立 TLS 隧道并重新握手，协商具备 `port-forward-v1`
//!   后才发送 `ForwardOpen`；目标主机固定由 daemon 侧决定为 `127.0.0.1`。
//! - 帧转发满双工：本地→远端与远端→本地两个方向独立读写半端并用 `try_join!`
//!   并发驱动，避免单方向写阻塞卡住反方向；`ForwardClose` 是方向性半关闭。
//! - 监督器串行管理监听任务：先停止并等待旧任务释放端口，再启动新任务。

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use crate::client::{
    DaemonWriter, client_capabilities, client_error, json, read_frame, send_frame,
};
use crate::handshake::{HandshakeOk, HandshakeRequest, PROTOCOL_VERSION, capabilities};
use crate::instance::DaemonAddr;
use crate::protocol::{FORWARD_CHUNK, ForwardOpenRequest, MessageKind};
use crate::remote::PortForwardRule;
use crate::remote::{self, DaemonStream};

/// 建立 TLS、握手与等待 `ForwardOpened` 的单阶段上限。
pub const FORWARD_OPEN_TIMEOUT: Duration = Duration::from_secs(5);

const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// 一条由 GUI 监督的端口转发任务（身份由 `id` 区分，替换目标时更新 id）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardJob {
    pub id: u64,
    pub addr: DaemonAddr,
    pub rule: PortForwardRule,
}

/// 监督器的期望任务集合；空计划表示停止全部监听。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForwardPlan {
    pub jobs: Vec<ForwardJob>,
}

/// 监督器/监听任务上报给 GUI 的事件；只携带 `job_id`，旧任务事件可被丢弃。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForwardEvent {
    /// 本地监听已绑定成功。
    Bound { job_id: u64, local_addr: SocketAddr },
    /// 本地监听绑定失败（端口占用/冲突）。
    BindFailed { job_id: u64, message: String },
    /// 单条本地连接隧道失败（远端不可达/能力缺失/中途断开）。
    TunnelFailed { job_id: u64, message: String },
    /// 对应任务已被移除并停止监听。
    Stopped { job_id: u64 },
}

struct ActiveForward {
    job: ForwardJob,
    stop: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for ActiveForward {
    fn drop(&mut self) {
        // 监督器自身被取消（如 GUI 退出）时确保监听任务被 abort 释放端口。
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn stop_active(mut entry: ActiveForward, events: &mpsc::UnboundedSender<ForwardEvent>) {
    let _ = entry.stop.send(true);
    let id = entry.job.id;
    let Some(mut task) = entry.task.take() else {
        return;
    };
    if tokio::time::timeout(STOP_TIMEOUT, &mut task).await.is_err() {
        task.abort();
        let _ = task.await;
    }
    let _ = events.send(ForwardEvent::Stopped { job_id: id });
}

/// 串行管理端口转发监听任务的生命周期。
///
/// 停止被移除/替换的任务后会等待其释放 `TcpListener`（超时则 abort 并等待），
/// 再启动新任务；自行结束的任务（如 `BindFailed`）在下一次期望计划时可重试。
pub async fn run_supervisor(
    mut plans: mpsc::UnboundedReceiver<ForwardPlan>,
    events: mpsc::UnboundedSender<ForwardEvent>,
) {
    let mut active: Vec<ActiveForward> = Vec::new();
    while let Some(plan) = plans.recv().await {
        active.retain(|entry| entry.task.as_ref().is_none_or(|task| !task.is_finished()));

        let mut desired: Vec<ForwardJob> = Vec::new();
        for job in plan.jobs {
            if !desired.contains(&job) {
                desired.push(job);
            }
        }

        let mut keep = Vec::new();
        for entry in active.drain(..) {
            if desired.contains(&entry.job) {
                keep.push(entry);
            } else {
                stop_active(entry, &events).await;
            }
        }

        for job in desired {
            if keep.iter().any(|entry| entry.job == job) {
                continue;
            }
            let (stop, stop_rx) = watch::channel(false);
            let job_for_task = job.clone();
            let events_for_task = events.clone();
            let task = tokio::spawn(async move {
                run_port_forward(job_for_task, stop_rx, events_for_task).await;
            });
            keep.push(ActiveForward {
                job,
                stop,
                task: Some(task),
            });
        }
        active = keep;
    }
    for entry in active {
        stop_active(entry, &events).await;
    }
}

/// 运行单个规则的本地监听器，直到 `shutdown` 置位。
///
/// 绑定固定 `127.0.0.1:<local_port>`；每条本地连接独立拨号远端，失败只上报
/// `TunnelFailed` 并结束对应本地连接，监听器保持运行以便远端恢复后重试。
pub async fn run_port_forward(
    job: ForwardJob,
    mut shutdown: watch::Receiver<bool>,
    events: mpsc::UnboundedSender<ForwardEvent>,
) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", job.rule.local_port)).await {
        Ok(listener) => listener,
        Err(error) => {
            let _ = events.send(ForwardEvent::BindFailed {
                job_id: job.id,
                message: error.to_string(),
            });
            return;
        }
    };
    let local_addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(error) => {
            let _ = events.send(ForwardEvent::BindFailed {
                job_id: job.id,
                message: error.to_string(),
            });
            return;
        }
    };
    let _ = events.send(ForwardEvent::Bound {
        job_id: job.id,
        local_addr,
    });
    if *shutdown.borrow() {
        return;
    }

    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let job = job.clone();
                        let events = events.clone();
                        connections.spawn(async move {
                            run_connection(job, stream, events).await;
                        });
                    }
                    Err(error) => {
                        log::warn!(
                            "port forward job {} listener accept error: {}",
                            job.id,
                            error
                        );
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
    connections.abort_all();
    while connections.join_next().await.is_some() {}
}

async fn run_connection(
    job: ForwardJob,
    stream: tokio::net::TcpStream,
    events: mpsc::UnboundedSender<ForwardEvent>,
) {
    if let Err(error) = relay_connection(&job, stream).await {
        log::warn!(
            "port forward job {} (local 127.0.0.1:{} -> remote 127.0.0.1:{}) failed: {}",
            job.id,
            job.rule.local_port,
            job.rule.remote_port,
            error
        );
        let _ = events.send(ForwardEvent::TunnelFailed {
            job_id: job.id,
            message: error.to_string(),
        });
    }
}

async fn read_forward_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<(MessageKind, Vec<u8>)> {
    tokio::time::timeout(FORWARD_OPEN_TIMEOUT, read_frame(reader))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "forward response timeout"))?
}

async fn relay_connection(job: &ForwardJob, local: tokio::net::TcpStream) -> io::Result<()> {
    if !job.addr.is_remote() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "port forwarding requires a paired TLS remote",
        ));
    }
    let _ = local.set_nodelay(true);
    let stream = tokio::time::timeout(FORWARD_OPEN_TIMEOUT, remote::connect_stream(&job.addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "upstream connect timeout"))??;
    let (mut reader, mut writer) = tokio::io::split(stream);

    let hello = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: client_capabilities(),
        token: job.addr.token.clone(),
    };
    send_frame(&mut writer, MessageKind::Hello, &json(&hello)).await?;
    let (kind, payload) = read_forward_frame(&mut reader).await?;
    if kind != MessageKind::Welcome {
        return Err(if kind == MessageKind::Error {
            client_error(&payload)
        } else {
            io::Error::new(io::ErrorKind::InvalidData, "unexpected handshake response")
        });
    }
    let welcome: HandshakeOk = serde_json::from_slice(&payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad welcome"))?;
    if !welcome
        .capabilities
        .iter()
        .any(|cap| cap == capabilities::PORT_FORWARD_V1)
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "remote daemon does not support port-forward-v1",
        ));
    }

    let request = ForwardOpenRequest {
        port: job.rule.remote_port,
    };
    send_frame(&mut writer, MessageKind::ForwardOpen, &json(&request)).await?;
    let (kind, payload) = read_forward_frame(&mut reader).await?;
    match kind {
        MessageKind::ForwardOpened => {}
        MessageKind::Error => return Err(client_error(&payload)),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected forward open response",
            ));
        }
    }

    let (mut local_reader, mut local_writer) = local.into_split();
    let local_to_remote = pump_local_to_remote(&mut local_reader, &mut writer);
    let remote_to_local = pump_remote_to_local(&mut reader, &mut local_writer);
    tokio::try_join!(local_to_remote, remote_to_local).map(|_| ())
}

async fn pump_local_to_remote(
    local_reader: &mut tokio::net::tcp::OwnedReadHalf,
    writer: &mut DaemonWriter,
) -> io::Result<()> {
    let mut buf = vec![0u8; FORWARD_CHUNK];
    loop {
        let read = local_reader.read(&mut buf).await?;
        if read == 0 {
            send_frame(writer, MessageKind::ForwardClose, &[]).await?;
            return Ok(());
        }
        send_frame(writer, MessageKind::ForwardData, &buf[..read]).await?;
    }
}

async fn pump_remote_to_local(
    reader: &mut tokio::io::ReadHalf<DaemonStream>,
    local_writer: &mut tokio::net::tcp::OwnedWriteHalf,
) -> io::Result<()> {
    loop {
        let (kind, payload) = read_frame(reader).await?;
        match kind {
            MessageKind::ForwardData => {
                if !payload.is_empty() {
                    local_writer.write_all(&payload).await?;
                }
            }
            MessageKind::ForwardClose => {
                let _ = local_writer.shutdown().await;
                return Ok(());
            }
            MessageKind::Error => return Err(client_error(&payload)),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected frame in port forward tunnel",
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{json, read_frame, send_frame};
    use crate::handshake::{HandshakeOk, HandshakeRequest, PROTOCOL_VERSION, capabilities};
    use crate::protocol::{ForwardOpenRequest, MessageKind};
    use crate::remote::{
        DaemonCredentials, ServerStream, accept_server_stream, generate_credentials,
        server_tls_config,
    };
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::io::{ReadHalf, WriteHalf};
    use tokio::net::{TcpListener, TcpStream};

    struct FakeDaemon {
        cred: DaemonCredentials,
        tls: Arc<rustls::ServerConfig>,
        listener: TcpListener,
        port: u16,
    }

    impl FakeDaemon {
        async fn start() -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let cred = generate_credentials(42731).unwrap();
            let tls = server_tls_config(&cred).unwrap();
            Self {
                cred,
                tls,
                listener,
                port,
            }
        }

        fn addr(&self) -> DaemonAddr {
            DaemonAddr {
                host: "127.0.0.1".into(),
                port: self.port,
                token: self.cred.token.clone(),
                tls_fingerprint: Some(self.cred.fingerprint().unwrap()),
            }
        }

        async fn accept(&self, caps: &[&str]) -> (ReadHalf<ServerStream>, WriteHalf<ServerStream>) {
            let (sock, _) = self.listener.accept().await.unwrap();
            let stream = accept_server_stream(sock, &self.tls).await.unwrap();
            let (mut reader, mut writer) = tokio::io::split(stream);
            let (kind, payload) = read_frame(&mut reader).await.unwrap();
            assert_eq!(kind, MessageKind::Hello);
            let hello: HandshakeRequest = serde_json::from_slice(&payload).unwrap();
            assert_eq!(hello.version, PROTOCOL_VERSION);
            assert_eq!(hello.token, self.cred.token);
            let ok = HandshakeOk {
                version: PROTOCOL_VERSION,
                capabilities: caps.iter().map(|cap| cap.to_string()).collect(),
                client_id: 1,
            };
            send_frame(&mut writer, MessageKind::Welcome, &json(&ok))
                .await
                .unwrap();
            (reader, writer)
        }
    }

    fn free_local_port() -> u16 {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    }

    fn make_job(daemon: &FakeDaemon, id: u64, local_port: u16, remote_port: u16) -> ForwardJob {
        ForwardJob {
            id,
            addr: daemon.addr(),
            rule: PortForwardRule {
                local_port,
                remote_port,
            },
        }
    }

    fn plain_remote_addr(port: u16, token: &str) -> DaemonAddr {
        DaemonAddr {
            host: "127.0.0.1".into(),
            port,
            token: token.into(),
            tls_fingerprint: Some("f".repeat(64)),
        }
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
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("timed out waiting for forward event")
            .expect("forward event channel closed")
    }

    async fn open_forward(reader: &mut ReadHalf<ServerStream>, port: u16) {
        let (kind, payload) = read_frame(reader).await.unwrap();
        assert_eq!(kind, MessageKind::ForwardOpen);
        let req: ForwardOpenRequest = serde_json::from_slice(&payload).unwrap();
        assert_eq!(req.port, port);
    }

    async fn stop_worker(stop: watch::Sender<bool>, handle: tokio::task::JoinHandle<()>) {
        let _ = stop.send(true);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("worker did not stop")
            .unwrap();
    }

    #[tokio::test]
    async fn worker_binds_loopback_and_answers_after_half_close() {
        let daemon = FakeDaemon::start().await;
        let local_port = free_local_port();
        let (stop, mut events, handle) = spawn_worker(make_job(&daemon, 7, local_port, 3417));
        assert_eq!(
            next_event(&mut events).await,
            ForwardEvent::Bound {
                job_id: 7,
                local_addr: SocketAddr::from(([127, 0, 0, 1], local_port)),
            }
        );

        let server_fut = async {
            let (mut reader, mut writer) = daemon.accept(&[capabilities::PORT_FORWARD_V1]).await;
            open_forward(&mut reader, 3417).await;
            send_frame(&mut writer, MessageKind::ForwardOpened, &[])
                .await
                .unwrap();
            let mut request = Vec::new();
            loop {
                let (kind, payload) = read_frame(&mut reader).await.unwrap();
                match kind {
                    MessageKind::ForwardData => request.extend_from_slice(&payload),
                    MessageKind::ForwardClose => break,
                    other => panic!("unexpected frame {other:?}"),
                }
            }
            let reply = format!("reply:{}", String::from_utf8(request).unwrap());
            send_frame(&mut writer, MessageKind::ForwardData, reply.as_bytes())
                .await
                .unwrap();
            send_frame(&mut writer, MessageKind::ForwardClose, &[])
                .await
                .unwrap();
        };
        let client_fut = async {
            let local = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
            let (mut reader, mut writer) = local.into_split();
            writer.write_all(b"hello").await.unwrap();
            writer.shutdown().await.unwrap();
            let mut reply = Vec::new();
            reader.read_to_end(&mut reply).await.unwrap();
            assert_eq!(reply, b"reply:hello");
        };
        tokio::join!(server_fut, client_fut);
        stop_worker(stop, handle).await;
    }

    #[tokio::test]
    async fn worker_checks_negotiated_capability_before_forward_open() {
        let daemon = FakeDaemon::start().await;
        let local_port = free_local_port();
        let (stop, mut events, handle) = spawn_worker(make_job(&daemon, 8, local_port, 3417));
        assert!(matches!(
            next_event(&mut events).await,
            ForwardEvent::Bound { job_id: 8, .. }
        ));

        let server_fut = async {
            let (mut reader, writer) = daemon.accept(&[capabilities::GIT_V1]).await;
            let result =
                tokio::time::timeout(Duration::from_secs(1), read_frame(&mut reader)).await;
            if let Ok(Ok((kind, _))) = result {
                panic!("unexpected frame after missing capability: {kind:?}");
            }
            drop(writer);
        };
        let client_fut = async {
            let mut local = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
            let mut buf = [0u8; 64];
            let _ = tokio::time::timeout(Duration::from_secs(2), local.read(&mut buf)).await;
        };
        tokio::join!(server_fut, client_fut);
        match next_event(&mut events).await {
            ForwardEvent::TunnelFailed { job_id, message } => {
                assert_eq!(job_id, 8);
                assert!(
                    message.contains("port-forward-v1"),
                    "unexpected error: {message}"
                );
            }
            other => panic!("expected tunnel failure, got {other:?}"),
        }

        let server_fut = async {
            let (mut reader, mut writer) = daemon.accept(&[capabilities::PORT_FORWARD_V1]).await;
            open_forward(&mut reader, 3417).await;
            send_frame(&mut writer, MessageKind::ForwardOpened, &[])
                .await
                .unwrap();
            loop {
                let (kind, payload) = read_frame(&mut reader).await.unwrap();
                match kind {
                    MessageKind::ForwardData => {
                        send_frame(&mut writer, MessageKind::ForwardData, &payload)
                            .await
                            .unwrap();
                    }
                    MessageKind::ForwardClose => break,
                    other => panic!("unexpected frame {other:?}"),
                }
            }
            send_frame(&mut writer, MessageKind::ForwardClose, &[])
                .await
                .unwrap();
        };
        let client_fut = async {
            let local = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
            let (mut reader, mut writer) = local.into_split();
            writer.write_all(b"after-recovery").await.unwrap();
            writer.shutdown().await.unwrap();
            let mut reply = Vec::new();
            reader.read_to_end(&mut reply).await.unwrap();
            assert_eq!(reply, b"after-recovery");
        };
        tokio::join!(server_fut, client_fut);
        stop_worker(stop, handle).await;
    }

    #[tokio::test]
    async fn worker_relays_large_full_duplex_payload_without_deadlock() {
        let daemon = FakeDaemon::start().await;
        let local_port = free_local_port();
        let (stop, mut events, handle) = spawn_worker(make_job(&daemon, 9, local_port, 3417));
        assert!(matches!(
            next_event(&mut events).await,
            ForwardEvent::Bound { job_id: 9, .. }
        ));
        let to_remote = vec![0x3c; 4 * 1024 * 1024];
        let from_remote = vec![0xa5; 4 * 1024 * 1024];

        let server_fut = async {
            let (mut reader, mut writer) = daemon.accept(&[capabilities::PORT_FORWARD_V1]).await;
            open_forward(&mut reader, 3417).await;
            send_frame(&mut writer, MessageKind::ForwardOpened, &[])
                .await
                .unwrap();
            let writer_fut = async {
                for chunk in from_remote.chunks(FORWARD_CHUNK) {
                    send_frame(&mut writer, MessageKind::ForwardData, chunk)
                        .await
                        .unwrap();
                }
                send_frame(&mut writer, MessageKind::ForwardClose, &[])
                    .await
                    .unwrap();
            };
            let reader_fut = async {
                let mut received = Vec::new();
                loop {
                    let (kind, payload) = read_frame(&mut reader).await.unwrap();
                    match kind {
                        MessageKind::ForwardData => received.extend_from_slice(&payload),
                        MessageKind::ForwardClose => break,
                        other => panic!("unexpected frame {other:?}"),
                    }
                }
                assert_eq!(received, to_remote);
            };
            tokio::join!(writer_fut, reader_fut);
        };
        let client_fut = async {
            let local = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
            let (mut reader, mut writer) = local.into_split();
            let writer_fut = async {
                writer.write_all(&to_remote).await.unwrap();
                writer.shutdown().await.unwrap();
            };
            let reader_fut = async {
                let mut received = Vec::new();
                reader.read_to_end(&mut received).await.unwrap();
                assert_eq!(received, from_remote);
            };
            tokio::join!(writer_fut, reader_fut);
        };
        tokio::join!(server_fut, client_fut);
        stop_worker(stop, handle).await;
    }

    #[tokio::test]
    async fn supervisor_replaces_listener_before_retrying_and_after_bind_failure() {
        let (plan_tx, plan_rx) = mpsc::unbounded_channel();
        let (event_tx, mut events) = mpsc::unbounded_channel();
        let supervisor = tokio::spawn(run_supervisor(plan_rx, event_tx));

        let local_port = free_local_port();
        let local_addr = SocketAddr::from(([127, 0, 0, 1], local_port));
        let job1 = ForwardJob {
            id: 1,
            addr: plain_remote_addr(4000, "token-a"),
            rule: PortForwardRule {
                local_port,
                remote_port: 3417,
            },
        };
        plan_tx.send(ForwardPlan { jobs: vec![job1] }).unwrap();
        assert_eq!(
            next_event(&mut events).await,
            ForwardEvent::Bound {
                job_id: 1,
                local_addr
            }
        );

        let job2 = ForwardJob {
            id: 2,
            addr: plain_remote_addr(4001, "token-b"),
            rule: PortForwardRule {
                local_port,
                remote_port: 3417,
            },
        };
        plan_tx
            .send(ForwardPlan {
                jobs: vec![job2.clone()],
            })
            .unwrap();
        assert_eq!(
            next_event(&mut events).await,
            ForwardEvent::Stopped { job_id: 1 }
        );
        assert_eq!(
            next_event(&mut events).await,
            ForwardEvent::Bound {
                job_id: 2,
                local_addr
            }
        );

        let blocker = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let occupied = blocker.local_addr().unwrap().port();
        let job3 = ForwardJob {
            id: 3,
            addr: plain_remote_addr(4002, "token-c"),
            rule: PortForwardRule {
                local_port: occupied,
                remote_port: 3417,
            },
        };
        plan_tx
            .send(ForwardPlan {
                jobs: vec![job2.clone(), job3.clone()],
            })
            .unwrap();
        match next_event(&mut events).await {
            ForwardEvent::BindFailed { job_id, message } => {
                assert_eq!(job_id, 3);
                assert!(!message.is_empty());
            }
            other => panic!("expected bind failure, got {other:?}"),
        }
        drop(blocker);
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        plan_tx
            .send(ForwardPlan {
                jobs: vec![job2, job3],
            })
            .unwrap();
        assert_eq!(
            next_event(&mut events).await,
            ForwardEvent::Bound {
                job_id: 3,
                local_addr: SocketAddr::from(([127, 0, 0, 1], occupied)),
            }
        );

        plan_tx.send(ForwardPlan::default()).unwrap();
        let mut stopped = Vec::new();
        for _ in 0..2 {
            match next_event(&mut events).await {
                ForwardEvent::Stopped { job_id } => stopped.push(job_id),
                other => panic!("expected stopped, got {other:?}"),
            }
        }
        stopped.sort_unstable();
        assert_eq!(stopped, vec![2, 3]);
        drop(plan_tx);
        tokio::time::timeout(Duration::from_secs(5), supervisor)
            .await
            .expect("supervisor did not exit")
            .unwrap();
        assert!(TcpStream::connect(("127.0.0.1", local_port)).await.is_err());
        assert!(TcpStream::connect(("127.0.0.1", occupied)).await.is_err());
    }

    #[tokio::test]
    async fn worker_reports_tunnel_failure_and_recovers_on_next_connection() {
        let daemon = FakeDaemon::start().await;
        let local_port = free_local_port();
        let (stop, mut events, handle) = spawn_worker(make_job(&daemon, 10, local_port, 3417));
        assert!(matches!(
            next_event(&mut events).await,
            ForwardEvent::Bound { job_id: 10, .. }
        ));

        let first_server = async {
            let (sock, _) = daemon.listener.accept().await.unwrap();
            drop(sock);
        };
        let first_client = async {
            let mut local = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
            let mut buf = [0u8; 64];
            let _ = tokio::time::timeout(Duration::from_secs(2), local.read(&mut buf)).await;
        };
        tokio::join!(first_server, first_client);
        match next_event(&mut events).await {
            ForwardEvent::TunnelFailed { job_id, message } => {
                assert_eq!(job_id, 10);
                assert!(!message.is_empty());
            }
            other => panic!("expected tunnel failure, got {other:?}"),
        }

        let server_fut = async {
            let (mut reader, mut writer) = daemon.accept(&[capabilities::PORT_FORWARD_V1]).await;
            open_forward(&mut reader, 3417).await;
            send_frame(&mut writer, MessageKind::ForwardOpened, &[])
                .await
                .unwrap();
            loop {
                let (kind, payload) = read_frame(&mut reader).await.unwrap();
                match kind {
                    MessageKind::ForwardData => {
                        send_frame(&mut writer, MessageKind::ForwardData, &payload)
                            .await
                            .unwrap();
                    }
                    MessageKind::ForwardClose => break,
                    other => panic!("unexpected frame {other:?}"),
                }
            }
            send_frame(&mut writer, MessageKind::ForwardClose, &[])
                .await
                .unwrap();
        };
        let client_fut = async {
            let local = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
            let (mut reader, mut writer) = local.into_split();
            writer.write_all(b"recovered").await.unwrap();
            writer.shutdown().await.unwrap();
            let mut reply = Vec::new();
            reader.read_to_end(&mut reply).await.unwrap();
            assert_eq!(reply, b"recovered");
        };
        tokio::join!(server_fut, client_fut);
        stop_worker(stop, handle).await;
    }

    #[tokio::test]
    async fn worker_rejects_unpaired_plain_addr() {
        let local_port = free_local_port();
        let (stop, mut events, handle) = spawn_worker(ForwardJob {
            id: 11,
            addr: DaemonAddr::local(42731, "plain-token"),
            rule: PortForwardRule {
                local_port,
                remote_port: 3417,
            },
        });
        assert!(matches!(
            next_event(&mut events).await,
            ForwardEvent::Bound { job_id: 11, .. }
        ));
        let local = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
        drop(local);
        match next_event(&mut events).await {
            ForwardEvent::TunnelFailed { job_id, message } => {
                assert_eq!(job_id, 11);
                assert!(
                    message.contains("paired TLS"),
                    "unexpected error: {message}"
                );
            }
            other => panic!("expected tunnel failure, got {other:?}"),
        }
        stop_worker(stop, handle).await;
    }
}
