//! 远端 / 本地统一数据源：`DataTarget` 身份、阻塞式 `DataClient`、Git / 笔记后端。
//!
//! 本模块零 `gpui` 依赖；`GitBackend` / `NoteBackend` 的本地实现保持现有
//! `crossh-core` / `crossh-note` 语义，远端实现走 `DataClient` 的结构化分片 RPC。

mod client;
pub(crate) mod git;
mod note;

pub use crate::data_protocol::NoteOpenStatus as NoteOpenInfo;
pub use client::{DataClient, DataError, GIT_READ_TIMEOUT, GIT_WRITE_TIMEOUT, NOTE_TIMEOUT};
pub use git::GitBackend;
#[cfg(any(test, feature = "test-support"))]
pub use git::GitTransport;
pub use note::NoteBackend;
#[cfg(any(test, feature = "test-support"))]
pub use note::NoteTransport;

use serde::{Deserialize, Serialize};

use crate::remote::RemoteBinding;

/// 数据目标身份：本地或具体远端绑定（绑定名 + 证书指纹）。
///
/// 仅按路径或仅按绑定名都无法区分本机 / 远端、两个远端或同名重配前后的目标。
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DataTarget {
    Local,
    Remote { name: String, fingerprint: String },
}

impl std::fmt::Debug for DataTarget {
    /// 手写脱敏：只显示绑定名，证书指纹统一隐藏。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local => f.write_str("Local"),
            Self::Remote { name, .. } => f
                .debug_struct("Remote")
                .field("name", name)
                .field("fingerprint", &"<redacted>")
                .finish(),
        }
    }
}

impl DataTarget {
    pub fn from_binding(binding: &RemoteBinding) -> Self {
        Self::Remote {
            name: binding.name.clone(),
            fingerprint: binding.fingerprint.clone(),
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn remote_name(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Remote { name, .. } => Some(name),
        }
    }

    /// 单实例端口文件派生键：远端为 `name:fingerprint`，本地为 `None`（沿用 `git.port` / `note.port`）。
    pub fn port_key(&self) -> Option<String> {
        match self {
            Self::Local => None,
            Self::Remote { name, fingerprint } => Some(format!("{name}:{fingerprint}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(name: &str, fingerprint: &str) -> RemoteBinding {
        RemoteBinding {
            name: name.to_string(),
            host: "127.0.0.1".to_string(),
            port: 42731,
            fingerprint: fingerprint.to_string(),
            token: "t".repeat(64),
        }
    }

    #[test]
    fn target_identity_includes_name_and_fingerprint() {
        let a = DataTarget::from_binding(&binding("mac", &"a".repeat(64)));
        let b = DataTarget::from_binding(&binding("mac", &"b".repeat(64)));
        assert_ne!(a, b);
        assert_ne!(a.port_key(), b.port_key());
        assert_eq!(DataTarget::Local.port_key(), None);
        assert_ne!(a, DataTarget::Local);
    }
}
