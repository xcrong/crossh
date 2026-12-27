//! daemon 侧 Git / 笔记结构化 RPC 处理。
//!
//! - 认证 + 能力门控在 `serve::handle_conn` 完成；这里只处理已协商连接。
//! - Git 读查询并发、写操作由 daemon 级 `tokio::sync::Mutex` 串行（取锁有界 30s，
//!   返回独立 `busy`）；owned guard 移入 blocking 闭包，客户端断线不取消已开始操作。
//! - 笔记以 daemon 配置根的 `note.db` 为权威源，`NoteStore` 单飞懒打开（失败不缓存）；
//!   写请求由 daemon 写锁串行；`op_id` 内存 LRU 去重（只用于同一 daemon 进程内断线重试）。
//! - 所有错误载荷固定文案，不泄露令牌、仓库数据或笔记正文。

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{Mutex, Semaphore};

use crossh_core::git::{self, GitError};
use crossh_core::git_branch::list_branches;
use crossh_core::git_history::{list_history, show_commit, show_commit_file};
use crossh_core::git_remote::list_remotes;
use crossh_core::git_stash::list_stashes;
use crossh_core::git_status as git_status_mod;
use crossh_core::git_worktree::{is_worktree_directory, is_worktree_dirty, list_worktrees};
use crossh_note::NoteStore;

use crate::data::git::run_git_operation;
use crate::data_protocol::{
    DataErrorPayload, DataReplyChunk, GitRequest, GitRequestOp, MAX_DATA_RESPONSE_BYTES,
    NoteOpenStatus, NoteRequest, NoteRequestOp, REPLY_CHUNK_BYTES, split_reply_chunks,
    validate_git_request_op, validate_remote_path,
};
use crate::protocol::MessageKind;
use crate::serve::{ConnWriter, err_payload, send_frame};

/// daemon 全局 Git 写锁等待上限。
const GIT_WRITE_LOCK_WAIT: Duration = Duration::from_secs(30);
/// 每连接在途数据请求上限。
pub(crate) const MAX_INFLIGHT_DATA_REQUESTS: usize = 8;
/// `op_id` 幂等缓存条数上限（内存 LRU；daemon 重启丢失）。
const OP_CACHE_LIMIT: usize = 256;
/// `op_id` 单个标识长度上限。
const MAX_OP_ID_BYTES: usize = 256;
/// `op_id` 缓存保存结果的总字节上限（超过后按 LRU 淘汰，避免长 op_id/长内容撑爆 daemon）。
const OP_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;

/// daemon 级数据服务：Git 写锁 + 笔记库生命周期与写串行。
pub(crate) struct DataService {
    git_write_lock: Arc<Mutex<()>>,
    note: Arc<NoteService>,
    git_write_lock_wait: Duration,
}

impl DataService {
    pub fn new() -> Self {
        Self {
            git_write_lock: Arc::new(Mutex::new(())),
            note: Arc::new(NoteService::new()),
            git_write_lock_wait: GIT_WRITE_LOCK_WAIT,
        }
    }
}

struct NoteService {
    store: Mutex<Option<Arc<NoteStore>>>,
    write_lock: Arc<Mutex<()>>,
    op_cache: std::sync::Mutex<OpCache>,
    #[cfg(test)]
    store_path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum OpKind {
    Create,
    Update,
}

/// 幂等键按操作类型隔离：同一 `op_id` 的 Create/Update 不能互相回放。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct OpCacheKey {
    kind: OpKind,
    op_id: String,
}

impl OpCacheKey {
    fn new(kind: OpKind, op_id: impl Into<String>) -> Self {
        Self {
            kind,
            op_id: op_id.into(),
        }
    }
}

#[derive(Default)]
struct OpCache {
    entries: HashMap<OpCacheKey, Vec<u8>>,
    order: VecDeque<OpCacheKey>,
    total_bytes: usize,
}

impl OpCache {
    fn get(&mut self, key: &OpCacheKey) -> Option<Vec<u8>> {
        let value = self.entries.get(key).cloned()?;
        if let Some(index) = self.order.iter().position(|candidate| candidate == key)
            && let Some(moved) = self.order.remove(index)
        {
            self.order.push_back(moved);
        }
        Some(value)
    }

