//! daemon 接入链路：out channel 排空 + 服务端事件泵。
//!
//! - UI → pump：`LinkCmd`（输入/尺寸/结束），经 `DaemonLink::send`。
//! - pump → UI：`UiMsg`（字节/退出/元数据），由视图侧 gpui 任务转发进 view。
//! - `Drop` 只 detach（abort pump），绝不结束会话：关窗口/退出 GUI 不能杀
//!   会话（规格）；结束会话只走显式的 `LinkCmd::Close`。

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use crossh_session::workspace::TermSize;
use crossh_session::{Client, DaemonAddr, ServerEvent};
use terminal::{RemoteOutbound, RemoteOutboundKind};
use tokio::sync::mpsc;

/// 接入的 daemon 目标：本机按需拉起，或显式地址（远端/多工作区 pane 归属）。
pub enum LinkTarget {
    Local,
    Address(DaemonAddr),
}

/// 建链模式：新建交互会话，或接入既有会话（固定标签恢复）。
pub enum LinkMode {
    Create {
        cwd: PathBuf,
        cols: u16,
        rows: u16,
    },
    /// 远端临时终端：只传尺寸，cwd/环境由 daemon 解析，客户端不发送本机路径/环境。
    CreateScratch {
        cols: u16,
        rows: u16,
    },
    Attach {
        id: String,
    },
}

/// UI → pump。输入走 Remote 终端的 out channel（按键/粘贴/鼠标统一漏斗），
/// 这里只剩尺寸与结束。
pub enum LinkCmd {
    Resize(u16, u16),
    Close,
}
/// pump → UI（视图侧 gpui 任务消费）。
pub enum UiMsg {
    /// 接入完成：初始输入权 + cwd + 是否具备自愈能力。
    /// `reattach_nudge` 为真 = 新 daemon+新 GUI，daemon 侧已按需 nudge；
    /// 为假 = 新 GUI+旧 daemon，单流显示且不抖（无自愈，需按键）。
    Attached {
        has_input: bool,
        cwd: Option<String>,
        reattach_nudge: bool,
        /// 双方协商 `smallest-size-v1`：按 daemon 权威几何渲染、observer 也上报目标尺寸。
        fit_smallest: bool,
        /// 会话当前权威几何（`fit_smallest` 时有效）。
        size: Option<TermSize>,
    },
    Bytes(Vec<u8>),
    /// 会话权威几何实时变化（`fit_smallest`）。
    Size(TermSize),
    /// 回放喂完（`ReplayEnd` 之后；空回放也发）：视图据此关闭回放抑制，
    /// 此后的查询应答恢复正常回写。见 `Terminal::replaying_remote`。
    ReplayDone,
    Exited,
    /// 轮询到的输入权/cwd 变化；`reassert` = 本地输入可能刚完成接管，需重报尺寸。
    Meta {
        has_input: bool,
        cwd: Option<String>,
        reassert: bool,
    },
    /// 链路死亡（daemon 不可达/会话消失），携带原因。
    Dead(String),
}

/// 回放是否需要前端抖动：新 GUI 永不抖（daemon nudge 或无自愈）。
/// 旧 daemon 无 `Size` 按单流拼 `Output` 显示；新 daemon 的 `Size` 由
/// `client.read_attached` 跳过标记后拼字节，几何不影响本地 VT 重建。
pub(crate) fn replay_done_needs_resize() -> bool {
    false
}

pub struct DaemonLink {
    cmd_tx: mpsc::UnboundedSender<LinkCmd>,
    _task: tokio::task::JoinHandle<()>,
}

impl DaemonLink {
    pub fn spawn(
        target: LinkTarget,
        mode: LinkMode,
        out_rx: async_channel::Receiver<RemoteOutbound>,
        ui_tx: mpsc::UnboundedSender<UiMsg>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let task = daemon_runtime().spawn(run_link(target, mode, out_rx, cmd_rx, ui_tx));
        Self {
            cmd_tx,
            _task: task,
        }
    }

