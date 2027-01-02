//! daemon 服务循环：握手 → 会话表 → 帧路由。
//!
//! - 连接先 `Hello` 握手（版本 + 令牌），失败固定文案拒绝并断开，不泄露会话。
//! - 每个连接至多绑定一个会话；`Create` 成功后自动绑定（创建者即首个接入）。
//! - 输入权：已是 controller 的输入直写 PTY；observer 的第一次输入被丢弃但
//!   完成接管（"发送一次输入即取得，从此的按键进入"）。
//! - 接入同步"先订阅、再快照、序号过滤"：订阅与快照之间无 `.await`，
//!   读线程的"先推进环、再广播"顺序保证不丢；序号过滤保证不重。
//! - 退出：子进程退出 → 标记 + 广播 `Exited` → 从表移除；绑定者后续输入收到
//!   `session-closed`。

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot, watch};

use crate::feed::program_state_name;
use crate::handshake::{
    ErrorPayload, HandshakeOk, HandshakeRequest, PROTOCOL_VERSION, capabilities, verify_handshake,
};
use crate::instance::{
    DaemonAddr, daemon_port_file_path, read_daemon_addr, remove_port_file_if_matches,
    write_daemon_addr,
};
use crate::protocol::{
    AttachRequest, AttachedReply, CloseRequest, CreateRequest, CreatedReply, ExitedNotice,
    ListReply, MAX_FRAME, MessageKind, ReplayEndMarker, ResizeRequest, SessionInfo,
    WorkspaceMutateRequest, decode_frame, encode_frame, encode_output,
};
use crate::remote::{self, ServerStream};
use crate::serve_forward::ForwardState;
use crate::session::{
    ControllerId, Ownership, OwnershipEvent, REDRAW_NUDGE_SETTLE, RingSegment, SessionMeta,
    run_redraw_nudge,
};
use crate::spawn::{ChildSession, OutputChunk, SpawnOptions};
use crate::workspace::{SessionId, TermSize, Workspace, WorkspaceSnapshot};
use crate::workspace_actor::{
    Effect, OwnershipMirror, PaneRef, WorkspaceCommand, spawn_workspace_actor,
};
use crate::workspace_store::WorkspaceSaver;