    fn put(&mut self, key: OpCacheKey, value: Vec<u8>) {
        let value_len = value.len();
        if let Some(previous) = self.entries.insert(key.clone(), value) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.len());
            if let Some(index) = self.order.iter().position(|candidate| *candidate == key)
                && let Some(moved) = self.order.remove(index)
            {
                self.order.push_back(moved);
            }
        } else {
            self.order.push_back(key);
        }
        self.total_bytes = self.total_bytes.saturating_add(value_len);
        while self.order.len() > OP_CACHE_LIMIT || self.total_bytes > OP_CACHE_MAX_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
            }
        }
    }
}

impl NoteService {
    fn new() -> Self {
        Self {
            store: Mutex::new(None),
            write_lock: Arc::new(Mutex::new(())),
            op_cache: std::sync::Mutex::new(OpCache::default()),
            #[cfg(test)]
            store_path: None,
        }
    }

    #[cfg(test)]
    fn with_path(path: PathBuf) -> Self {
        Self {
            store_path: Some(path),
            ..Self::new()
        }
    }

    /// 单飞懒打开：失败不缓存，下次请求重试。
    async fn store(&self) -> Result<Arc<NoteStore>, DataErrorPayload> {
        let mut guard = self.store.lock().await;
        if let Some(store) = guard.as_ref() {
            return Ok(store.clone());
        }
        #[cfg(test)]
        let store_path = self.store_path.clone();
        let opened = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(path) = store_path {
                return NoteStore::open(path);
            }
            NoteStore::open_default()
        })
        .await
        .map_err(|error| DataErrorPayload::new("internal", format!("note open task: {error}")))?;
        match opened {
            Ok(store) => {
                let store = Arc::new(store);
                *guard = Some(store.clone());
                Ok(store)
            }
            Err(error) => Err(DataErrorPayload::new(error.clone(), error)),
        }
    }

    async fn execute(self: &Arc<Self>, op: &NoteRequestOp) -> Result<Vec<u8>, DataErrorPayload> {
        let store = self.store().await?;
        let this = self.clone();
        let op = op.clone();
        if op.is_write() {
            let guard = self.write_lock.clone().lock_owned().await;
            tokio::task::spawn_blocking(move || {
                let _guard = guard;
                this.execute_with_store(&store, &op)
            })
            .await
            .map_err(|error| DataErrorPayload::new("internal", format!("note task: {error}")))?
        } else {
            tokio::task::spawn_blocking(move || this.execute_with_store(&store, &op))
                .await
                .map_err(|error| DataErrorPayload::new("internal", format!("note task: {error}")))?
        }
    }

    fn execute_with_store(
        &self,
        store: &NoteStore,
        op: &NoteRequestOp,
    ) -> Result<Vec<u8>, DataErrorPayload> {
        match op {
            NoteRequestOp::Open => encode(&NoteOpenStatus {
                recovered_from: store
                    .recovered_from
                    .as_ref()
                    .map(|path| path.display().to_string()),
            }),
            NoteRequestOp::List => encode(&note_result(store.list())?),
            NoteRequestOp::Search { query } => encode(&note_result(store.search(query))?),
            NoteRequestOp::Create { content, op_id } => {
                self.cached_or_run(OpKind::Create, op_id.as_deref(), || {
                    let note = note_result(store.create(content))?;
                    encode(&note)
                })
            }
            NoteRequestOp::Update { id, content, op_id } => {
                self.cached_or_run(OpKind::Update, op_id.as_deref(), || {
                    let note = note_result(store.update(*id, content))?;
                    encode(&note)
                })
            }
            NoteRequestOp::SetPinned { id, pinned } => {
                note_result(store.set_pinned(*id, *pinned))?;
                encode(&())
            }
            NoteRequestOp::Delete { id } => {
                note_result(store.delete(*id))?;
                encode(&())
            }
            NoteRequestOp::Restore { id } => {
                note_result(store.restore(*id))?;
                encode(&())
            }
            NoteRequestOp::Purge { older_than_secs } => {
                encode(&note_result(store.purge_deleted(*older_than_secs))?)
            }
        }
    }

    fn cached_or_run(
        &self,
        kind: OpKind,
        op_id: Option<&str>,
        run: impl FnOnce() -> Result<Vec<u8>, DataErrorPayload>,
    ) -> Result<Vec<u8>, DataErrorPayload> {
        let key = match op_id {
            None => None,
            Some(op_id) => {
                if op_id.is_empty() || op_id.len() > MAX_OP_ID_BYTES {
                    return Err(DataErrorPayload::new("bad_request", "invalid op_id"));
                }
                Some(OpCacheKey::new(kind, op_id))
            }
        };
        if let Some(key) = &key
            && let Ok(mut cache) = self.op_cache.lock()
            && let Some(cached) = cache.get(key)
        {
            return Ok(cached);
        }
        let bytes = run()?;
        if let Some(key) = key
            && let Ok(mut cache) = self.op_cache.lock()
        {
            cache.put(key, bytes.clone());
        }
        Ok(bytes)
    }
}

