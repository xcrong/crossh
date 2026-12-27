//! 阻塞式数据客户端：按 `RemoteBinding`/`DaemonAddr` 建 TLS + 令牌握手连接，
//! 长连接复用、断线/超时后下一次请求懒重建、`request_id` 多路应答与分片重组。
//!
//! 专属 OS 线程 + current-thread tokio 运行时承载连接；调用方线程只做阻塞收发，
//! 不要求调用方处于 tokio 上下文。

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

use crate::data_protocol::{DataErrorPayload, DataReplyChunk};
use crate::handshake::{
    ErrorPayload, HandshakeOk, HandshakeRequest, PROTOCOL_VERSION, capabilities,
};
use crate::instance::DaemonAddr;
use crate::protocol::{MAX_FRAME, MessageKind, decode_frame, encode_frame};
use crate::remote::{self, DaemonStream, RemoteBinding};

/// Git 读查询超时。
pub const GIT_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Git 写操作（含 push/pull/fetch/fetch-all）超时。
pub const GIT_WRITE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// 笔记请求超时。
pub const NOTE_TIMEOUT: Duration = Duration::from_secs(15);
/// 建连 + 握手超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 数据请求错误：保留稳定错误码与可展示文案（不含令牌/正文）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataError {
    pub code: String,
    pub message: String,
}

impl DataError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    fn from_payload(payload: DataErrorPayload) -> Self {
        Self {
            code: payload.code,
            message: payload.message,
        }
    }
}

impl fmt::Display for DataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DataError {}

/// 阻塞门面：可 `Arc` 共享，多线程可并发 `request`。
pub struct DataClient {
    inner: Arc<ClientInner>,
}

impl fmt::Debug for DataClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataClient")
            .field("addr", &self.inner.addr)
            .finish()
    }
}

impl DataClient {
    /// 按保存的绑定建客户端（首次请求时才真正建连/握手）。
    pub fn new(binding: &RemoteBinding) -> Self {
        Self::from_addr(binding.addr())
    }

    pub fn from_addr(addr: DaemonAddr) -> Self {
        Self {
            inner: Arc::new(ClientInner {
                addr,
                next_id: AtomicU64::new(1),
                conn: Mutex::new(None),
            }),
        }
    }

    /// 发一条请求并等待重组后的 JSON 字符串反序列化为 `T`。
    ///
    /// `build_payload` 在每次真正发送前以 `request_id` 构造请求载荷；连接在发送前
    /// 已失效时最多重建一次。**已发送后的超时/断线不自动重试**（服务端操作可能
    /// 已执行），由调用方按需幂等重试。
    pub fn request<T: DeserializeOwned>(
        &self,
        kind: MessageKind,
        timeout: Duration,
        max_bytes: usize,
        build_payload: impl Fn(u64) -> Vec<u8>,
    ) -> Result<T, DataError> {
        let required_capability = match kind {
            MessageKind::GitRequest => Some(capabilities::GIT_V1),
            MessageKind::NoteRequest => Some(capabilities::NOTE_V1),
            _ => None,
        };
        for attempt in 0..2 {
            let handle = self.connection()?;
            if let Some(capability) = required_capability
                && !handle.capabilities.iter().any(|cap| cap == capability)
            {
                return Err(DataError::new(
                    "capability_missing",
                    format!("daemon does not support {capability}"),
                ));
            }
            let request_id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
            let payload = build_payload(request_id);
            let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
            {
                let Ok(mut pending) = handle.pending.lock() else {
                    return Err(DataError::new("internal", "data pending lock poisoned"));
                };
                if !handle.alive.load(Ordering::SeqCst) {
                    drop(pending);
                    continue;
                }
                pending.insert(
                    request_id,
                    PendingEntry {
                        sender: reply_tx,
                        max_bytes,
                    },
                );
            }
            if handle.out_tx.send((kind, payload)).is_err() {
                if let Ok(mut pending) = handle.pending.lock() {
                    pending.remove(&request_id);
                }
                if attempt == 0 {
                    self.invalidate(&handle);
                    continue;
                }
                return Err(DataError::new("disconnected", "data connection closed"));
            }
            match reply_rx.recv_timeout(timeout) {
                Ok(Ok(text)) => {
                    return serde_json::from_str::<T>(&text).map_err(|error| {
                        DataError::new("protocol", format!("bad data reply: {error}"))
                    });
                }
                Ok(Err(payload)) => {
                    let error = DataError::from_payload(payload);
                    if error.code == "disconnected" {
                        self.invalidate(&handle);
                    }
                    return Err(error);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(mut pending) = handle.pending.lock() {
                        pending.remove(&request_id);
                    }
                    // 超时后下一次请求重建连接，丢弃迟到的分片/回执。
                    self.invalidate(&handle);
                    return Err(DataError::new(
                        "timeout",
                        format!("data request timed out after {}s", timeout.as_secs()),
                    ));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    if let Ok(mut pending) = handle.pending.lock() {
                        pending.remove(&request_id);
                    }
                    self.invalidate(&handle);
                    return Err(DataError::new("disconnected", "data connection closed"));
                }
            }
        }
        Err(DataError::new("disconnected", "data connection closed"))
    }