/// 服务端声明的能力（交集后回给客户端）。
fn server_capabilities() -> Vec<String> {
    [
        capabilities::WORKSPACE_V1,
        capabilities::REPLAY_MARK,
        capabilities::OBSERVER_LOCAL_LAYOUT,
        capabilities::READONLY_BADGE,
        capabilities::REATTACH_NUDGE_V1,
        capabilities::SMALLEST_SIZE_V1,
        capabilities::AUTO_INPUT_V1,
        capabilities::GIT_V1,
        capabilities::NOTE_V1,
        capabilities::REMOTE_SCRATCH_V1,
        capabilities::PORT_FORWARD_V1,
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// 回放/重同步分块（32 KiB 一块，与读线程缓冲同量级）。
const SNAPSHOT_CHUNK: usize = 32 * 1024;

/// 会话表条目。
struct SessionEntry {
    child: ChildSession,
    ownership: Ownership,
    meta: SessionMeta,
    /// 退出广播（退出码）。接入者同时订阅它与输出流。
    exit_tx: broadcast::Sender<i32>,
    /// 每个已上报目标尺寸的接入客户端（含 observer）；逐维最小为权威几何。
    client_sizes: HashMap<ControllerId, TermSize>,
    /// 最近一次计算出的目标尺寸（用于去重；实际应用到 PTY 的几何由 `size_tx` 广播）。
    effective_size: TermSize,
    /// 实际应用到 PTY 的权威几何（forwarder 在变化时向客户端发 `Size`）。
    size_tx: watch::Sender<TermSize>,
}

type Handle = Arc<Mutex<SessionEntry>>;
type Sessions = Arc<Mutex<HashMap<String, Handle>>>;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

/// 显式 `Shutdown` 已受理：自检不再重新登记端口文件（否则会和关闭流程抢文件）。
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

fn new_session_id() -> String {
    format!("s{}", NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

/// 总字节流切块并标注每块末端序号（回放发送用）。
fn chunk_with_seq(start_seq: u64, bytes: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut seq = start_seq;
    for piece in bytes.chunks(SNAPSHOT_CHUNK) {
        seq += piece.len() as u64;
        out.push((seq, piece.to_vec()));
    }
    out
}

fn min_client_size(sizes: &HashMap<ControllerId, TermSize>) -> Option<TermSize> {
    let mut iter = sizes.values();
    let first = *iter.next()?;
    Some(iter.fold(first, |acc, size| TermSize {
        cols: acc.cols.min(size.cols),
        rows: acc.rows.min(size.rows),
    }))
}

/// 重新计算逐维最小目标尺寸；没有客户端上报时保持现状（返回 `None`）。
fn recompute_effective_size(entry: &mut SessionEntry) -> Option<TermSize> {
    let size = min_client_size(&entry.client_sizes)?;
    if entry.effective_size == size {
        return None;
    }
    entry.effective_size = size;
    Some(size)
}

/// 把目标尺寸应用到 PTY：工作区 pane 走 actor（同时持久化与封段），
/// 临时会话直接调整 PTY 并广播权威几何。
async fn apply_effective_size(handle: &Handle, runtime: &WorkspaceRuntime, size: TermSize) {
    let session_id = handle.lock().await.meta.id.clone();
    let workspace_pane = runtime
        .mirror
        .read()
        .ok()
        .is_some_and(|mirror| mirror.contains_key(&session_id));
    if workspace_pane {
        let _ = runtime
            .commands
            .send(WorkspaceCommand::ResizePane { session_id, size });
    } else {
        let mut e = handle.lock().await;
        if !e.meta.alive || *e.size_tx.borrow() == size {
            return;
        }
        let _ = e.child.resize(size.cols, size.rows);
        // 真实尺寸封段记环（nudge 临时尺寸从不走这里），恢复读最新值用。
        if let Ok(mut feed) = e.child.feed.lock() {
            feed.resize(size);
        }
        let _ = e.size_tx.send_replace(size);
    }
}

/// 记录一个客户端上报的目标尺寸；逐维最小变化时应用到会话。
async fn set_client_size(
    handle: &Handle,
    runtime: &WorkspaceRuntime,
    client: ControllerId,
    size: TermSize,
) {
    let changed = {
        let mut e = handle.lock().await;
        if !e.meta.alive {
            return;
        }
        e.client_sizes.insert(client, size);
        recompute_effective_size(&mut e)
    };
    if let Some(size) = changed {
        apply_effective_size(handle, runtime, size).await;
    }
}

fn info_of(entry: &SessionEntry) -> SessionInfo {
    SessionInfo {
        id: entry.meta.id.clone(),
        cwd: entry.meta.cwd.clone(),
        program: entry.meta.program.clone(),
        controller: entry.ownership.controller(),
        alive: entry.meta.alive,
        exit_code: entry.meta.exit_code,
        project_id: None,
        tab_id: None,
        pane_id: None,
    }
}

/// 归属镜像合并：在释放会话锁之后调用。
fn merge_ownership(info: &mut SessionInfo, mirror: &OwnershipMirror) {
    let pane = mirror
        .read()
        .ok()
        .and_then(|mirror| mirror.get(&info.id).copied());
    if let Some(pane) = pane {
        info.project_id = Some(pane.project_id.0);
        info.tab_id = Some(pane.tab_id.0);
        info.pane_id = Some(pane.pane_id.0);
    }
}

#[derive(Clone)]
struct WorkspaceRuntime {
    commands: mpsc::UnboundedSender<WorkspaceCommand>,
    snapshots: watch::Receiver<Arc<WorkspaceSnapshot>>,
    mirror: OwnershipMirror,
    data: Arc<crate::serve_data::DataService>,
}

/// 从 feed 刷新元数据的 cwd/程序状态（`ls`/应答前调用）。
fn refresh_meta(entry: &mut SessionEntry) {
    let Ok(feed) = entry.child.feed.lock() else {
        return;
    };
    entry.meta.cwd = feed.cwd().map(str::to_string);
    entry.meta.program = feed
        .program()
        .map(|p| program_state_name(p.state).to_string());
}

/// 连接读写半端：回环明文与 LAN TLS 共用同一套帧路由。
type ConnReader = tokio::io::ReadHalf<ServerStream>;
pub(crate) type ConnWriter = tokio::io::WriteHalf<ServerStream>;

async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<(MessageKind, Vec<u8>)> {
    // 新客户端的未来帧旧 daemon 跳过（与客户端侧对称容错）。
    loop {
        let mut head = [0u8; 5];
        r.read_exact(&mut head).await?;
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if !(1..=MAX_FRAME).contains(&len) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bad frame length",
            ));
        }
        let mut rest = vec![0u8; len - 1];
        r.read_exact(&mut rest).await?;
        let mut full = Vec::with_capacity(4 + len);
        full.extend_from_slice(&head[..4]);
        full.push(head[4]);
        full.extend_from_slice(&rest);
        let (kind, payload) = decode_frame(&full)?;
        if kind == MessageKind::Unknown {
            continue;
        }
        return Ok((kind, payload));
    }
}

pub(crate) async fn send_frame<W: AsyncWrite + Unpin>(
    w: &Arc<Mutex<W>>,
    kind: MessageKind,
    payload: &[u8],
) -> io::Result<()> {
    let frame = encode_frame(kind, payload)?;
    let mut w = w.lock().await;
    w.write_all(&frame).await
}

pub(crate) fn err_payload(code: &'static str, message: impl Into<String>) -> Vec<u8> {
    serde_json::to_vec(&ErrorPayload {
        code: code.to_string(),
        message: message.into(),
    })
    .unwrap_or_default()
}

/// 会话权威几何帧（`Size`）：不占 `seq`，供客户端实时调整本地 VT 网格。
async fn send_size_frame<W: AsyncWrite + Unpin>(
    w: &Arc<Mutex<W>>,
    size: TermSize,
) -> io::Result<()> {
    let body = serde_json::to_vec(&size).unwrap_or_else(|e| {
        log::error!("failed to encode size frame: {e}");
        Vec::new()
    });
    send_frame(w, MessageKind::Size, &body).await
}

/// 局域网监听句柄：由凭证控制器在开启时送入，关闭时中断 accept 与活跃 LAN 连接。
pub struct LanListener {
    pub listener: TcpListener,
    pub tls: Arc<rustls::ServerConfig>,
    /// LAN 独立令牌，与回环令牌不同（配对串携带此令牌）。
    pub token: String,
    pub shutdown: watch::Receiver<bool>,
    /// 保持发送端存活：`changed()` 只在发送端被 drop 时立即返回 Err。
    pub shutdown_tx: watch::Sender<bool>,
}

pub async fn run(
    listener: TcpListener,
    mut lan_rx: mpsc::UnboundedReceiver<Option<LanListener>>,
    token: String,
    workspace: Workspace,
    store: Arc<dyn WorkspaceSaver>,
) -> ! {
    let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
    let mirror = crate::workspace_actor::empty_mirror();
    let (effects_tx, effects_rx) = mpsc::unbounded_channel::<Effect>();
    let handle = spawn_workspace_actor(workspace, store, effects_tx, mirror.clone());
    spawn_effect_runtime(sessions.clone(), handle.commands.clone(), effects_rx);
    spawn_cwd_poller(sessions.clone(), handle.commands.clone());
    spawn_program_poller(sessions.clone(), handle.commands.clone());
    let runtime = WorkspaceRuntime {
        commands: handle.commands,
        snapshots: handle.snapshots,
        mirror,
        data: Arc::new(crate::serve_data::DataService::new()),
    };
    // 自己的认领地址：退出时只删“仍是自己”的端口文件，
    // 避免 6s flush 窗口内新 daemon 已认领时误删新主人的文件。
    let own_addr = DaemonAddr::local(
        listener.local_addr().expect("daemon listener addr").port(),
        token.clone(),
    );
    spawn_ownership_watchdog(own_addr.clone());
    let lan_sessions = sessions.clone();
    let lan_runtime = runtime.clone();
    let lan_own = own_addr.clone();
    tokio::spawn(async move {
        let mut accept_task: Option<tokio::task::JoinHandle<()>> = None;
        while let Some(update) = lan_rx.recv().await {
            if let Some(task) = accept_task.take() {
                task.abort();
                // 等旧监听释放端口后再绑同一端口，避免同端口轮换误报 EADDRINUSE。
                let _ = task.await;
            }
            if let Some(lan) = update {
                let sessions = lan_sessions.clone();
                let runtime = lan_runtime.clone();
                let own_addr = lan_own.clone();
                accept_task = Some(tokio::spawn(async move {
                    let LanListener {
                        listener,
                        tls,
                        token: lan_token,
                        mut shutdown,
                        shutdown_tx: _shutdown_tx,
                    } = lan;
                    loop {
                        let accepted = tokio::select! {
                            _ = shutdown.changed() => break,
                            accepted = listener.accept() => accepted,
                        };
                        let Ok((sock, _)) = accepted else { continue };
                        let sessions = sessions.clone();
                        let token = lan_token.clone();
                        let runtime = runtime.clone();
                        let own_addr = own_addr.clone();
                        let tls = tls.clone();
                        let mut conn_shutdown = shutdown.clone();
                        tokio::spawn(async move {
                            let result = async {
                                let stream = remote::accept_server_stream(sock, &tls).await?;
                                handle_conn(stream, sessions, token, runtime, own_addr, true).await
                            };
                            let result = tokio::select! {
                                result = result => result,
                                _ = conn_shutdown.changed() => Ok(()),
                            };
                            if let Err(e) = result {
                                log::debug!("lan conn ended: {e}");
                            }
                        });
                    }
                }));
            }
        }
    });
    loop {
        let Ok((sock, _)) = listener.accept().await else {
            continue;
        };
        let _ = sock.set_nodelay(true);
        let sessions = sessions.clone();
        let token = token.clone();
        let runtime = runtime.clone();
        let own_addr = own_addr.clone();
        tokio::spawn(async move {
            let stream = ServerStream::Plain(sock);
            if let Err(e) = handle_conn(stream, sessions, token, runtime, own_addr, false).await {
                log::debug!("conn ended: {e}");
            }
        });
    }
}

/// 身份自检：端口文件不再是自己的 → 已被取代，立即退出（不 flush 工作区、
/// 不删别人的端口文件）；端口文件被误删 → 重新登记（本进程仍持有身份锁，
/// 无需退出，更不能由客户端另起一个 daemon）。
///
/// 取代与误删都不该发生（身份锁 + `port_is_dead` 已经拦在前面），这里是
/// 纵深防御：一旦出现，不允许两个 daemon 长期并存、互踩 `workspace.json`。
fn spawn_ownership_watchdog(own: DaemonAddr) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(2));
        let mut warned_unparsable = false;
        loop {
            ticker.tick().await;
            if SHUTTING_DOWN.load(Ordering::SeqCst) {
                return;
            }
            match read_daemon_addr() {
                Some(current) if current == own => {}
                Some(other) => {
                    log::warn!(
                        "daemon superseded by port {} (own port {}); exiting",
                        other.port,
                        own.port
                    );
                    std::process::exit(0);
                }
                None if daemon_port_file_path().exists() => {
                    // 文件在但解析不了：不能当“被误删”去重新登记（`create_new`
                    // 必失败，只会每 2s 刷一条 warn），只报一次留给人工处理。
                    if !warned_unparsable {
                        warned_unparsable = true;
                        log::error!(
                            "daemon port file {} exists but is unparsable; not re-registering",
                            daemon_port_file_path().display()
                        );
                    }
                }
                None => match write_daemon_addr(own.port, &own.token) {
                    Ok(()) => log::warn!(
                        "daemon port file was removed; re-registered on port {}",
                        own.port
                    ),
                    Err(error) => {
                        log::warn!("daemon port file missing and re-register failed: {error}")
                    }
                },
            }
        }
    });
}