fn note_result<T>(result: Result<T, String>) -> Result<T, DataErrorPayload> {
    result.map_err(|error| DataErrorPayload::new(error.clone(), error))
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, DataErrorPayload> {
    serde_json::to_vec(value).map_err(|error| DataErrorPayload::new("internal", error.to_string()))
}

fn git_error(error: GitError) -> DataErrorPayload {
    DataErrorPayload::new("git_error", error.to_string())
}

impl DataService {
    async fn git_request(&self, request: &GitRequest) -> Result<Vec<u8>, DataErrorPayload> {
        let op = &request.op;
        let path = crate::data::git::request_path(op);
        if let Err(reason) = validate_remote_path(path) {
            return Err(DataErrorPayload::new("bad_request", reason));
        }
        if let Err(reason) = validate_git_request_op(op) {
            return Err(DataErrorPayload::new("bad_request", reason));
        }
        if op.is_write() {
            let lock = self.git_write_lock.clone();
            let guard =
                match tokio::time::timeout(self.git_write_lock_wait, lock.lock_owned()).await {
                    Ok(guard) => guard,
                    Err(_) => {
                        return Err(DataErrorPayload::new(
                            "busy",
                            "another git write operation is still running",
                        ));
                    }
                };
            let op = op.clone();
            tokio::task::spawn_blocking(move || {
                let _guard = guard;
                execute_git(&op)
            })
            .await
            .map_err(|error| DataErrorPayload::new("internal", format!("git task: {error}")))?
        } else {
            let op = op.clone();
            tokio::task::spawn_blocking(move || execute_git(&op))
                .await
                .map_err(|error| DataErrorPayload::new("internal", format!("git task: {error}")))?
        }
    }

    async fn note_request(&self, request: &NoteRequest) -> Result<Vec<u8>, DataErrorPayload> {
        self.note.execute(&request.op).await
    }
}

fn execute_git(op: &GitRequestOp) -> Result<Vec<u8>, DataErrorPayload> {
    match op {
        GitRequestOp::Status { path } => encode(&git_status_mod::inspect(Path::new(path))),
        GitRequestOp::ScanChanges { path } => {
            encode(&git::scan_changes(Path::new(path)).map_err(git_error)?)
        }
        GitRequestOp::Diff {
            path,
            entry,
            staged,
        } => encode(&git::diff(Path::new(path), entry, *staged).map_err(git_error)?),
        GitRequestOp::ListHistory { path, limit } => {
            encode(&list_history(Path::new(path), *limit).map_err(git_error)?)
        }
        GitRequestOp::ShowCommit { path, id } => {
            encode(&show_commit(Path::new(path), id).map_err(git_error)?)
        }
        GitRequestOp::ShowCommitFile {
            path,
            id,
            file_path,
            old_path,
        } => encode(
            &show_commit_file(Path::new(path), id, file_path, old_path.as_deref())
                .map_err(git_error)?,
        ),
        GitRequestOp::ListBranches { path } => {
            encode(&list_branches(Path::new(path)).map_err(git_error)?)
        }
        GitRequestOp::ListStashes { path } => {
            encode(&list_stashes(Path::new(path)).map_err(git_error)?)
        }
        GitRequestOp::ListRemotes { path } => {
            encode(&list_remotes(Path::new(path)).map_err(git_error)?)
        }
        GitRequestOp::ListWorktrees { path } => {
            encode(&list_worktrees(Path::new(path)).map_err(git_error)?)
        }
        GitRequestOp::WorktreeDirty { path } => {
            encode(&is_worktree_dirty(Path::new(path)).map_err(git_error)?)
        }
        GitRequestOp::WorktreeExists { path } => encode(&is_worktree_directory(Path::new(path))),
        GitRequestOp::RunOperation { path, operation } => {
            run_git_operation(path, operation).map_err(git_error)?;
            encode(&())
        }
    }
}

/// 处理一条 `GitRequest` 帧：能力门控 / 畸形帧回固定错误（保持连接），
/// 合法请求在独立任务中执行并分片回执。
pub(crate) async fn handle_git_frame(
    writer: &Arc<Mutex<ConnWriter>>,
    data: &Arc<DataService>,
    payload: &[u8],
    enabled: bool,
    slots: &Arc<Semaphore>,
) -> io::Result<()> {
    if !enabled {
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload("capability_required", "git-v1 capability not negotiated"),
        )
        .await;
    }
    let request: GitRequest = match serde_json::from_slice(payload) {
        Ok(request) => request,
        Err(_) => {
            return send_frame(
                writer,
                MessageKind::Error,
                &err_payload("bad_request", "malformed git request"),
            )
            .await;
        }
    };
    let Ok(permit) = slots.clone().try_acquire_owned() else {
        return send_data_reply(
            writer,
            MessageKind::GitReply,
            request.request_id,
            Err(DataErrorPayload::new("busy", "too many in-flight requests")),
            MAX_DATA_RESPONSE_BYTES,
        )
        .await;
    };
    let writer = writer.clone();
    let data = data.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let result = data.git_request(&request).await;
        let _ = send_data_reply(
            &writer,
            MessageKind::GitReply,
            request.request_id,
            result,
            MAX_DATA_RESPONSE_BYTES,
        )
        .await;
    });
    Ok(())
}