    fn connection(&self) -> Result<ConnHandle, DataError> {
        let mut guard = self
            .inner
            .conn
            .lock()
            .map_err(|_| DataError::new("internal", "data connection lock poisoned"))?;
        if let Some(handle) = guard.as_ref() {
            if handle.alive.load(Ordering::SeqCst) {
                return Ok(handle.clone());
            }
            *guard = None;
        }
        let handle = spawn_connection(self.inner.addr.clone())
            .map_err(|error| DataError::new("disconnected", error.to_string()))?;
        *guard = Some(handle.clone());
        Ok(handle)
    }

    fn invalidate(&self, handle: &ConnHandle) {
        handle.alive.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.inner.conn.lock()
            && guard
                .as_ref()
                .is_some_and(|current| current.conn_id == handle.conn_id)
        {
            *guard = None;
        }
    }
}

struct ClientInner {
    addr: DaemonAddr,
    next_id: AtomicU64,
    conn: Mutex<Option<ConnHandle>>,
}

#[derive(Clone)]
struct ConnHandle {
    conn_id: u64,
    out_tx: mpsc::UnboundedSender<(MessageKind, Vec<u8>)>,
    pending: Arc<Mutex<HashMap<u64, PendingEntry>>>,
    alive: Arc<AtomicBool>,
    capabilities: Vec<String>,
}

struct PendingEntry {
    sender: std::sync::mpsc::SyncSender<Result<String, DataErrorPayload>>,
    max_bytes: usize,
}

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

fn spawn_connection(addr: DaemonAddr) -> io::Result<ConnHandle> {
    let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let pending = Arc::new(Mutex::new(HashMap::new()));
    let alive = Arc::new(AtomicBool::new(true));
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<Vec<String>, String>>(1);
    let thread_pending = pending.clone();
    let thread_alive = alive.clone();
    std::thread::Builder::new()
        .name("crossh-data".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let message = format!("data runtime: {error}");
                    let _ = ready_tx.send(Err(message.clone()));
                    thread_alive.store(false, Ordering::SeqCst);
                    fail_pending(&thread_pending, "disconnected", &message);
                    return;
                }
            };
            runtime.block_on(connection_main(
                addr,
                out_rx,
                thread_pending,
                thread_alive,
                ready_tx,
            ));
        })?;
    let capabilities = match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
        Ok(Ok(capabilities)) => capabilities,
        Ok(Err(message)) => {
            alive.store(false, Ordering::SeqCst);
            return Err(io::Error::new(io::ErrorKind::NotConnected, message));
        }
        Err(_) => {
            alive.store(false, Ordering::SeqCst);
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "data connection setup timed out",
            ));
        }
    };
    Ok(ConnHandle {
        conn_id,
        out_tx,
        pending,
        alive,
        capabilities,
    })
}

type ClientReader = ReadHalf<DaemonStream>;
type ClientWriter = WriteHalf<DaemonStream>;

async fn handshake(addr: &DaemonAddr) -> io::Result<(ClientReader, ClientWriter, Vec<String>)> {
    let connect = tokio::time::timeout(CONNECT_TIMEOUT, remote::connect_stream(addr));
    let stream = connect
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "data connect timed out"))??;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let hello = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: crate::client::client_capabilities(),
        token: addr.token.clone(),
    };
    let payload = serde_json::to_vec(&hello)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    write_frame_async(&mut writer, MessageKind::Hello, &payload).await?;
    let (kind, payload) = tokio::time::timeout(CONNECT_TIMEOUT, read_frame_async(&mut reader))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "data handshake timed out"))??;
    if kind != MessageKind::Welcome {
        let message = serde_json::from_slice::<ErrorPayload>(&payload)
            .map(|error| error.message)
            .unwrap_or_else(|_| "data handshake rejected".to_string());
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, message));
    }
    let welcome: HandshakeOk = serde_json::from_slice(&payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad welcome"))?;
    Ok((reader, writer, welcome.capabilities))
}