/// 运行时副作用：actor 不碰 PTY，spawn/close/resize 都在这里执行。
fn spawn_effect_runtime(
    sessions: Sessions,
    commands: mpsc::UnboundedSender<WorkspaceCommand>,
    mut effects: mpsc::UnboundedReceiver<Effect>,
) {
    tokio::spawn(async move {
        while let Some(effect) = effects.recv().await {
            match effect {
                Effect::Spawn { pane_id, cwd, size } => {
                    // 面板切分走 daemon 内 spawn：基线取 daemon 自身快照，
                    // PATH 同样经唯一来源合并（旧 `env: None` 回落语义保留）。
                    let req = CreateRequest {
                        shell: None,
                        cwd: Some(cwd.to_string_lossy().into_owned()),
                        cols: size.cols,
                        rows: size.rows,
                        command: None,
                        env: Some(crossh_core::env::snapshot()),
                        scratch: false,
                    };
                    match spawn_session(&req).await {
                        Ok(handle) => {
                            let id = handle.lock().await.meta.id.clone();
                            sessions.lock().await.insert(id.clone(), handle.clone());
                            spawn_exit_monitor(
                                sessions.clone(),
                                id.clone(),
                                handle,
                                commands.clone(),
                            );
                            let _ = commands.send(WorkspaceCommand::BindSession {
                                pane_id,
                                session_id: id,
                            });
                        }
                        Err(error) => {
                            log::warn!("workspace pane {pane_id} spawn failed: {error}");
                            let _ = commands.send(WorkspaceCommand::SessionSpawnFailed { pane_id });
                        }
                    }
                }
                Effect::CloseSession { session_id } => {
                    if let Some(handle) = sessions.lock().await.remove(&session_id) {
                        log::info!("workspace session {session_id} closed");
                        handle.lock().await.child.kill();
                    }
                }
                Effect::ResizeSession { session_id, size } => {
                    if let Some(handle) = sessions.lock().await.get(&session_id).cloned() {
                        let mut entry = handle.lock().await;
                        if entry.meta.alive {
                            let size = TermSize {
                                cols: size.cols.max(1),
                                rows: size.rows.max(1),
                            };
                            let _ = entry.child.resize(size.cols, size.rows);
                            // 真实尺寸封段记环（nudge 临时尺寸从不走这里），恢复读最新值用。
                            if let Ok(mut feed) = entry.child.feed.lock() {
                                feed.resize(size);
                            }
                            if *entry.size_tx.borrow() != size {
                                let _ = entry.size_tx.send_replace(size);
                            }
                        }
                    }
                }
                Effect::AcknowledgeProgramStatus { session_id } => {
                    if let Some(handle) = sessions.lock().await.get(&session_id).cloned() {
                        let entry = handle.lock().await;
                        if let Ok(mut feed) = entry.child.feed.lock() {
                            feed.acknowledge_program_status();
                        }
                    }
                }
            }
        }
    });
}

/// 轮询 PTY 的 OSC 7 cwd，变化时通知 actor（会话锁内不调用 actor）。
fn spawn_cwd_poller(sessions: Sessions, commands: mpsc::UnboundedSender<WorkspaceCommand>) {
    tokio::spawn(async move {
        let mut seen: HashMap<SessionId, String> = HashMap::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let mut updates = Vec::new();
            {
                let map = sessions.lock().await;
                for (id, handle) in map.iter() {
                    let Ok(entry) = handle.try_lock() else {
                        continue;
                    };
                    let Ok(feed) = entry.child.feed.lock() else {
                        continue;
                    };
                    let Some(cwd) = feed.cwd().map(str::to_string) else {
                        continue;
                    };
                    if seen.get(id) != Some(&cwd) {
                        seen.insert(id.clone(), cwd.clone());
                        updates.push((id.clone(), cwd));
                    }
                }
            }
            for (session_id, cwd) in updates {
                let _ = commands.send(WorkspaceCommand::PaneCwdChanged {
                    session_id,
                    cwd: std::path::PathBuf::from(cwd),
                });
            }
        }
    });
}

/// 轮询 PTY 的程序状态聚合，变化时通知 actor（revision-neutral；与 cwd 同批快照可见）。
fn spawn_program_poller(sessions: Sessions, commands: mpsc::UnboundedSender<WorkspaceCommand>) {
    tokio::spawn(async move {
        let mut seen: HashMap<SessionId, (Option<String>, bool)> = HashMap::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let mut updates = Vec::new();
            {
                let map = sessions.lock().await;
                for (id, handle) in map.iter() {
                    let Ok(entry) = handle.try_lock() else {
                        continue;
                    };
                    let Ok(feed) = entry.child.feed.lock() else {
                        continue;
                    };
                    let status = feed.program().cloned();
                    let has_unread = feed.program_has_unread();
                    // 用 JSON 指纹去重（`ProgramStatus` 含 `app/msg/progress/id/kind/title`）
                    let fingerprint = status
                        .as_ref()
                        .map(|s| serde_json::to_string(s).unwrap_or_default());
                    let key = (fingerprint, has_unread);
                    if seen.get(id) != Some(&key) {
                        seen.insert(id.clone(), key);
                        updates.push((id.clone(), status, has_unread));
                    }
                }
            }
            for (session_id, status, has_unread) in updates {
                let _ = commands.send(WorkspaceCommand::ProgramStatusChanged {
                    session_id,
                    status,
                    has_unread,
                });
            }
        }
    });
}

/// 连接级可变状态：当前绑定会话、输出转发任务与工作区订阅。
struct DaemonConn {
    client_id: ControllerId,
    /// 双方协商出的 `reattach-nudge-v1`：无此能力的旧客户端只收单流回放，不发 `Size`/不 nudge。
    reattach_nudge: bool,
    /// 双方协商出的 `smallest-size-v1`：允许 observer 上报目标尺寸并按权威几何渲染。
    smallest_size: bool,
    /// 本次连接来自远端（LAN TLS）且双方协商出 `remote-scratch-v1`：
    /// 仅此类连接接受 `CreateRequest.scratch`。
    remote_scratch_allowed: bool,
    /// 本次连接来自远端（LAN TLS）且双方协商出 `port-forward-v1`：
    /// 仅此类连接接受 `ForwardOpen`。
    remote_forward_allowed: bool,
    bound: Option<Handle>,
    /// 当前接入的转发任务（切换绑定/断开时 abort）。
    fwd: Option<tokio::task::JoinHandle<()>>,
    workspace_attached: bool,
    workspace_forward: Option<tokio::task::JoinHandle<()>>,
    /// 已打开的端口转发（存在即连接锁定为转发模式）。
    forward: Option<ForwardState>,
}

impl DaemonConn {
    /// 读帧失败（对端断开）后的清理：解绑 → 结束工作区接入 → 停快照转发/端口转发。
    async fn disconnect(&mut self, runtime: &WorkspaceRuntime) {
        detach_conn(&mut self.bound, &mut self.fwd, self.client_id, runtime).await;
        if self.workspace_attached {
            let _ = runtime.commands.send(WorkspaceCommand::AttachEnded);
        }
        if let Some(task) = self.workspace_forward.take() {
            task.abort();
        }
        crate::serve_forward::cleanup(&mut self.forward);
    }
}

/// 普通帧分发所需的连接共享上下文。
struct FrameContext<'a> {
    sessions: &'a Sessions,
    runtime: &'a WorkspaceRuntime,
    writer: &'a Arc<Mutex<ConnWriter>>,
    data_slots: &'a Arc<tokio::sync::Semaphore>,
    own_addr: &'a DaemonAddr,
    git_enabled: bool,
    note_enabled: bool,
    remote: bool,
}

/// 转发连接已锁定：只接受当前转发方向的帧，拒绝混用会话/工作区帧。
async fn handle_locked_forward(
    state: &mut DaemonConn,
    writer: &Arc<Mutex<ConnWriter>>,
    kind: MessageKind,
    payload: &[u8],
) -> io::Result<()> {
    match kind {
        MessageKind::ForwardData => {
            crate::serve_forward::handle_forward_data(&mut state.forward, writer, payload).await
        }
        MessageKind::ForwardClose => {
            crate::serve_forward::handle_forward_close(&mut state.forward).await
        }
        _ => {
            send_frame(
                writer,
                MessageKind::Error,
                &err_payload("bad_request", "forward connection is dedicated"),
            )
            .await
        }
    }
}

async fn handle_normal_frame(
    state: &mut DaemonConn,
    kind: MessageKind,
    payload: &[u8],
    ctx: &FrameContext<'_>,
) -> io::Result<()> {
    let writer = ctx.writer;
    match kind {
        MessageKind::ForwardOpen => {
            let dedicated =
                state.bound.is_none() && state.fwd.is_none() && !state.workspace_attached;
            crate::serve_forward::handle_forward_open(
                state.remote_forward_allowed,
                dedicated,
                &mut state.forward,
                writer,
                payload,
            )
            .await
        }
        MessageKind::ForwardData | MessageKind::ForwardClose => {
            send_frame(
                writer,
                MessageKind::Error,
                &err_payload("bad_request", "no active forward connection"),
            )
            .await
        }
        MessageKind::List => handle_list(writer, ctx.sessions, ctx.runtime).await,
        MessageKind::Create => {
            handle_create(state, writer, ctx.sessions, ctx.runtime, payload).await
        }
        MessageKind::Attach => {
            handle_attach(state, writer, ctx.sessions, ctx.runtime, payload).await
        }
        MessageKind::Input => handle_input(state, writer, payload).await,
        MessageKind::AutoInput => handle_auto_input(state, payload).await,
        MessageKind::Resize => handle_resize(state, ctx.runtime, payload).await,
        MessageKind::Close => handle_close(ctx.sessions, ctx.runtime, payload).await,
        MessageKind::Shutdown => {
            if ctx.remote {
                send_frame(
                    writer,
                    MessageKind::Error,
                    &err_payload(
                        "shutdown_local_only",
                        "shutdown is only allowed from loopback",
                    ),
                )
                .await
            } else {
                handle_shutdown(ctx.runtime, ctx.own_addr).await;
                Ok(())
            }
        }
        MessageKind::WorkspaceGet => handle_workspace_get(writer, ctx.runtime).await,
        MessageKind::WorkspaceAttach => handle_workspace_attach(state, writer, ctx.runtime).await,
        MessageKind::WorkspaceMutate => handle_workspace_mutate(writer, ctx.runtime, payload).await,
        MessageKind::ProgramRecordsGet => {
            handle_program_records_get(writer, ctx.sessions, ctx.runtime, payload).await
        }
        MessageKind::GitRequest => {
            crate::serve_data::handle_git_frame(
                writer,
                &ctx.runtime.data,
                payload,
                ctx.git_enabled,
                ctx.data_slots,
            )
            .await
        }
        MessageKind::NoteRequest => {
            crate::serve_data::handle_note_frame(
                writer,
                &ctx.runtime.data,
                payload,
                ctx.note_enabled,
                ctx.data_slots,
            )
            .await
        }
        _ => handle_unknown(writer).await,
    }
}