/// 处理一条 `NoteRequest` 帧（同 Git 的门控与分片语义）。
pub(crate) async fn handle_note_frame(
    writer: &Arc<Mutex<ConnWriter>>,
    data: &Arc<DataService>,
    payload: &[u8],
    enabled: bool,
    slots: &Arc<Semaphore>,
) -> io::Result<()> {
    if !enabled {
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload("capability_required", "note-v1 capability not negotiated"),
        )
        .await;
    }
    let request: NoteRequest = match serde_json::from_slice(payload) {
        Ok(request) => request,
        Err(_) => {
            return send_frame(
                writer,
                MessageKind::Error,
                &err_payload("bad_request", "malformed note request"),
            )
            .await;
        }
    };
    let max_bytes = request.op.max_response_bytes();
    let Ok(permit) = slots.clone().try_acquire_owned() else {
        return send_data_reply(
            writer,
            MessageKind::NoteReply,
            request.request_id,
            Err(DataErrorPayload::new("busy", "too many in-flight requests")),
            max_bytes,
        )
        .await;
    };
    let writer = writer.clone();
    let data = data.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let result = data.note_request(&request).await;
        let _ = send_data_reply(
            &writer,
            MessageKind::NoteReply,
            request.request_id,
            result,
            max_bytes,
        )
        .await;
    });
    Ok(())
}