    pub fn send(&self, cmd: LinkCmd) {
        let _ = self.cmd_tx.send(cmd);
    }
}

fn daemon_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("daemon-link")
            .enable_all()
            .build()
            .expect("daemon link runtime")
    })
}

async fn run_link(
    target: LinkTarget,
    mode: LinkMode,
    out_rx: async_channel::Receiver<RemoteOutbound>,
    mut cmd_rx: mpsc::UnboundedReceiver<LinkCmd>,
    ui_tx: mpsc::UnboundedSender<UiMsg>,
) {
    let connected = match &target {
        LinkTarget::Local => match crossh_session::ensure_daemon().await {
            Ok(addr) => Client::connect_to(&addr).await,
            Err(error) => Err(error),
        },
        LinkTarget::Address(addr) => Client::connect_to(addr).await,
    };
    let mut client = match connected {
        Ok(client) => client,
        Err(error) => {
            let _ = ui_tx.send(UiMsg::Dead(format!("cannot reach daemon: {error}")));
            return;
        }
    };
    let me = client.client_id;
    let attached = match &mode {
        LinkMode::Create { cwd, cols, rows } => {
            client
                .create_shell(Some(cwd.to_string_lossy().into_owned()), *cols, *rows)
                .await
        }
        LinkMode::CreateScratch { cols, rows } => client.create_scratch(*cols, *rows).await,
        LinkMode::Attach { id } => client.attach(id).await,
    };
    let attached = match attached {
        Ok(attached) => attached,
        Err(error) => {
            let _ = ui_tx.send(UiMsg::Dead(format!("cannot attach session: {error}")));
            return;
        }
    };
    let id = attached.session.id.clone();
    // 能力门控：新+新走 daemon nudge；新 GUI+旧 daemon 单流显示且不抖。
    let reattach_nudge = client.supports_reattach_nudge();
    let fit_smallest = client.supports_smallest_size();
    let auto_input = client.supports_auto_input();
    let mut has_input = attached.session.controller == Some(me);
    let _ = ui_tx.send(UiMsg::Attached {
        has_input,
        cwd: attached.session.cwd.clone(),
        reattach_nudge,
        fit_smallest,
        size: attached.size,
    });
    if !attached.replay.is_empty() {
        let _ = ui_tx.send(UiMsg::Bytes(attached.replay));
    }
    // 回放边界：空回放也发，视图的回放抑制据此关闭（只影响重放字节，
    // 此后的实时查询应答恢复正常回写）。
    let _ = ui_tx.send(UiMsg::ReplayDone);

    // 单任务 select：out channel 排空（Remote 出向 → daemon）、UI 命令、
    // 服务端下行、2s 元数据轮询。client 可变借用只属于本循环。
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
             incoming = out_rx.recv() => match incoming {
                 Ok(outbound) => {
                     let bytes = outbound.bytes;
                     log::debug!("gui-send {}B: {:02x?}", bytes.len(), &bytes[..bytes.len().min(16)]);
                     match outbound.kind {
                         RemoteOutboundKind::User => {
                             if client.input(&bytes).await.is_err() {
                                 break;
                             }
                             has_input = true;
                             // 发送即接管（乐观更新，2s 轮询会纠正）；重报尺寸兜底旧 daemon。
                             let _ = ui_tx.send(UiMsg::Meta {
                                 has_input: true,
                                 cwd: None,
                                 reassert: true,
                             });
                         }
                         RemoteOutboundKind::Auto => {
                             if auto_input {
                                 if client.auto_input(&bytes).await.is_err() {
                                     break;
                                 }
                             } else if has_input {
                                 // 旧 daemon 无 AutoInput：仅自认 controller 时才按 Input 发送。
                                 if client.input(&bytes).await.is_err() {
                                     break;
                                 }
                             }
                         }
                     }
                 }
                Err(_) => break,
            },
            cmd = cmd_rx.recv() => match cmd {
                Some(LinkCmd::Resize(cols, rows)) => {
                    let _ = client.resize(cols, rows).await;
                }
                 Some(LinkCmd::Close) => {
                     let _ = client.close(&id).await;
                     break;
                 }
                 // `cmd` 通道关闭 = 视图销毁（关窗口/退出 GUI）：只 detach，
                 // 不结束会话。结束会话只走显式的 `LinkCmd::Close`。
                 None => break,
            },
            event = client.next_event() => match event {
                Ok(ServerEvent::Output { bytes, .. }) => {
                    if ui_tx.send(UiMsg::Bytes(bytes)).is_err() {
                        break;
                    }
                }
                Ok(ServerEvent::Exited(_)) => {
                    let _ = ui_tx.send(UiMsg::Exited);
                    break;
                }
                Ok(ServerEvent::Size(size)) => {
                    let _ = ui_tx.send(UiMsg::Size(size));
                }
                Err(error) => {
                    let _ = ui_tx.send(UiMsg::Dead(format!("daemon link lost: {error}")));
                    break;
                }
            },
            _ = tick.tick() => {
                // 输入权/cwd 轮询：他人接管时点亮只读，cwd 变化时同步。
                if let Ok(sessions) = client.list().await
                    && let Some(session) = sessions.iter().find(|s| s.id == id)
                {
                    has_input = session.controller == Some(me);
                    let _ = ui_tx.send(UiMsg::Meta {
                        has_input,
                        cwd: session.cwd.clone(),
                        reassert: false,
                    });
                }
            }
        }
    }
}