async fn handle_conn(
    stream: ServerStream,
    sessions: Sessions,
    token: String,
    runtime: WorkspaceRuntime,
    own_addr: DaemonAddr,
    remote: bool,
) -> io::Result<()> {
    let client_id: ControllerId = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
    let (mut reader, writer) = tokio::io::split(stream);
    let writer = Arc::new(Mutex::new(writer));

    // 握手必须是第一帧。
    let accepted = handshake(&mut reader, &writer, &token, client_id).await?;
    let reattach_nudge = accepted
        .capabilities
        .iter()
        .any(|cap| cap == capabilities::REATTACH_NUDGE_V1);
    let smallest_size = accepted
        .capabilities
        .iter()
        .any(|cap| cap == capabilities::SMALLEST_SIZE_V1);
    let git_enabled = accepted
        .capabilities
        .iter()
        .any(|cap| cap == capabilities::GIT_V1);
    let note_enabled = accepted
        .capabilities
        .iter()
        .any(|cap| cap == capabilities::NOTE_V1);
    let scratch_enabled = accepted
        .capabilities
        .iter()
        .any(|cap| cap == capabilities::REMOTE_SCRATCH_V1);
    let port_forward_enabled = accepted
        .capabilities
        .iter()
        .any(|cap| cap == capabilities::PORT_FORWARD_V1);
    let data_slots = Arc::new(tokio::sync::Semaphore::new(
        crate::serve_data::MAX_INFLIGHT_DATA_REQUESTS,
    ));

    let mut state = DaemonConn {
        client_id,
        reattach_nudge,
        smallest_size,
        remote_scratch_allowed: remote && scratch_enabled,
        remote_forward_allowed: remote && port_forward_enabled,
        bound: None,
        fwd: None,
        workspace_attached: false,
        workspace_forward: None,
        forward: None,
    };

    loop {
        let (kind, payload) = match read_frame(&mut reader).await {
            Ok(f) => f,
            Err(_) => {
                state.disconnect(&runtime).await;
                return Ok(());
            }
        };
        // 任一帧处理失败(包括写回执时 broken pipe)都要先完成连接解绑清理，
        // 不能因为 `?` 提前返回而遗留 attached 会话/forwarder。
        let result: io::Result<()> = if state.forward.is_some() {
            handle_locked_forward(&mut state, &writer, kind, &payload).await
        } else {
            let ctx = FrameContext {
                sessions: &sessions,
                runtime: &runtime,
                writer: &writer,
                data_slots: &data_slots,
                own_addr: &own_addr,
                git_enabled,
                note_enabled,
                remote,
            };
            handle_normal_frame(&mut state, kind, &payload, &ctx).await
        };
        if let Err(error) = result {
            state.disconnect(&runtime).await;
            return Err(error);
        }
    }
}

/// 握手：校验首帧版本与令牌；失败回 `Error` 后拒绝连接。
/// 成功返回协商结果（含双方能力交集）。
async fn handshake(
    reader: &mut ConnReader,
    writer: &Arc<Mutex<ConnWriter>>,
    token: &str,
    client_id: ControllerId,
) -> io::Result<HandshakeOk> {
    let (kind, payload) = read_frame(reader).await?;
    if kind != MessageKind::Hello {
        // 握手首帧非 Hello：先回固定错误再断开（已认证/未认证都不泄露会话信息）。
        let body = err_payload("handshake", "expected hello");
        send_frame(writer, MessageKind::Error, &body).await?;
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected hello"));
    }
    let req: HandshakeRequest = match serde_json::from_slice(&payload) {
        Ok(req) => req,
        Err(_) => {
            let body = err_payload("handshake", "bad hello");
            send_frame(writer, MessageKind::Error, &body).await?;
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad hello"));
        }
    };
    match verify_handshake(
        &req,
        PROTOCOL_VERSION,
        token,
        &server_capabilities(),
        client_id,
    ) {
        Ok(ok) => {
            let body = serde_json::to_vec(&ok).unwrap_or_else(|e| {
                log::error!("failed to encode welcome reply: {e}");
                Vec::new()
            });
            send_frame(writer, MessageKind::Welcome, &body).await?;
            Ok(ok)
        }
        Err(e) => {
            let body = err_payload("handshake", e.to_string());
            send_frame(writer, MessageKind::Error, &body).await?;
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "handshake failed",
            ))
        }
    }
}

async fn handle_list(
    writer: &Arc<Mutex<ConnWriter>>,
    sessions: &Sessions,
    runtime: &WorkspaceRuntime,
) -> io::Result<()> {
    let mut out = {
        let map = sessions.lock().await;
        let mut out = Vec::with_capacity(map.len());
        for h in map.values() {
            let mut e = h.lock().await;
            refresh_meta(&mut e);
            out.push(info_of(&e));
        }
        out
    };
    for info in &mut out {
        merge_ownership(info, &runtime.mirror);
    }
    let body = serde_json::to_vec(&ListReply { sessions: out }).unwrap_or_else(|e| {
        log::error!("failed to encode session list reply: {e}");
        Vec::new()
    });
    send_frame(writer, MessageKind::Listed, &body).await
}

/// 远端 scratch 的 daemon 侧归一化：拒绝非空 `command`，强制 cwd 为 daemon
/// 用户主目录、`env: None`（走 daemon 自身环境），忽略客户端提供的 cwd/env。
fn prepare_remote_scratch(
    mut req: CreateRequest,
    home: Option<std::path::PathBuf>,
) -> Result<CreateRequest, (&'static str, &'static str)> {
    if req
        .command
        .as_ref()
        .is_some_and(|command| !command.is_empty())
    {
        return Err((
            "bad_request",
            "remote scratch create does not accept a command",
        ));
    }
    let Some(home) = home else {
        return Err((
            "home_unavailable",
            "cannot resolve daemon home directory for remote scratch",
        ));
    };
    req.cwd = Some(home.to_string_lossy().into_owned());
    req.env = None;
    req.command = None;
    Ok(req)
}

