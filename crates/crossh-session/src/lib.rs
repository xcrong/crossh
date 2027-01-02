//! 会话属主进程的库入口：协议编解码、会话属主、单实例与握手。
//!
//! 零 `gpui` / `gpui_platform` / `crossh-terminal` 依赖，见 `tasks.md` 1.1。

pub mod client;
pub mod data;
pub mod data_protocol;
pub mod feed;
pub mod handshake;
pub mod instance;
pub mod pairing_service;
pub mod port_forward;
pub mod protocol;
pub mod remote;
pub mod serve;
pub mod serve_data;
mod serve_forward;
pub mod session;
pub mod spawn;
pub mod workspace;
pub mod workspace_actor;
pub mod workspace_store;
pub use client::{
    Attached, Client, DaemonState, ServerEvent, WorkspaceConnection, capture_session,
    configured_is_remote, connect_configured, daemon_bin_path, daemon_stop, ensure_daemon,
    incompatible_message, probe_daemon, role_of, run_command,
};
pub use data::{DataClient, DataError, DataTarget, GitBackend, NoteBackend, NoteOpenInfo};
pub use feed::{FeedState, FeedUpdate, program_state_name};
pub use handshake::{HandshakeError, HandshakeRequest, HandshakeResult, verify_handshake};
pub use instance::{Claim, DaemonAddr, claim_instance, remove_port_file_if_matches};
pub use pairing_service::{
    PairingCode, PairingServiceError, is_valid_pair_code, publish_pairing_code, redeem_pairing_code,
};
pub use protocol::{
    FORWARD_CHUNK, MAX_FRAME, MessageKind, decode_frame, encode_frame, write_frame_vectored,
};
pub use session::{Ownership, OwnershipEvent, ReplayRing, SessionMeta, SessionOwner};
pub use spawn::{ChildSession, OutputChunk, SpawnOptions};