// （测试已精简：回放不抖由 `replay_done_needs_resize` 恒假保证，无需单测桩。）

#[cfg(test)]
mod tests {
    use super::*;
    use crossh_session::handshake::{
        HandshakeOk, HandshakeRequest, PROTOCOL_VERSION, capabilities, verify_handshake,
    };
    use crossh_session::protocol::{
        AttachedReply, CloseRequest, CreateRequest, CreatedReply, ExitedNotice, ListReply,
        MessageKind, ReplayEndMarker, SessionInfo, decode_frame, encode_frame,
    };
    use crossh_session::remote;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn json<T: serde::Serialize>(value: &T) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    fn remote_addr(cred: &remote::DaemonCredentials, port: u16) -> DaemonAddr {
        DaemonAddr {
            host: "127.0.0.1".to_string(),
            port,
            token: cred.token.clone(),
            tls_fingerprint: Some(cred.fingerprint().unwrap()),
        }
    }

    async fn read_frame<R: AsyncRead + Unpin>(
        r: &mut R,
    ) -> std::io::Result<(MessageKind, Vec<u8>)> {
        let mut head = [0u8; 5];
        r.read_exact(&mut head).await?;
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if len < 1 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "bad frame length",
            ));
        }
        let mut payload = vec![0u8; len - 1];
        r.read_exact(&mut payload).await?;
        let mut whole = Vec::with_capacity(4 + len);
        whole.extend_from_slice(&head[..4]);
        whole.push(head[4]);
        whole.extend_from_slice(&payload);
        decode_frame(&whole)
    }

    async fn write_frame<W: AsyncWrite + Unpin>(
        w: &mut W,
        kind: MessageKind,
        payload: &[u8],
    ) -> std::io::Result<()> {
        w.write_all(&encode_frame(kind, payload)?).await
    }

    async fn handshake_server<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        r: &mut R,
        w: &mut W,
        token: &str,
        server_caps: &[&str],
        client_id: u64,
    ) -> HandshakeOk {
        let (kind, payload) = read_frame(r).await.unwrap();
        assert_eq!(kind, MessageKind::Hello);
        let hello: HandshakeRequest = serde_json::from_slice(&payload).unwrap();
        let caps: Vec<String> = server_caps.iter().map(|cap| cap.to_string()).collect();
        let ok = verify_handshake(&hello, PROTOCOL_VERSION, token, &caps, client_id).unwrap();
        write_frame(w, MessageKind::Welcome, &json(&ok))
            .await
            .unwrap();
        ok
    }

    fn session_info(id: &str, cwd: Option<&str>, controller: u64) -> SessionInfo {
        SessionInfo {
            id: id.to_string(),
            cwd: cwd.map(str::to_string),
            program: None,
            controller: Some(controller),
            alive: true,
            exit_code: None,
            project_id: None,
            tab_id: None,
            pane_id: None,
        }
    }

    async fn send_attached<W: AsyncWrite + Unpin>(w: &mut W, session: SessionInfo) {
        write_frame(
            w,
            MessageKind::Created,
            &json(&CreatedReply {
                session: session.clone(),
            }),
        )
        .await
        .unwrap();
        write_frame(
            w,
            MessageKind::Attached,
            &json(&AttachedReply {
                session,
                end_seq: 0,
                size: None,
            }),
        )
        .await
        .unwrap();
        write_frame(
            w,
            MessageKind::ReplayEnd,
            &json(&ReplayEndMarker { end_seq: 0 }),
        )
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_scratch_link_uses_tls_address_and_daemon_cwd() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = remote::generate_credentials(port).unwrap();
        let tls = remote::server_tls_config(&cred).unwrap();
        let addr = remote_addr(&cred, port);
        let token = cred.token.clone();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let stream = remote::accept_server_stream(sock, &tls).await.unwrap();
            let (mut r, mut w) = tokio::io::split(stream);
            handshake_server(
                &mut r,
                &mut w,
                &token,
                &[capabilities::REMOTE_SCRATCH_V1],
                9,
            )
            .await;
            let (kind, payload) = read_frame(&mut r).await.unwrap();
            assert_eq!(kind, MessageKind::Create);
            let req: CreateRequest = serde_json::from_slice(&payload).unwrap();
            assert!(req.scratch);
            assert_eq!((req.cols, req.rows), (100, 30));
            assert!(req.cwd.is_none(), "远端 scratch 不得发送客户端 cwd");
            assert!(req.env.is_none(), "远端 scratch 不得发送客户端 env");
            assert!(req.command.is_none());
            assert!(req.shell.is_none());
            let session = session_info("scratch-1", Some("/daemon/home"), 9);
            send_attached(&mut w, session.clone()).await;
            loop {
                let (kind, payload) =
                    tokio::time::timeout(Duration::from_secs(5), read_frame(&mut r))
                        .await
                        .unwrap()
                        .unwrap();
                match kind {
                    MessageKind::List => {
                        write_frame(
                            &mut w,
                            MessageKind::Listed,
                            &json(&ListReply {
                                sessions: vec![session.clone()],
                            }),
                        )
                        .await
                        .unwrap();
                    }
                    MessageKind::Close => {
                        let close: CloseRequest = serde_json::from_slice(&payload).unwrap();
                        assert_eq!(close.id, "scratch-1");
                        break;
                    }
                    _ => {}
                }
            }
        });
        let (_out_tx, out_rx) = async_channel::unbounded();
        let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel::<UiMsg>();
        let link = DaemonLink::spawn(
            LinkTarget::Address(addr),
            LinkMode::CreateScratch {
                cols: 100,
                rows: 30,
            },
            out_rx,
            ui_tx,
        );
        let msg = tokio::time::timeout(Duration::from_secs(5), ui_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match msg {
            UiMsg::Attached { cwd, .. } => assert_eq!(cwd.as_deref(), Some("/daemon/home")),
            _ => panic!("expected Attached"),
        }
        link.send(LinkCmd::Close);
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_scratch_link_does_not_send_without_negotiated_capability() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = remote::generate_credentials(port).unwrap();
        let tls = remote::server_tls_config(&cred).unwrap();
        let addr = remote_addr(&cred, port);
        let token = cred.token.clone();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let stream = remote::accept_server_stream(sock, &tls).await.unwrap();
            let (mut r, mut w) = tokio::io::split(stream);
            handshake_server(&mut r, &mut w, &token, &[], 3).await;
            // 客户端发现无能力后直接失败并断开：不得收到任何 Create。
            tokio::time::timeout(Duration::from_secs(1), read_frame(&mut r))
                .await
                .ok()
                .and_then(|result| result.ok())
                .is_some_and(|(kind, _)| kind == MessageKind::Create)
        });
        let (_out_tx, out_rx) = async_channel::unbounded();
        let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel::<UiMsg>();
        let _link = DaemonLink::spawn(
            LinkTarget::Address(addr),
            LinkMode::CreateScratch { cols: 80, rows: 24 },
            out_rx,
            ui_tx,
        );
        let msg = tokio::time::timeout(Duration::from_secs(5), ui_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match msg {
            UiMsg::Dead(reason) => assert!(reason.contains("remote-scratch-v1"), "{reason}"),
            _ => panic!("expected Dead"),
        }
        let saw_create = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert!(!saw_create, "未协商能力时不得发送 Create 请求");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_create_request_keeps_cwd_env_and_scratch_false() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = remote::generate_credentials(port).unwrap();
        let tls = remote::server_tls_config(&cred).unwrap();
        let addr = remote_addr(&cred, port);
        let token = cred.token.clone();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let stream = remote::accept_server_stream(sock, &tls).await.unwrap();
            let (mut r, mut w) = tokio::io::split(stream);
            handshake_server(&mut r, &mut w, &token, &[], 4).await;
            let (kind, payload) = read_frame(&mut r).await.unwrap();
            assert_eq!(kind, MessageKind::Create);
            let req: CreateRequest = serde_json::from_slice(&payload).unwrap();
            assert!(!req.scratch);
            assert_eq!(req.cwd.as_deref(), Some("/local/home"));
            assert!(
                req.env.as_ref().is_some_and(|env| !env.is_empty()),
                "本地创建保留调用方环境"
            );
            assert!(req.command.is_none());
            send_attached(&mut w, session_info("local-1", Some("/local/home"), 4)).await;
        });
        let mut client = Client::connect_to(&addr).await.unwrap();
        let attached = client
            .create_shell(Some("/local/home".to_string()), 80, 24)
            .await
            .unwrap();
        assert_eq!(attached.session.id, "local-1");
        server.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_scratch_link_reports_session_exit_as_closed_event() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = remote::generate_credentials(port).unwrap();
        let tls = remote::server_tls_config(&cred).unwrap();
        let addr = remote_addr(&cred, port);
        let token = cred.token.clone();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let stream = remote::accept_server_stream(sock, &tls).await.unwrap();
            let (mut r, mut w) = tokio::io::split(stream);
            handshake_server(
                &mut r,
                &mut w,
                &token,
                &[capabilities::REMOTE_SCRATCH_V1],
                5,
            )
            .await;
            let (kind, _) = read_frame(&mut r).await.unwrap();
            assert_eq!(kind, MessageKind::Create);
            send_attached(
                &mut w,
                session_info("scratch-exit", Some("/daemon/home"), 5),
            )
            .await;
            write_frame(
                &mut w,
                MessageKind::Exited,
                &json(&ExitedNotice {
                    id: "scratch-exit".to_string(),
                    code: 0,
                }),
            )
            .await
            .unwrap();
            // 等客户端读到 Exited 后断开。
            let _ = read_frame(&mut r).await;
        });
        let (_out_tx, out_rx) = async_channel::unbounded();
        let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel::<UiMsg>();
        let _link = DaemonLink::spawn(
            LinkTarget::Address(addr),
            LinkMode::CreateScratch { cols: 80, rows: 24 },
            out_rx,
            ui_tx,
        );
        let mut saw_exited = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let msg = tokio::time::timeout_at(deadline, ui_rx.recv())
                .await
                .unwrap()
                .unwrap();
            match msg {
                UiMsg::Exited => {
                    saw_exited = true;
                    break;
                }
                UiMsg::Attached { .. } | UiMsg::ReplayDone | UiMsg::Meta { .. } => {}
                _ => panic!("expected exit notification"),
            }
        }
        assert!(saw_exited);
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    }
}