async fn handle_create(
    state: &mut DaemonConn,
    writer: &Arc<Mutex<ConnWriter>>,
    sessions: &Sessions,
    runtime: &WorkspaceRuntime,
    payload: &[u8],
) -> io::Result<()> {
    let req: CreateRequest = serde_json::from_slice(payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad create"))?;
    let req = if req.scratch {
        if !state.remote_scratch_allowed {
            return send_frame(
                writer,
                MessageKind::Error,
                &err_payload(
                    "capability_required",
                    "remote-scratch-v1 capability not negotiated",
                ),
            )
            .await;
        }
        match prepare_remote_scratch(req, dirs::home_dir()) {
            Ok(req) => req,
            Err((code, message)) => {
                return send_frame(writer, MessageKind::Error, &err_payload(code, message)).await;
            }
        }
    } else {
        req
    };
    let handle = spawn_session(&req).await?;
    let id = handle.lock().await.meta.id.clone();
    sessions.lock().await.insert(id.clone(), handle.clone());
    log::info!("session {id} created ({}x{})", req.cols, req.rows);
    spawn_exit_monitor(
        sessions.clone(),
        id.clone(),
        handle.clone(),
        runtime.commands.clone(),
    );
    // 创建者自动绑定（首个接入 = controller）。
    detach_conn(&mut state.bound, &mut state.fwd, state.client_id, runtime).await;
    let created = {
        let e = handle.lock().await;
        CreatedReply {
            session: info_of(&e),
        }
    };
    let body = serde_json::to_vec(&created).unwrap_or_else(|e| {
        log::error!("failed to encode created reply: {e}");
        Vec::new()
    });
    send_frame(writer, MessageKind::Created, &body).await?;
    state.bound = Some(handle.clone());
    state.fwd = Some(
        attach_and_stream(
            writer,
            handle,
            state.client_id,
            &runtime.mirror,
            state.reattach_nudge,
            state.smallest_size,
        )
        .await?,
    );
    Ok(())
}

async fn handle_attach(
    state: &mut DaemonConn,
    writer: &Arc<Mutex<ConnWriter>>,
    sessions: &Sessions,
    runtime: &WorkspaceRuntime,
    payload: &[u8],
) -> io::Result<()> {
    let req: AttachRequest = serde_json::from_slice(payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad attach"))?;
    let handle = sessions.lock().await.get(&req.id).cloned();
    let Some(handle) = handle else {
        send_frame(
            writer,
            MessageKind::Error,
            &err_payload("session-gone", &req.id),
        )
        .await?;
        return Ok(());
    };
    if !handle.lock().await.meta.alive {
        send_frame(
            writer,
            MessageKind::Error,
            &err_payload("session-gone", &req.id),
        )
        .await?;
        return Ok(());
    }
    detach_conn(&mut state.bound, &mut state.fwd, state.client_id, runtime).await;
    state.bound = Some(handle.clone());
    log::info!("client {} attached to {}", state.client_id, req.id);
    state.fwd = Some(
        attach_and_stream(
            writer,
            handle,
            state.client_id,
            &runtime.mirror,
            state.reattach_nudge,
            state.smallest_size,
        )
        .await?,
    );
    Ok(())
}

async fn handle_input(
    state: &DaemonConn,
    writer: &Arc<Mutex<ConnWriter>>,
    payload: &[u8],
) -> io::Result<()> {
    let Some(h) = &state.bound else {
        send_frame(
            writer,
            MessageKind::Error,
            &err_payload("no-session", "attach first"),
        )
        .await?;
        return Ok(());
    };
    let mut e = h.lock().await;
    if !e.meta.alive {
        let id = e.meta.id.clone();
        send_frame(
            writer,
            MessageKind::Error,
            &err_payload("session-closed", id),
        )
        .await?;
        return Ok(());
    }
    match e.ownership.on_input(state.client_id) {
        // 已是 controller：直写 PTY。
        None => {
            log::debug!(
                "input {}B to {}: {:?}",
                payload.len(),
                e.meta.id,
                &payload[..payload.len().min(32)],
            );
            if let Err(err) = e.child.write_all(payload) {
                log::debug!("write to pty failed: {err}");
            }
        }
        // observer 的第一次输入：完成接管，本次丢弃，从此进入。
        Some(OwnershipEvent::Takeover { new_controller }) => {
            e.meta.controller = Some(new_controller);
            log::info!(
                "session {} controller -> {new_controller} (takeover)",
                e.meta.id
            );
        }
        Some(OwnershipEvent::Released) | Some(OwnershipEvent::ObserverInputDropped { .. }) => {}
    }
    Ok(())
}

async fn handle_resize(
    state: &DaemonConn,
    runtime: &WorkspaceRuntime,
    payload: &[u8],
) -> io::Result<()> {
    let req: ResizeRequest = serde_json::from_slice(payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad resize"))?;
    if let Some(h) = &state.bound {
        let size = TermSize {
            cols: req.cols.max(1),
            rows: req.rows.max(1),
        };
        // 所有接入客户端的目标尺寸都参与逐维最小（observer 也计入）。
        set_client_size(h, runtime, state.client_id, size).await;
    }
    Ok(())
}

/// 终端自动回包/焦点事件：不取得输入权，仅 controller 写入 PTY，observer 丢弃。
async fn handle_auto_input(state: &DaemonConn, payload: &[u8]) -> io::Result<()> {
    let Some(h) = &state.bound else {
        return Ok(());
    };
    let mut e = h.lock().await;
    if !e.meta.alive || e.ownership.controller() != Some(state.client_id) {
        return Ok(());
    }
    if let Err(err) = e.child.write_all(payload) {
        log::debug!("write auto input to pty failed: {err}");
    }
    Ok(())
}

async fn handle_close(
    sessions: &Sessions,
    runtime: &WorkspaceRuntime,
    payload: &[u8],
) -> io::Result<()> {
    let req: CloseRequest = serde_json::from_slice(payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad close"))?;
    let owner = runtime
        .mirror
        .read()
        .ok()
        .and_then(|mirror| mirror.get(&req.id).copied());
    if let Some(PaneRef { pane_id, .. }) = owner {
        // 布局会话：actor 先解绑、更新布局、持久化，再投 CloseSession。
        let _ = runtime
            .commands
            .send(WorkspaceCommand::ClosePane { pane_id });
    } else if let Some(h) = sessions.lock().await.remove(&req.id) {
        // 临时会话：沿用直接 kill 路径。
        log::info!("session {} closed by client", req.id);
        h.lock().await.child.kill();
    }
    Ok(())
}

async fn handle_shutdown(runtime: &WorkspaceRuntime, own: &DaemonAddr) {
    // 显式停止：flush 工作区、投递关闭效果；只删仍属于自己的端口文件
    // （flush 窗口内新 daemon 若已认领，文件已是新主人的，直接退出）。
    log::info!("shutdown requested, exiting");
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
    let (reply, wait) = oneshot::channel();
    let _ = runtime.commands.send(WorkspaceCommand::Shutdown { reply });
    let _ = tokio::time::timeout(std::time::Duration::from_secs(6), wait).await;
    remove_port_file_if_matches(own);
    std::process::exit(0);
}

async fn handle_workspace_get(
    writer: &Arc<Mutex<ConnWriter>>,
    runtime: &WorkspaceRuntime,
) -> io::Result<()> {
    let (reply, wait) = oneshot::channel();
    let _ = runtime.commands.send(WorkspaceCommand::Get { reply });
    match wait.await {
        Ok(snapshot) => {
            let body = serde_json::to_vec(&*snapshot).unwrap_or_else(|e| {
                log::error!("failed to encode workspace snapshot reply: {e}");
                Vec::new()
            });
            send_frame(writer, MessageKind::WorkspaceSnapshot, &body).await
        }
        Err(_) => {
            send_frame(
                writer,
                MessageKind::Error,
                &err_payload("workspace", "workspace unavailable"),
            )
            .await
        }
    }
}

async fn handle_workspace_attach(
    state: &mut DaemonConn,
    writer: &Arc<Mutex<ConnWriter>>,
    runtime: &WorkspaceRuntime,
) -> io::Result<()> {
    // 同一连接重复 WorkspaceAttach：不重复计数/泄漏旧 forward，只重发当前快照。
    if state.workspace_attached {
        let snapshot = runtime.snapshots.borrow().clone();
        let body = serde_json::to_vec(&*snapshot).unwrap_or_else(|e| {
            log::error!("failed to encode workspace snapshot on re-attach: {e}");
            Vec::new()
        });
        return send_frame(writer, MessageKind::WorkspaceSnapshot, &body).await;
    }
    // 先订阅再 attach：订阅与快照之间不会漏掉发布。
    let mut updates = runtime.snapshots.clone();
    let (reply, wait) = oneshot::channel();
    let _ = runtime.commands.send(WorkspaceCommand::Attach { reply });
    if let Ok(snapshot) = wait.await {
        let body = serde_json::to_vec(&*snapshot).unwrap_or_else(|e| {
            log::error!("failed to encode workspace snapshot on attach: {e}");
            Vec::new()
        });
        send_frame(writer, MessageKind::WorkspaceSnapshot, &body).await?;
    }
    state.workspace_attached = true;
    let forward_writer = writer.clone();
    state.workspace_forward = Some(tokio::spawn(async move {
        while updates.changed().await.is_ok() {
            let snapshot = updates.borrow_and_update().clone();
            let body = serde_json::to_vec(&*snapshot).unwrap_or_else(|e| {
                log::error!("failed to encode workspace snapshot update: {e}");
                Vec::new()
            });
            if send_frame(&forward_writer, MessageKind::WorkspaceSnapshot, &body)
                .await
                .is_err()
            {
                break;
            }
        }
    }));
    Ok(())
}

async fn handle_workspace_mutate(
    writer: &Arc<Mutex<ConnWriter>>,
    runtime: &WorkspaceRuntime,
    payload: &[u8],
) -> io::Result<()> {
    let request: WorkspaceMutateRequest = serde_json::from_slice(payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad mutate"))?;
    let (reply, wait) = oneshot::channel();
    let _ = runtime
        .commands
        .send(WorkspaceCommand::Mutate { request, reply });
    match wait.await {
        Ok(reply) => {
            let body = serde_json::to_vec(&reply).unwrap_or_else(|e| {
                log::error!("failed to encode workspace mutate reply: {e}");
                Vec::new()
            });
            send_frame(writer, MessageKind::WorkspaceMutateReply, &body).await
        }
        Err(_) => {
            send_frame(
                writer,
                MessageKind::Error,
                &err_payload("workspace", "workspace unavailable"),
            )
            .await
        }
    }
}

async fn handle_program_records_get(
    writer: &Arc<Mutex<ConnWriter>>,
    sessions: &Sessions,
    runtime: &WorkspaceRuntime,
    payload: &[u8],
) -> io::Result<()> {
    use crate::protocol::{ProgramRecords, ProgramRecordsGet};
    let request: ProgramRecordsGet = serde_json::from_slice(payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad records get"))?;
    let revision = runtime.snapshots.borrow().revision;
    // pane_id → session_id：经快照 `session` 字段定位，再读 `FeedState::records()`
    let pane_id = crate::workspace::PaneId(request.pane_id);
    let session_id: Option<SessionId> = runtime.snapshots.borrow().projects.iter().find_map(|p| {
        p.tabs.iter().find_map(|t| {
            t.layout
                .find_pane(pane_id)
                .and_then(|pane| pane.session.clone())
        })
    });
    let mut records = Vec::new();
    if let Some(session_id) = session_id {
        let map = sessions.lock().await;
        if let Some(handle) = map.get(&session_id)
            && let Ok(entry) = handle.try_lock()
            && let Ok(feed) = entry.child.feed.lock()
        {
            records = feed.program_records();
        }
    }
    let body = serde_json::to_vec(&ProgramRecords {
        pane_id: request.pane_id,
        records,
        revision,
    })
    .unwrap_or_default();
    send_frame(writer, MessageKind::ProgramRecords, &body).await
}

async fn handle_unknown(writer: &Arc<Mutex<ConnWriter>>) -> io::Result<()> {
    send_frame(
        writer,
        MessageKind::Error,
        &err_payload("bad-request", "unexpected kind"),
    )
    .await
}

async fn detach_conn(
    bound: &mut Option<Handle>,
    fwd: &mut Option<tokio::task::JoinHandle<()>>,
    client: ControllerId,
    runtime: &WorkspaceRuntime,
) {
    if let Some(t) = fwd.take() {
        t.abort();
    }
    if let Some(h) = bound.take() {
        let changed = {
            let mut e = h.lock().await;
            if e.ownership.on_detach(client) == Some(OwnershipEvent::Released) {
                e.meta.controller = None;
            }
            e.client_sizes.remove(&client);
            recompute_effective_size(&mut e)
        };
        if let Some(size) = changed {
            apply_effective_size(&h, runtime, size).await;
        }
    }
}

/// 接入命中即起 nudge 线程：临时尺寸立刻下 PTY，暂留后读环尾最新尺寸恢复。
///
/// - 只动 PTY：不写环分段、不发客户端 `Size`（恢复读环尾，真实 `resize` 已封段）。
/// - 会话已死/判定不命中一律不打扰；`settled` 拿不到锁或已死则放弃恢复。
/// - 恢复跑独立线程，`attach` 回放不被暂留挡住；连续接入各起一线程，
///   都读最新值恢复，以后到者为准自然收敛。
async fn maybe_nudge_redraw(handle: &Handle, client: ControllerId) {
    // Windows 的 `foreground_program()` 恒 false，`redraw_nudge` 按无前台处理
    // 直接返回 None，与原来的平台早退等价；主体无条件编译以便本地 clippy 覆盖。
    let ready = {
        let e = handle.lock().await;
        let foreground = e.child.foreground_program();
        let is_observer = e.ownership.controller() != Some(client);
        let alive = e.meta.alive;
        let transient =
            e.child.feed.lock().ok().and_then(|mut f| {
                f.poll_redraw_nudge(alive, foreground, is_observer, Instant::now())
            });
        transient.map(|t| (t, e.child.nudge_resizer(), Arc::clone(&e.child.feed)))
    };
    let Some((transient, resizer, feed)) = ready else {
        return;
    };
    let entry = handle.clone();
    let settled = move || {
        let size = feed.lock().ok().map(|f| f.current_size())?;
        // 真实 `resize` 短暂持会话锁时拿不到，按存活处理（尺寸以环为准）；
        // 拿得到则看 `alive`，死了就放弃恢复。
        let alive = entry.try_lock().map(|e| e.meta.alive).unwrap_or(true);
        alive.then_some(size)
    };
    if let Err(e) = run_redraw_nudge(transient, REDRAW_NUDGE_SETTLE, resizer, settled) {
        log::debug!("nudge spawn failed: {e}");
    }
}

/// 分段回放：`Prelude`（复用 `Output` 进当前模式）→ 每段 `Size + Output*`。
/// `Size` 只做几何标记不占 `seq`；`Output` 的 `seq` 从 `start` 连续递增。
/// 返回末端 `seq`（应等于 `Attached.end_seq`，调用方保证）。
async fn send_replay<W: AsyncWrite + Unpin>(
    writer: &Arc<Mutex<W>>,
    start: u64,
    prelude: Option<&[u8]>,
    segments: &[RingSegment],
    segmented: bool,
) -> io::Result<u64> {
    let mut cur = start;
    if let Some(pre) = prelude.filter(|p| !p.is_empty()) {
        send_frame(writer, MessageKind::Output, &encode_output(cur, pre)).await?;
    }
    if !segmented {
        // 无 `reattach-nudge-v1` 的旧客户端：只发单流 `Output`，不发新帧 `Size`。
        let flat: Vec<u8> = segments
            .iter()
            .flat_map(|seg| seg.bytes.iter().copied())
            .collect();
        for (seq, chunk) in chunk_with_seq(cur, &flat) {
            cur = seq;
            send_frame(writer, MessageKind::Output, &encode_output(seq, &chunk)).await?;
        }
        return Ok(cur);
    }
    for seg in segments {
        let body = serde_json::to_vec(&seg.size).unwrap_or_else(|e| {
            log::error!("failed to encode replay size frame: {e}");
            Vec::new()
        });
        send_frame(writer, MessageKind::Size, &body).await?;
        for (seq, chunk) in chunk_with_seq(cur, &seg.bytes) {
            cur = seq;
            send_frame(writer, MessageKind::Output, &encode_output(seq, &chunk)).await?;
        }
    }
    Ok(cur)
}

/// 接入并起流：所有权登记 → 订阅 → 快照 → `Attached` → 回放 → `ReplayEnd` →
/// 起转发任务（只跟进 `seq > end_seq` 的块）。
/// 回放按段发 `Size + Output*`，先发 `Prelude`（复用 `Output` 进当前模式）。
async fn attach_and_stream(
    writer: &Arc<Mutex<ConnWriter>>,
    handle: Handle,
    client: ControllerId,
    mirror: &OwnershipMirror,
    reattach_nudge: bool,
    send_size: bool,
) -> io::Result<tokio::task::JoinHandle<()>> {
    // 订阅与快照之间无 `.await`：读线程"先推进环、再广播"的顺序
    // 保证订阅后到达的块序号一定大于快照序号，不丢不重。
    let (out_rx, exit_rx, size_rx, applied_size, attached, start, prelude, segments) = {
        let mut e = handle.lock().await;
        if e.ownership.on_attach(client)
            == Some(OwnershipEvent::Takeover {
                new_controller: client,
            })
        {
            e.meta.controller = Some(client);
        }
        let out_rx = e.child.output_tx.subscribe();
        let exit_rx = e.exit_tx.subscribe();
        let size_rx = e.size_tx.subscribe();
        let applied_size = *e.size_tx.borrow();
        refresh_meta(&mut e);
        let (end_seq, prelude, segs) = e
            .child
            .feed
            .lock()
            .map(|mut f| {
                // 旧查询不补发：脱离期已由读线程代答（无订阅直写 PTY），
                // 此处取走防堆积；回放字节里的查询由新客户端正常应答。
                let _ = f.take_queries();
                (f.seq(), f.replay_prelude(), f.snapshot_segments().1)
            })
            .unwrap_or_default();
        let attached = AttachedReply {
            session: info_of(&e),
            end_seq,
            size: Some(applied_size),
        };
        let total: usize = segs.iter().map(|s| s.bytes.len()).sum();
        let start = end_seq.saturating_sub(total as u64);
        (
            out_rx,
            exit_rx,
            size_rx,
            applied_size,
            attached,
            start,
            prelude,
            segs,
        )
    };
    let mut attached = attached;
    merge_ownership(&mut attached.session, mirror);
    let id = attached.session.id.clone();
    log::debug!(
        "attach {id}: alive={} exit={:?} end_seq={} replay={}B segs={}",
        attached.session.alive,
        attached.session.exit_code,
        attached.end_seq,
        segments.iter().map(|s| s.bytes.len()).sum::<usize>(),
        segments.len(),
    );
    let body = serde_json::to_vec(&attached).unwrap_or_else(|e| {
        log::error!("failed to encode attached reply: {e}");
        Vec::new()
    });
    send_frame(writer, MessageKind::Attached, &body).await?;
    send_replay(writer, start, prelude.as_deref(), &segments, reattach_nudge).await?;
    let end = serde_json::to_vec(&ReplayEndMarker {
        end_seq: attached.end_seq,
    })
    .unwrap_or_else(|e| {
        log::error!("failed to encode replay end marker: {e}");
        Vec::new()
    });
    send_frame(writer, MessageKind::ReplayEnd, &end).await?;
    // 首画已丢的全屏前台程序：仅协商到 `reattach-nudge-v1` 时请它重画
    // （只动 PTY，独立线程不挡回放）。
    if reattach_nudge {
        maybe_nudge_redraw(&handle, client).await;
    }
    // 退出发在订阅之前或回放期间时，broadcast 不会补发；按会话状态补一条。
    let exit_code = {
        let e = handle.lock().await;
        (!e.meta.alive).then(|| e.meta.exit_code.unwrap_or(-1))
    };
    if let Some(code) = exit_code {
        let body = serde_json::to_vec(&ExitedNotice { id, code }).unwrap_or_else(|e| {
            log::error!("failed to encode exited notice: {e}");
            Vec::new()
        });
        send_frame(writer, MessageKind::Exited, &body).await?;
        return Ok(tokio::spawn(async {}));
    }
    Ok(spawn_forwarder(
        writer.clone(),
        out_rx,
        exit_rx,
        size_rx,
        send_size.then_some(applied_size),
        id,
        attached.end_seq,
    ))
}

/// 转发任务：实时块（`seq > end_seq` 才发）、几何变更与退出通知。
/// `initial_size = Some` 表示协商了 `smallest-size-v1`，需要发送权威几何帧。
fn spawn_forwarder(
    writer: Arc<Mutex<ConnWriter>>,
    mut rx: broadcast::Receiver<OutputChunk>,
    mut exit_rx: broadcast::Receiver<i32>,
    mut size_rx: watch::Receiver<TermSize>,
    initial_size: Option<TermSize>,
    id: String,
    end_seq: u64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut last = end_seq;
        let send_size = initial_size.is_some();
        let mut sent_size = initial_size;
        let mut size_open = true;
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Ok(chunk) => {
                        if chunk.seq <= last {
                            continue;
                        }
                        if send_size && sent_size != Some(chunk.size) {
                            if send_size_frame(&writer, chunk.size).await.is_err() {
                                break;
                            }
                            sent_size = Some(chunk.size);
                        }
                        last = chunk.seq;
                        if send_frame(
                            &writer,
                            MessageKind::Output,
                            &encode_output(chunk.seq, &chunk.bytes),
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    // 消费慢丢了块：环上限内的数据已在回放里，
                    // 运行中 lag 的丢失区间直接跳过（序号天然对齐）。
                    Err(broadcast::error::RecvError::Lagged(lagged)) => {
                        log::warn!(
                            "forwarder {id}: lagged by {} chunks, client may need to re-attach to replay missed output",
                            lagged
                        );
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                changed = size_rx.changed(), if send_size && size_open => {
                    match changed {
                        Ok(()) => {
                            let size = *size_rx.borrow_and_update();
                            if sent_size != Some(size) {
                                if send_size_frame(&writer, size).await.is_err() {
                                    break;
                                }
                                sent_size = Some(size);
                            }
                        }
                        Err(_) => size_open = false,
                    }
                },
                code = exit_rx.recv() => {
                    let code = code.unwrap_or(-1);
                    log::debug!("forwarder {id}: exit {code}");
                    let body = serde_json::to_vec(&ExitedNotice { id: id.clone(), code })
                        .unwrap_or_default();
                    let _ = send_frame(&writer, MessageKind::Exited, &body).await;
                    break;
                }
            }
        }
    })
}

/// 退出监视：子进程退出 → 标记 + 广播 `Exited` → 从表移除。
fn spawn_exit_monitor(
    sessions: Sessions,
    id: String,
    handle: Handle,
    commands: mpsc::UnboundedSender<WorkspaceCommand>,
) {
    tokio::spawn(async move {
        log::debug!("exit monitor {id}: start");
        let mut polls: u64 = 0;
        loop {
            let exited = {
                let mut e = handle.lock().await;
                match e.child.try_wait() {
                    Ok(Some(code)) => {
                        e.meta.alive = false;
                        e.meta.exit_code = Some(code);
                        refresh_meta(&mut e);
                        let _ = e.exit_tx.send(code);
                        Some(code)
                    }
                    Ok(None) => {
                        polls += 1;
                        if polls.is_multiple_of(50) {
                            log::debug!("exit monitor {id}: still alive after {polls} polls");
                        }
                        None
                    }
                    Err(err) => {
                        log::debug!("try_wait failed for {id}: {err}");
                        Some(-1)
                    }
                }
            };
            if let Some(code) = exited {
                sessions.lock().await.remove(&id);
                log::info!("session {id} exited with {code}");
                let _ = commands.send(WorkspaceCommand::SessionExited {
                    session_id: id.clone(),
                });
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    });
}

async fn spawn_session(req: &CreateRequest) -> io::Result<Handle> {
    let cwd = req.cwd.clone().map(std::path::PathBuf::from);
    let cols = req.cols.max(1);
    let rows = req.rows.max(1);
    // 基线环境：调用方快照优先（`run --` 在哪调起就用哪的环境）；
    // 老客户端不带 env 时回落 daemon 自身（0.44.x 行为）。
    let mut base: HashMap<String, String> = match &req.env {
        Some(env) => env.iter().cloned().collect(),
        None => std::env::vars_os()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect(),
    };
    // PATH 唯一真相来源：基线再与登录 shell + 回退合并，只增不减。
    base = crossh_core::env::effective_env(&base);
    // PWD 跟随请求的 cwd（调用方 PWD 是旧的）；OLDPWD 丢弃。
    if let Some(cwd) = &cwd {
        base.insert("PWD".to_string(), cwd.to_string_lossy().into_owned());
        base.remove("OLDPWD");
    }
    // `run --` 一次性命令走裸启动（无集成脚本）；否则按 shell 装配集成。
    let raw_cmd = req.command.clone().filter(|c| !c.is_empty());
    let shell_prog = req
        .shell
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| base.get("SHELL").cloned().filter(|s| !s.is_empty()))
        .unwrap_or_else(crossh_core::terminal::get_system_shell);
    let id = new_session_id();
    let spawn_id = id.clone();
    let opt = tokio::task::spawn_blocking(move || match raw_cmd {
        Some(argv) => SpawnOptions::raw(&argv, cwd, cols, rows, base),
        None => SpawnOptions::interactive_shell(&shell_prog, cwd, cols, rows, base),
    })
    .await
    .map_err(|e| io::Error::other(e.to_string()))??;
    let child = tokio::task::spawn_blocking(move || ChildSession::spawn(&spawn_id, opt))
        .await
        .map_err(|e| io::Error::other(e.to_string()))??;
    let meta = SessionMeta {
        id: id.clone(),
        cwd: req.cwd.clone(),
        title: None,
        program: None,
        controller: None,
        alive: true,
        exit_code: None,
    };
    let (exit_tx, _) = broadcast::channel(1);
    let effective_size = TermSize { cols, rows };
    let (size_tx, _) = watch::channel(effective_size);
    Ok(Arc::new(Mutex::new(SessionEntry {
        child,
        ownership: Ownership::new(),
        meta,
        exit_tx,
        client_sizes: HashMap::new(),
        effective_size,
        size_tx,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::FeedState;
    use crate::protocol::decode_output;
    use std::time::Duration;
    use tokio::net::TcpStream;

    /// 首画已丢的 feed：全量在备用屏，环内已无切换（与 `feed.rs` 同构）。
    fn lost_feed() -> FeedState {
        let mut feed = FeedState::new();
        feed.push(b"\x1b[?1049h");
        feed.push(&vec![b'.'; crate::session::REPLAY_LIMIT_BYTES - 8]);
        feed.push(b"!");
        assert!(feed.alt_screen_now());
        assert!(!feed.alt_screen_in_ring());
        feed
    }

    /// 分段回放后跟 `ReplayEnd`，`Size` 不占 `seq`，冷却内只 nudge 一次（信任边界：冷却真值）。
    #[tokio::test]
    async fn segmented_replay_ends_with_replay_end_and_nudges_once() {
        let mut feed = FeedState::new();
        feed.push(b"a");
        feed.resize(TermSize {
            cols: 100,
            rows: 30,
        });
        feed.push(b"b");
        let (end_seq, segs) = feed.snapshot_segments();
        assert_eq!((end_seq, segs.len()), (2, 2));
        assert_eq!(feed.replay_prelude(), None, "主屏无前导");
        // 走真实 `send_replay` 发帧，对端按序收。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (mut r, _) = sock.into_split();
            // 按序收：`Size, Output(a), Size, Output(b), ReplayEnd`。
            let mut sizes = Vec::new();
            let mut bytes = Vec::new();
            let mut seqs = Vec::new();
            loop {
                let (kind, payload) = read_frame(&mut r).await.unwrap();
                match kind {
                    MessageKind::Size => {
                        let s: TermSize = serde_json::from_slice(&payload).unwrap();
                        sizes.push(s);
                    }
                    MessageKind::Output => {
                        let (seq, chunk) = decode_output(&payload).unwrap();
                        seqs.push(seq);
                        bytes.extend_from_slice(&chunk);
                    }
                    MessageKind::ReplayEnd => {
                        let mark: ReplayEndMarker = serde_json::from_slice(&payload).unwrap();
                        return (sizes, bytes, seqs, mark.end_seq);
                    }
                    _ => panic!("回放段只含 Size/Output/ReplayEnd"),
                }
            }
        });
        let sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (_, w) = sock.into_split();
        let writer = Arc::new(Mutex::new(w));
        let total: usize = segs.iter().map(|s| s.bytes.len()).sum();
        let start = end_seq.saturating_sub(total as u64);
        let last = send_replay(&writer, start, None, &segs, true)
            .await
            .unwrap();
        assert_eq!(last, end_seq, "`Size` 不占 `seq`，末端即总流偏移");
        let end = serde_json::to_vec(&ReplayEndMarker { end_seq }).unwrap_or_else(|e| {
            log::error!("failed to encode replay end marker: {e}");
            Vec::new()
        });
        send_frame(&writer, MessageKind::ReplayEnd, &end)
            .await
            .unwrap();
        drop(writer);
        let (sizes, bytes, seqs, mark_seq) = accept.await.unwrap();
        assert_eq!(
            sizes,
            vec![
                TermSize::default(),
                TermSize {
                    cols: 100,
                    rows: 30
                }
            ]
        );
        assert_eq!(bytes, b"ab");
        assert_eq!(mark_seq, end_seq, "回放后跟 `ReplayEnd`");
        assert_eq!(seqs, vec![1, 2], "`seq` 只随字节递增");
        // 冷却内只 nudge 一次：首次命中，500ms 内不再请。
        let mut nudge = lost_feed();
        let now = Instant::now();
        assert!(nudge.poll_redraw_nudge(true, true, false, now).is_some());
        assert_eq!(
            nudge.poll_redraw_nudge(true, true, false, now + Duration::from_millis(500)),
            None
        );
    }

    #[test]
    fn smallest_client_size_uses_component_min() {
        let mut sizes = HashMap::new();
        assert_eq!(min_client_size(&sizes), None);
        sizes.insert(
            1,
            TermSize {
                cols: 200,
                rows: 50,
            },
        );
        sizes.insert(
            2,
            TermSize {
                cols: 100,
                rows: 60,
            },
        );
        assert_eq!(
            min_client_size(&sizes),
            Some(TermSize {
                cols: 100,
                rows: 50
            })
        );
        sizes.remove(&2);
        assert_eq!(
            min_client_size(&sizes),
            Some(TermSize {
                cols: 200,
                rows: 50
            })
        );
    }

    #[test]
    fn server_advertises_reattach_nudge_capability() {
        assert!(
            server_capabilities()
                .iter()
                .any(|cap| cap == capabilities::REATTACH_NUDGE_V1)
        );
        for capability in [
            capabilities::SMALLEST_SIZE_V1,
            capabilities::AUTO_INPUT_V1,
            capabilities::GIT_V1,
            capabilities::NOTE_V1,
            capabilities::REMOTE_SCRATCH_V1,
            capabilities::PORT_FORWARD_V1,
        ] {
            assert!(
                server_capabilities().iter().any(|cap| cap == capability),
                "daemon should advertise {capability}"
            );
            assert!(
                crate::client::client_capabilities()
                    .iter()
                    .any(|cap| cap == capability),
                "client should declare {capability}"
            );
        }
    }

    #[test]
    fn prepare_remote_scratch_uses_daemon_home_and_rejects_bad_input() {
        let base = || CreateRequest {
            shell: Some("/bin/sh".to_string()),
            cwd: Some("/client-home".to_string()),
            cols: 100,
            rows: 30,
            command: None,
            env: Some(vec![("CLIENT_ONLY".to_string(), "1".to_string())]),
            scratch: true,
        };
        let ready = prepare_remote_scratch(base(), Some(std::path::PathBuf::from("/daemon/home")))
            .expect("daemon home resolves scratch");
        assert_eq!(ready.cwd.as_deref(), Some("/daemon/home"));
        assert!(ready.env.is_none(), "daemon 自身环境：不得保留客户端 env");
        assert!(ready.command.is_none());
        assert!(ready.scratch);

        let mut with_command = base();
        with_command.command = Some(vec!["echo".to_string(), "nope".to_string()]);
        let error = prepare_remote_scratch(with_command, Some("/daemon/home".into())).unwrap_err();
        assert_eq!(error.0, "bad_request");

        let error = prepare_remote_scratch(base(), None).unwrap_err();
        assert_eq!(error.0, "home_unavailable");
    }

    /// 无能力旧客户端：单流 `Output` 回放，不出现新帧 `Size`，末端 `seq` 不变。
    #[tokio::test]
    async fn legacy_client_replay_is_single_stream_without_size_frames() {
        let mut feed = FeedState::new();
        feed.push(b"a");
        feed.resize(TermSize {
            cols: 100,
            rows: 30,
        });
        feed.push(b"b");
        let (end_seq, segs) = feed.snapshot_segments();
        assert_eq!(segs.len(), 2, "源 feed 确有多段几何");
        let start = end_seq.saturating_sub(2);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (mut r, _) = sock.into_split();
            let mut kinds = Vec::new();
            let mut bytes = Vec::new();
            loop {
                let (kind, payload) = read_frame(&mut r).await.unwrap();
                if kind == MessageKind::ReplayEnd {
                    break;
                }
                kinds.push(kind);
                if kind == MessageKind::Output {
                    let (_, chunk) = decode_output(&payload).unwrap();
                    bytes.extend_from_slice(&chunk);
                }
            }
            (kinds, bytes)
        });
        let sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (_, w) = sock.into_split();
        let writer = Arc::new(Mutex::new(w));
        let last = send_replay(&writer, start, None, &segs, false)
            .await
            .unwrap();
        assert_eq!(last, end_seq);
        send_frame(
            &writer,
            MessageKind::ReplayEnd,
            &serde_json::to_vec(&ReplayEndMarker { end_seq }).unwrap(),
        )
        .await
        .unwrap();
        drop(writer);
        let (kinds, bytes) = accept.await.unwrap();
        assert!(
            kinds.iter().all(|kind| *kind == MessageKind::Output),
            "旧客户端不得收到 `Size` 新帧：{kinds:?}"
        );
        assert_eq!(bytes, b"ab");
    }

    #[test]
    fn attach_drops_stale_queries_but_keeps_bytes_for_new_client() {
        // 脱离期已代答的旧查询：attach 取走防堆积，回放字节仍带原文供新客户端应答。
        let mut feed = FeedState::new();
        feed.push(b"\x1b[c");
        // 模拟 `attach_and_stream` 快照时的取走逻辑（与实现同序）。
        let _ = feed.take_queries();
        assert!(feed.take_queries().is_empty());
        let (_, bytes) = feed.snapshot();
        assert!(bytes.windows(3).any(|w| w == b"\x1b[c"));
        // 全屏残留 `133;B` + 前台有程序：不采信在提示符，保留重建的屏。
        let mut full = FeedState::new();
        full.push(b"\x1b]133;B\x07\x1b[?1049h");
        assert!(full.stored_at_prompt());
        assert!(!full.replayed_at_prompt(true));
        assert!(full.replayed_at_prompt(false));
    }
}