async fn connection_main(
    addr: DaemonAddr,
    mut out_rx: mpsc::UnboundedReceiver<(MessageKind, Vec<u8>)>,
    pending: Arc<Mutex<HashMap<u64, PendingEntry>>>,
    alive: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::SyncSender<Result<Vec<String>, String>>,
) {
    let (mut reader, mut writer) = match handshake(&addr).await {
        Ok((reader, writer, capabilities)) => {
            let _ = ready_tx.send(Ok(capabilities));
            (reader, writer)
        }
        Err(error) => {
            let _ = ready_tx.send(Err(error.to_string()));
            alive.store(false, Ordering::SeqCst);
            fail_pending(&pending, "disconnected", &error.to_string());
            return;
        }
    };
    let mut reassembly: HashMap<u64, (String, u32)> = HashMap::new();
    let mut last_error: Option<String> = None;
    loop {
        tokio::select! {
            outgoing = out_rx.recv() => {
                let Some((kind, payload)) = outgoing else { break; };
                if let Err(error) = write_frame_async(&mut writer, kind, &payload).await {
                    last_error = Some(error.to_string());
                    break;
                }
                let _ = writer.flush().await;
            }
            incoming = read_frame_async(&mut reader) => {
                match incoming {
                    Ok((kind, payload)) => match kind {
                        MessageKind::GitReply | MessageKind::NoteReply => {
                            handle_reply(&payload, &pending, &mut reassembly);
                        }
                        MessageKind::Error => {
                            let message = serde_json::from_slice::<ErrorPayload>(&payload)
                                .map(|error| error.message)
                                .unwrap_or_else(|_| "daemon error".to_string());
                            fail_pending(&pending, "daemon_error", &message);
                        }
                        _ => {}
                    },
                    Err(error) => {
                        last_error = Some(error.to_string());
                        break;
                    }
                }
            }
        }
    }
    alive.store(false, Ordering::SeqCst);
    fail_pending(
        &pending,
        "disconnected",
        last_error.as_deref().unwrap_or("data connection closed"),
    );
}

fn handle_reply(
    payload: &[u8],
    pending: &Arc<Mutex<HashMap<u64, PendingEntry>>>,
    reassembly: &mut HashMap<u64, (String, u32)>,
) {
    let Ok(chunk) = serde_json::from_slice::<DataReplyChunk>(payload) else {
        fail_pending(pending, "protocol", "malformed data reply");
        return;
    };
    let Ok(mut map) = pending.lock() else {
        return;
    };
    // 超时/放弃的请求不再接收分片：清掉其残余重组缓冲。
    reassembly.retain(|id, _| map.contains_key(id));
    let id = chunk.request_id;
    let Some(max_bytes) = map.get(&id).map(|entry| entry.max_bytes) else {
        reassembly.remove(&id);
        return;
    };
    if let Some(error) = chunk.error {
        reassembly.remove(&id);
        if let Some(entry) = map.remove(&id) {
            drop(map);
            let _ = entry.sender.send(Err(error));
        }
        return;
    }
    let state = reassembly.entry(id).or_insert((String::new(), 0));
    if state.1 != chunk.seq {
        reassembly.remove(&id);
        let entry = map.remove(&id);
        drop(map);
        if let Some(entry) = entry {
            let _ = entry.sender.send(Err(DataErrorPayload::new(
                "protocol",
                "out-of-order data reply",
            )));
        }
        return;
    }
    if state.0.len().saturating_add(chunk.chunk.len()) > max_bytes {
        reassembly.remove(&id);
        let entry = map.remove(&id);
        drop(map);
        if let Some(entry) = entry {
            let _ = entry.sender.send(Err(DataErrorPayload::new(
                "too_large",
                "data reply exceeds reassembly limit",
            )));
        }
        return;
    }
    state.0.push_str(&chunk.chunk);
    state.1 = state.1.wrapping_add(1);
    if !chunk.done {
        return;
    }
    let text = reassembly
        .remove(&id)
        .map(|(text, _)| text)
        .unwrap_or_default();
    let entry = map.remove(&id);
    drop(map);
    if let Some(entry) = entry {
        let _ = entry.sender.send(Ok(text));
    }
}