// ponytail: 响应大小上限在完整序列化/分片后才检查；极端多笔记 list/search 仍可能先物化
// 完整 JSON。升级路径是 SQLite 流式分页/增量编码，本期受 256 MiB 上限与笔记内容 1 MiB
// 上限约束。
async fn send_data_reply(
    writer: &Arc<Mutex<ConnWriter>>,
    kind: MessageKind,
    request_id: u64,
    result: Result<Vec<u8>, DataErrorPayload>,
    max_bytes: usize,
) -> io::Result<()> {
    let text = match result {
        Ok(bytes) if bytes.len() > max_bytes => Err(DataErrorPayload::new(
            "too_large",
            format!("response exceeds {max_bytes} bytes"),
        )),
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|_| DataErrorPayload::new("internal", "response is not utf-8")),
        Err(error) => Err(error),
    };
    match text {
        Err(error) => {
            let chunk = DataReplyChunk {
                request_id,
                seq: 0,
                done: true,
                error: Some(error),
                chunk: String::new(),
            };
            let body = serde_json::to_vec(&chunk).unwrap_or_default();
            send_frame(writer, kind, &body).await
        }
        Ok(text) => {
            let chunks = split_reply_chunks(&text, REPLY_CHUNK_BYTES);
            let total = chunks.len();
            for (index, chunk) in chunks.into_iter().enumerate() {
                let frame = DataReplyChunk {
                    request_id,
                    seq: index as u32,
                    done: index + 1 == total,
                    error: None,
                    chunk,
                };
                let body = serde_json::to_vec(&frame).unwrap_or_default();
                send_frame(writer, kind, &body).await?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_protocol::{GitOperation, NoteOpenStatus};
    use crate::protocol::{MessageKind, decode_frame};
    use crate::remote::ServerStream;
    use crossh_note::Note;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "crossh-serve-data-{tag}-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_request(path: &str) -> GitRequest {
        GitRequest {
            request_id: 1,
            op: GitRequestOp::RunOperation {
                path: path.to_string(),
                operation: GitOperation::WorktreePrune,
            },
        }
    }

    #[tokio::test]
    async fn git_write_lock_wait_is_bounded_and_returns_busy() {
        let service = DataService {
            git_write_lock_wait: Duration::from_millis(20),
            ..DataService::new()
        };
        let _guard = service.git_write_lock.lock().await;
        let error = service
            .git_request(&write_request("/crossh/locked-repo"))
            .await
            .unwrap_err();
        assert_eq!(error.code, "busy");
    }

    #[tokio::test]
    async fn git_write_request_waits_for_daemon_lock_then_runs() {
        let service = Arc::new(DataService::new());
        let guard = service.git_write_lock.clone().lock_owned().await;
        let task_service = service.clone();
        let mut task = tokio::spawn(async move {
            task_service
                .git_request(&write_request("/crossh-missing-write-lock-repo"))
                .await
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut task)
                .await
                .is_err(),
            "写请求必须等 daemon 级写锁释放后才执行"
        );
        drop(guard);
        let result = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result.is_err(), "缺失仓库的 prune 应返回 git_error");
    }

    async fn test_writer_pair() -> (Arc<Mutex<crate::serve::ConnWriter>>, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (accepted, connected) = tokio::join!(listener.accept(), TcpStream::connect(addr));
        let (server_sock, _) = accepted.unwrap();
        let client = connected.unwrap();
        let (_, write_half) = tokio::io::split(ServerStream::Plain(server_sock));
        (Arc::new(Mutex::new(write_half)), client)
    }

    async fn read_test_frame(stream: &mut TcpStream) -> (MessageKind, Vec<u8>) {
        let mut head = [0u8; 5];
        stream.read_exact(&mut head).await.unwrap();
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let mut full = vec![0u8; 4 + len];
        full[..5].copy_from_slice(&head);
        stream.read_exact(&mut full[5..]).await.unwrap();
        decode_frame(&full).unwrap()
    }

    #[tokio::test]
    async fn per_connection_inflight_limit_returns_busy_reply() {
        let data = Arc::new(DataService::new());
        let slots = Arc::new(Semaphore::new(1));
        let _held = slots.clone().try_acquire_owned().unwrap();
        let (writer, mut client) = test_writer_pair().await;
        let payload = serde_json::to_vec(&GitRequest {
            request_id: 7,
            op: GitRequestOp::Status {
                path: "/crossh/inflight".into(),
            },
        })
        .unwrap();
        handle_git_frame(&writer, &data, &payload, true, &slots)
            .await
            .unwrap();
        let (kind, payload) = read_test_frame(&mut client).await;
        assert_eq!(kind, MessageKind::GitReply);
        let chunk: DataReplyChunk = serde_json::from_slice(&payload).unwrap();
        assert_eq!(chunk.request_id, 7);
        assert!(chunk.done);
        assert_eq!(chunk.error.unwrap().code, "busy");
    }

    #[tokio::test]
    async fn replies_are_chunked_and_oversize_is_flagged() {
        let (writer, mut client) = test_writer_pair().await;
        send_data_reply(&writer, MessageKind::GitReply, 11, Ok(b"12345".to_vec()), 4)
            .await
            .unwrap();
        let (kind, payload) = read_test_frame(&mut client).await;
        assert_eq!(kind, MessageKind::GitReply);
        let chunk: DataReplyChunk = serde_json::from_slice(&payload).unwrap();
        assert_eq!(chunk.request_id, 11);
        assert!(chunk.done);
        assert_eq!(chunk.error.unwrap().code, "too_large");

        let text = serde_json::to_string(&"a".repeat(crate::data_protocol::REPLY_CHUNK_BYTES + 32))
            .unwrap();
        send_data_reply(
            &writer,
            MessageKind::GitReply,
            12,
            Ok(text.clone().into_bytes()),
            MAX_DATA_RESPONSE_BYTES,
        )
        .await
        .unwrap();
        let mut chunks = Vec::new();
        loop {
            let (kind, payload) = read_test_frame(&mut client).await;
            assert_eq!(kind, MessageKind::GitReply);
            let chunk: DataReplyChunk = serde_json::from_slice(&payload).unwrap();
            assert_eq!(chunk.request_id, 12);
            assert_eq!(chunk.error, None);
            assert_eq!(chunk.seq, chunks.len() as u32);
            let done = chunk.done;
            chunks.push(chunk.chunk);
            if done {
                break;
            }
        }
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks.concat(), text);
    }

    #[tokio::test]
    async fn note_open_failure_is_not_cached() {
        let temp = TempDir::new("open-fail");
        let db = temp.path().join("note.db");
        std::fs::create_dir(&db).unwrap();
        let service = Arc::new(NoteService::with_path(db.clone()));
        let error = service.execute(&NoteRequestOp::Open).await.unwrap_err();
        assert!(error.message.contains("note.db"));
        std::fs::remove_dir(&db).unwrap();
        let bytes = service.execute(&NoteRequestOp::Open).await.unwrap();
        let status: NoteOpenStatus = serde_json::from_slice(&bytes).unwrap();
        assert!(status.recovered_from.is_none());
    }

    #[tokio::test]
    async fn note_store_single_flight_open_reports_same_recovered_backup() {
        let temp = TempDir::new("recover");
        let db = temp.path().join("note.db");
        std::fs::write(&db, b"not a sqlite database").unwrap();
        let service = Arc::new(NoteService::with_path(db.clone()));
        let (first, second) = tokio::join!(
            service.execute(&NoteRequestOp::Open),
            service.execute(&NoteRequestOp::Open),
        );
        let first: NoteOpenStatus = serde_json::from_slice(&first.unwrap()).unwrap();
        let second: NoteOpenStatus = serde_json::from_slice(&second.unwrap()).unwrap();
        assert_eq!(first, second);
        let backup = first.recovered_from.expect("应报告洗库备份路径");
        assert!(Path::new(&backup).is_file());
        assert!(db.is_file());
    }

    #[tokio::test]
    async fn note_op_id_dedupes_within_process_and_restart_creates_again() {
        let temp = TempDir::new("opcache");
        let db = temp.path().join("note.db");
        let service = Arc::new(NoteService::with_path(db.clone()));
        let create = NoteRequestOp::Create {
            content: "hello".to_string(),
            op_id: Some("op-1".to_string()),
        };
        let first: Note = serde_json::from_slice(&service.execute(&create).await.unwrap()).unwrap();
        let second: Note =
            serde_json::from_slice(&service.execute(&create).await.unwrap()).unwrap();
        assert_eq!(first.id, second.id);
        let listed: Vec<Note> =
            serde_json::from_slice(&service.execute(&NoteRequestOp::List).await.unwrap()).unwrap();
        assert_eq!(listed.len(), 1);

        service
            .execute(&NoteRequestOp::Delete { id: first.id })
            .await
            .unwrap();
        let purged: usize = serde_json::from_slice(
            &service
                .execute(&NoteRequestOp::Purge { older_than_secs: 0 })
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(purged, 1);

        let restarted = Arc::new(NoteService::with_path(db));
        let third: Note =
            serde_json::from_slice(&restarted.execute(&create).await.unwrap()).unwrap();
        assert_ne!(third.id, first.id, "daemon 重启后 op_id 缓存丢失");
        let listed: Vec<Note> =
            serde_json::from_slice(&restarted.execute(&NoteRequestOp::List).await.unwrap())
                .unwrap();
        assert_eq!(listed.len(), 1, "旧行已 purge，仅保留重试新建的一条");
    }

    #[tokio::test]
    async fn note_op_id_cache_scopes_kind_and_rejects_invalid_ids() {
        let temp = TempDir::new("opscope");
        let service = Arc::new(NoteService::with_path(temp.path().join("note.db")));
        let created: Note = serde_json::from_slice(
            &service
                .execute(&NoteRequestOp::Create {
                    content: "first".to_string(),
                    op_id: Some("same".to_string()),
                })
                .await
                .unwrap(),
        )
        .unwrap();
        let updated: Note = serde_json::from_slice(
            &service
                .execute(&NoteRequestOp::Update {
                    id: created.id,
                    content: "second".to_string(),
                    op_id: Some("same".to_string()),
                })
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            updated.content, "second",
            "同一 op_id 的 Update 不得回放 Create 缓存"
        );
        let retried: Note = serde_json::from_slice(
            &service
                .execute(&NoteRequestOp::Update {
                    id: created.id,
                    content: "second".to_string(),
                    op_id: Some("same".to_string()),
                })
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(retried.content, "second");

        let oversized = service
            .execute(&NoteRequestOp::Create {
                content: "x".to_string(),
                op_id: Some("x".repeat(MAX_OP_ID_BYTES + 1)),
            })
            .await
            .unwrap_err();
        assert_eq!(oversized.code, "bad_request");
        let empty = service
            .execute(&NoteRequestOp::Create {
                content: "x".to_string(),
                op_id: Some(String::new()),
            })
            .await
            .unwrap_err();
        assert_eq!(empty.code, "bad_request");
        let listed: Vec<Note> =
            serde_json::from_slice(&service.execute(&NoteRequestOp::List).await.unwrap()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].content, "second");
    }

    #[test]
    fn op_cache_bounds_entries_bytes_and_scopes_kind() {
        let key = |kind, id: &str| OpCacheKey::new(kind, id);
        let mut cache = OpCache::default();
        for index in 0..OP_CACHE_LIMIT + 4 {
            cache.put(key(OpKind::Create, &format!("id-{index}")), vec![1, 2, 3]);
        }
        assert_eq!(cache.entries.len(), OP_CACHE_LIMIT);
        assert_eq!(cache.order.len(), OP_CACHE_LIMIT);
        assert_eq!(cache.total_bytes, OP_CACHE_LIMIT * 3);

        let mut cache = OpCache::default();
        let half = OP_CACHE_MAX_BYTES / 2 + 1;
        cache.put(key(OpKind::Create, "big-a"), vec![0; half]);
        cache.put(key(OpKind::Create, "big-b"), vec![0; half]);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.total_bytes, half);
        assert!(!cache.entries.contains_key(&key(OpKind::Create, "big-a")));
        assert!(cache.entries.contains_key(&key(OpKind::Create, "big-b")));

        let mut cache = OpCache::default();
        cache.put(key(OpKind::Create, "same"), vec![1]);
        cache.put(key(OpKind::Update, "same"), vec![2]);
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(
            cache.get(&key(OpKind::Create, "same")),
            Some(vec![1]),
            "Create 与 Update 的同名 op_id 必须隔离"
        );
        assert_eq!(cache.get(&key(OpKind::Update, "same")), Some(vec![2]));
    }
}
