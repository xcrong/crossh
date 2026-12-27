//! 笔记数据后端：本地包装 `NoteStore`，远端走 `DataClient`（保留稳定错误码）。

use std::sync::Arc;

use serde::de::DeserializeOwned;

use crossh_note::{MAX_CONTENT_BYTES, Note, NoteStore};

use crate::data::client::{DataClient, DataError, NOTE_TIMEOUT, serialize_request};
use crate::data_protocol::{NoteOpenStatus, NoteRequest, NoteRequestOp};
use crate::protocol::MessageKind;
use crate::remote::RemoteBinding;

/// 测试/视觉夹具用传输层：直接接收解码后的操作并返回 JSON 结果或 `DataError`。
#[cfg(any(test, feature = "test-support"))]
pub trait NoteTransport: Send + Sync {
    fn execute(&self, op: &NoteRequestOp) -> Result<serde_json::Value, DataError>;
}

/// 笔记客户端：`Clone` 只克隆内部 `Arc`。
#[derive(Clone)]
pub struct NoteBackend {
    inner: Arc<NoteBackendInner>,
}

enum NoteBackendInner {
    Local {
        store: Arc<NoteStore>,
        recovered_from: Option<String>,
    },
    Remote {
        client: Arc<DataClient>,
    },
    #[cfg(any(test, feature = "test-support"))]
    Test {
        transport: Arc<dyn NoteTransport>,
    },
}

impl NoteBackend {
    /// 包装已打开的本地库（`recovered_from` 从打开结果捕获）。
    pub fn local(store: NoteStore) -> Self {
        Self::local_shared(Arc::new(store))
    }

    /// 包装共享本地库（测试需要同时持有底层 `NoteStore` 断言时使用）。
    pub fn local_shared(store: Arc<NoteStore>) -> Self {
        let recovered_from = store
            .recovered_from
            .as_ref()
            .map(|path| path.display().to_string());
        Self {
            inner: Arc::new(NoteBackendInner::Local {
                store,
                recovered_from,
            }),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_test_transport(transport: Arc<dyn NoteTransport>) -> Self {
        Self {
            inner: Arc::new(NoteBackendInner::Test { transport }),
        }
    }

    pub fn remote(binding: &RemoteBinding) -> Self {
        Self::from_client(Arc::new(DataClient::new(binding)))
    }

    pub fn from_client(client: Arc<DataClient>) -> Self {
        Self {
            inner: Arc::new(NoteBackendInner::Remote { client }),
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(*self.inner, NoteBackendInner::Local { .. })
    }

    pub fn local_store(&self) -> Option<&NoteStore> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => Some(store.as_ref()),
            _ => None,
        }
    }

    pub fn local_store_arc(&self) -> Option<Arc<NoteStore>> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => Some(store.clone()),
            _ => None,
        }
    }

    fn remote_request<T: DeserializeOwned>(&self, op: NoteRequestOp) -> Result<T, String> {
        match &*self.inner {
            NoteBackendInner::Remote { client } => {
                let max_bytes = op.max_response_bytes();
                let request_op = op;
                client
                    .request(
                        MessageKind::NoteRequest,
                        NOTE_TIMEOUT,
                        max_bytes,
                        move |request_id| {
                            serialize_request(&NoteRequest {
                                request_id,
                                op: request_op.clone(),
                            })
                        },
                    )
                    .map_err(map_note_error)
            }
            #[cfg(any(test, feature = "test-support"))]
            NoteBackendInner::Test { transport } => {
                let value = transport.execute(&op).map_err(map_note_error)?;
                serde_json::from_value(value)
                    .map_err(|error| format!("invalid test note reply: {error}"))
            }
            NoteBackendInner::Local { .. } => {
                Err("remote note backend without a data client".to_string())
            }
        }
    }

    /// 触发（远端）懒打开并返回洗库后的备份路径提示。
    pub fn open(&self) -> Result<NoteOpenStatus, String> {
        match &*self.inner {
            NoteBackendInner::Local { recovered_from, .. } => Ok(NoteOpenStatus {
                recovered_from: recovered_from.clone(),
            }),
            _ => self.remote_request(NoteRequestOp::Open),
        }
    }

    pub fn list(&self) -> Result<Vec<Note>, String> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.list(),
            _ => self.remote_request::<Vec<Note>>(NoteRequestOp::List),
        }
    }

    pub fn search(&self, query: &str) -> Result<Vec<Note>, String> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.search(query),
            _ => self.remote_request(NoteRequestOp::Search {
                query: query.to_string(),
            }),
        }
    }

    pub fn create(&self, content: &str, op_id: Option<&str>) -> Result<Note, String> {
        // 在封帧前返回稳定错误码：超长正文若进入 JSON 帧可能超过 MAX_FRAME，
        // 导致共享 DataClient 连接被断开并丢失 content_too_large 语义。
        if content.len() > MAX_CONTENT_BYTES {
            return Err("content_too_large".to_string());
        }
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.create(content),
            _ => self.remote_request(NoteRequestOp::Create {
                content: content.to_string(),
                op_id: op_id.map(str::to_string),
            }),
        }
    }

    pub fn update(&self, id: i64, content: &str, op_id: Option<&str>) -> Result<Note, String> {
        if content.len() > MAX_CONTENT_BYTES {
            return Err("content_too_large".to_string());
        }
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.update(id, content),
            _ => self.remote_request(NoteRequestOp::Update {
                id,
                content: content.to_string(),
                op_id: op_id.map(str::to_string),
            }),
        }
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<(), String> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.set_pinned(id, pinned),
            _ => self.remote_request(NoteRequestOp::SetPinned { id, pinned }),
        }
    }

    pub fn delete(&self, id: i64) -> Result<(), String> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.delete(id),
            _ => self.remote_request(NoteRequestOp::Delete { id }),
        }
    }

    pub fn restore(&self, id: i64) -> Result<(), String> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.restore(id),
            _ => self.remote_request(NoteRequestOp::Restore { id }),
        }
    }

    pub fn purge_deleted(&self, older_than_secs: i64) -> Result<usize, String> {
        match &*self.inner {
            NoteBackendInner::Local { store, .. } => store.purge_deleted(older_than_secs),
            _ => self.remote_request(NoteRequestOp::Purge { older_than_secs }),
        }
    }
}

/// 稳定码原样透传（供 UI 既有分支），其余错误回落到可展示文案。
fn map_note_error(error: DataError) -> String {
    match error.code.as_str() {
        "empty_content" | "content_too_large" | "not_found" => error.code,
        _ => error.message,
    }
}