fn fail_pending(new_pending: &Arc<Mutex<HashMap<u64, PendingEntry>>>, code: &str, message: &str) {
    let entries: Vec<PendingEntry> = match new_pending.lock() {
        Ok(mut map) => map.drain().map(|(_, entry)| entry).collect(),
        Err(_) => return,
    };
    for entry in entries {
        let _ = entry.sender.send(Err(DataErrorPayload::new(code, message)));
    }
}

async fn read_frame_async<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<(MessageKind, Vec<u8>)> {
    loop {
        let mut head = [0u8; 5];
        reader.read_exact(&mut head).await?;
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if !(1..=MAX_FRAME).contains(&len) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bad frame length",
            ));
        }
        let mut full = Vec::with_capacity(4 + len);
        full.extend_from_slice(&head[..4]);
        full.push(head[4]);
        let mut rest = vec![0u8; len - 1];
        reader.read_exact(&mut rest).await?;
        full.extend_from_slice(&rest);
        let (kind, payload) = decode_frame(&full)?;
        if kind == MessageKind::Unknown {
            continue;
        }
        return Ok((kind, payload));
    }
}

async fn write_frame_async<W: AsyncWrite + Unpin>(
    writer: &mut W,
    kind: MessageKind,
    payload: &[u8],
) -> io::Result<()> {
    let frame = encode_frame(kind, payload)?;
    writer.write_all(&frame).await
}

/// 测试/调用方需要序列化请求载荷时的统一小助手。
pub(crate) fn serialize_request<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_protocol::{
        GitRequest, GitRequestOp, MAX_DATA_RESPONSE_BYTES, MAX_NOTE_RESPONSE_BYTES,
    };
    use crate::protocol::{decode_frame, encode_frame};
    use serde_json::{Value, json};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    fn read_frame_sync(stream: &mut TcpStream) -> io::Result<(MessageKind, Vec<u8>)> {
        let mut head = [0u8; 5];
        stream.read_exact(&mut head)?;
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if !(1..=MAX_FRAME).contains(&len) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bad frame length",
            ));
        }
        let mut full = vec![0u8; 4 + len];
        full[..5].copy_from_slice(&head);
        stream.read_exact(&mut full[5..])?;
        decode_frame(&full).map_err(io::Error::other)
    }

    fn write_frame_sync(
        stream: &mut TcpStream,
        kind: MessageKind,
        payload: &[u8],
    ) -> io::Result<()> {
        stream.write_all(&encode_frame(kind, payload)?)?;
        stream.flush()
    }

    fn listener() -> TcpListener {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        listener
    }

    fn accept_timeout(listener: &TcpListener, timeout: Duration) -> TcpStream {
        let deadline = Instant::now() + timeout;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    return stream;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        panic!("timed out waiting for client connection");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        }
    }

    fn accept_handshake(
        listener: &TcpListener,
        capabilities: &[&str],
    ) -> (TcpStream, HandshakeRequest) {
        let mut stream = accept_timeout(listener, Duration::from_secs(5));
        let (kind, payload) = read_frame_sync(&mut stream).unwrap();
        assert_eq!(kind, MessageKind::Hello);
        let hello: HandshakeRequest = serde_json::from_slice(&payload).unwrap();
        let ok = HandshakeOk {
            version: PROTOCOL_VERSION,
            capabilities: capabilities.iter().map(|c| c.to_string()).collect(),
            client_id: 1,
        };
        write_frame_sync(
            &mut stream,
            MessageKind::Welcome,
            &serde_json::to_vec(&ok).unwrap(),
        )
        .unwrap();
        (stream, hello)
    }

    fn reply_chunks(stream: &mut TcpStream, request_id: u64, chunks: &[String]) {
        let last = chunks.len().saturating_sub(1);
        for (seq, chunk) in chunks.iter().enumerate() {
            let payload = DataReplyChunk {
                request_id,
                seq: seq as u32,
                done: seq == last,
                error: None,
                chunk: chunk.clone(),
            };
            write_frame_sync(
                stream,
                MessageKind::GitReply,
                &serde_json::to_vec(&payload).unwrap(),
            )
            .unwrap();
        }
    }

    fn git_request_payload(path: &str) -> impl Fn(u64) -> Vec<u8> + Clone {
        let path = path.to_string();
        move |request_id| {
            serde_json::to_vec(&GitRequest {
                request_id,
                op: GitRequestOp::Status { path: path.clone() },
            })
            .unwrap()
        }
    }

    #[test]
    fn concurrent_requests_reuse_connection_match_out_of_order_and_reassemble() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) =
                accept_handshake(&listener, &[capabilities::GIT_V1, capabilities::NOTE_V1]);
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (kind, payload) = read_frame_sync(&mut stream).unwrap();
                assert_eq!(kind, MessageKind::GitRequest);
                requests.push(serde_json::from_slice::<GitRequest>(&payload).unwrap());
            }
            // 按收到顺序的反向回执：验证客户端按 request_id 多路匹配。
            for request in requests.iter().rev() {
                let path = match &request.op {
                    GitRequestOp::Status { path } => path.clone(),
                    other => panic!("unexpected op: {other:?}"),
                };
                let value = json!({ "path": path });
                let text = serde_json::to_string(&value).unwrap();
                let chunks = if text.len() > 3 {
                    vec![text[..3].to_string(), text[3..].to_string()]
                } else {
                    vec![text]
                };
                reply_chunks(&mut stream, request.request_id, &chunks);
            }
            let (kind, payload) = read_frame_sync(&mut stream).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            let request: GitRequest = serde_json::from_slice(&payload).unwrap();
            let text = serde_json::to_string(&json!({ "third": true })).unwrap();
            reply_chunks(&mut stream, request.request_id, &[text]);
        });

        let client = DataClient::from_addr(DaemonAddr::local(port, "tok"));
        let first_value: Value = std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                client
                    .request(
                        MessageKind::GitRequest,
                        Duration::from_secs(3),
                        MAX_DATA_RESPONSE_BYTES,
                        git_request_payload("/a"),
                    )
                    .unwrap()
            });
            let b = scope.spawn(|| {
                client
                    .request(
                        MessageKind::GitRequest,
                        Duration::from_secs(3),
                        MAX_DATA_RESPONSE_BYTES,
                        git_request_payload("/b"),
                    )
                    .unwrap()
            });
            let a: Value = a.join().unwrap();
            let b: Value = b.join().unwrap();
            assert_eq!(a["path"], json!("/a"));
            assert_eq!(b["path"], json!("/b"));
            a
        });
        assert_eq!(first_value["path"], json!("/a"));

        let third: Value = client
            .request(
                MessageKind::GitRequest,
                Duration::from_secs(3),
                MAX_DATA_RESPONSE_BYTES,
                git_request_payload("/c"),
            )
            .unwrap();
        assert_eq!(third, json!({ "third": true }));
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn timeout_and_disconnect_clear_connection_and_next_request_reconnects() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let server_connections = connections.clone();
        let server = std::thread::spawn(move || {
            let (mut stream1, _) = accept_handshake(&listener, &[capabilities::GIT_V1]);
            server_connections.fetch_add(1, Ordering::SeqCst);
            let (kind, _) = read_frame_sync(&mut stream1).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            // 等客户端超时并关闭连接（读超时避免卡死）。
            stream1
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0u8; 1];
            let _ = stream1.read(&mut byte);

            let (mut stream2, _) = accept_handshake(&listener, &[capabilities::GIT_V1]);
            server_connections.fetch_add(1, Ordering::SeqCst);
            let (kind, _) = read_frame_sync(&mut stream2).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            drop(stream2);

            let (mut stream3, _) = accept_handshake(&listener, &[capabilities::GIT_V1]);
            server_connections.fetch_add(1, Ordering::SeqCst);
            let (kind, payload) = read_frame_sync(&mut stream3).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            let request: GitRequest = serde_json::from_slice(&payload).unwrap();
            let text = serde_json::to_string(&json!("reconnected")).unwrap();
            reply_chunks(&mut stream3, request.request_id, &[text]);
        });

        let client = DataClient::from_addr(DaemonAddr::local(port, "tok"));
        let timeout = client
            .request::<Value>(
                MessageKind::GitRequest,
                Duration::from_millis(100),
                MAX_DATA_RESPONSE_BYTES,
                git_request_payload("/timeout"),
            )
            .unwrap_err();
        assert_eq!(timeout.code, "timeout");
        assert!(client.inner.conn.lock().unwrap().is_none());

        let disconnected = client
            .request::<Value>(
                MessageKind::GitRequest,
                Duration::from_secs(5),
                MAX_DATA_RESPONSE_BYTES,
                git_request_payload("/disconnect"),
            )
            .unwrap_err();
        assert_eq!(disconnected.code, "disconnected");
        assert!(client.inner.conn.lock().unwrap().is_none());

        let value: Value = client
            .request(
                MessageKind::GitRequest,
                Duration::from_secs(3),
                MAX_DATA_RESPONSE_BYTES,
                git_request_payload("/recovered"),
            )
            .unwrap();
        assert_eq!(value, json!("reconnected"));
        assert_eq!(
            connections.load(Ordering::SeqCst),
            3,
            "每次断线/超时后下一次请求懒重建连接"
        );
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn missing_capability_is_rejected_without_sending_request_frame() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = accept_handshake(&listener, &[]);
            stream
                .set_read_timeout(Some(Duration::from_millis(300)))
                .unwrap();
            let result = read_frame_sync(&mut stream);
            assert!(result.is_err(), "能力缺失时不得发出 Git/Note 请求帧");
        });
        let client = DataClient::from_addr(DaemonAddr::local(port, "tok"));
        for kind in [MessageKind::GitRequest, MessageKind::NoteRequest] {
            let error = client
                .request::<Value>(
                    kind,
                    Duration::from_secs(1),
                    MAX_DATA_RESPONSE_BYTES,
                    |request_id| serde_json::to_vec(&json!({ "request_id": request_id })).unwrap(),
                )
                .unwrap_err();
            assert_eq!(error.code, "capability_missing");
        }
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn chunk_reassembly_enforces_limit_then_connection_stays_usable() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = accept_handshake(&listener, &[capabilities::GIT_V1]);
            let (kind, payload) = read_frame_sync(&mut stream).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            let request: GitRequest = serde_json::from_slice(&payload).unwrap();
            reply_chunks(
                &mut stream,
                request.request_id,
                &["12345".to_string(), "67890".to_string()],
            );
            let (kind, payload) = read_frame_sync(&mut stream).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            let request: GitRequest = serde_json::from_slice(&payload).unwrap();
            reply_chunks(&mut stream, request.request_id, &["{}".to_string()]);
        });
        let client = DataClient::from_addr(DaemonAddr::local(port, "tok"));
        let error = client
            .request::<Value>(
                MessageKind::GitRequest,
                Duration::from_secs(2),
                8,
                git_request_payload("/too-large"),
            )
            .unwrap_err();
        assert_eq!(error.code, "too_large");
        let value: Value = client
            .request(
                MessageKind::GitRequest,
                Duration::from_secs(2),
                8,
                git_request_payload("/fits"),
            )
            .unwrap();
        assert_eq!(value, json!({}));
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn partial_chunk_buffer_is_discarded_after_timeout_before_reconnect() {
        let listener = listener();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream1, _) = accept_handshake(&listener, &[capabilities::GIT_V1]);
            let (kind, payload) = read_frame_sync(&mut stream1).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            let request: GitRequest = serde_json::from_slice(&payload).unwrap();
            let partial = DataReplyChunk {
                request_id: request.request_id,
                seq: 0,
                done: false,
                error: None,
                chunk: "partial".to_string(),
            };
            write_frame_sync(
                &mut stream1,
                MessageKind::GitReply,
                &serde_json::to_vec(&partial).unwrap(),
            )
            .unwrap();
            stream1
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0u8; 1];
            let _ = stream1.read(&mut byte);

            let (mut stream2, _) = accept_handshake(&listener, &[capabilities::GIT_V1]);
            let (kind, payload) = read_frame_sync(&mut stream2).unwrap();
            assert_eq!(kind, MessageKind::GitRequest);
            let request: GitRequest = serde_json::from_slice(&payload).unwrap();
            let text = serde_json::to_string(&json!("fresh")).unwrap();
            reply_chunks(&mut stream2, request.request_id, &[text]);
        });
        let client = DataClient::from_addr(DaemonAddr::local(port, "tok"));
        let timeout = client
            .request::<Value>(
                MessageKind::GitRequest,
                Duration::from_millis(150),
                MAX_DATA_RESPONSE_BYTES,
                git_request_payload("/partial-timeout"),
            )
            .unwrap_err();
        assert_eq!(timeout.code, "timeout");
        assert!(client.inner.conn.lock().unwrap().is_none());
        let value: Value = client
            .request(
                MessageKind::GitRequest,
                Duration::from_secs(3),
                MAX_DATA_RESPONSE_BYTES,
                git_request_payload("/after-reconnect"),
            )
            .unwrap();
        assert_eq!(value, json!("fresh"), "重连后不得残留旧分片");
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn request_limits_cover_git_and_note_classes() {
        assert_eq!(MAX_DATA_RESPONSE_BYTES, 64 * 1024 * 1024);
        assert_eq!(MAX_NOTE_RESPONSE_BYTES, 256 * 1024 * 1024);
    }
}
