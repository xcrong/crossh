//! 协议版本与能力协商 + 握手纯逻辑。
//!
//! - `PROTOCOL_VERSION` 单调递增；版本不一致在握手阶段拒绝，不进入半可用。
//! - 能力标志每个都写明“对不支持它的对端该怎么办”：一律忽略未知标志，
//!   用双方共同子集继续工作，旧端不因新标志断开。

use serde::{Deserialize, Serialize};

/// 当前协议版本。升级时 +1，旧 daemon 拒绝新客户端并给出恢复命令。
pub const PROTOCOL_VERSION: u32 = 3;

/// 已知能力标志。未知标志 MUST 被忽略（见 `normalize_capabilities`）。
pub mod capabilities {
    /// 工作区快照、订阅与串行修改（协议 v3；`PaneLimit` 拒绝码）。
    /// 不支持的对端：拒绝连接并提示升级，不静默降级成 GUI 本地持有布局。
    pub const WORKSPACE_V1: &str = "workspace-v1";
    /// 服务端在回放后发送 `ReplayEnd` 边界帧。
    /// 不支持的对端：把回放与实时同等追加显示，不依赖该帧也可用。
    pub const REPLAY_MARK: &str = "replay-mark";
    /// 旧观察策略：observer 以自己尺寸本地排版，服务端不做尺寸租约。
    /// `smallest-size-v1` 协商后由最小权威几何接管；不支持的对端：忽略显示差异，
    /// 输入所有权规则不变。
    pub const OBSERVER_LOCAL_LAYOUT: &str = "observer-local-layout";
    /// 多 GUI 同时在线时，所有接入客户端都可上报目标 cols/rows，服务端取逐维最小
    /// 作为会话权威几何并向协商方广播 `Size`（含实时变化）；observer 也可上报。
    /// 不支持的对端：客户端只在 controller 时上报、服务端按旧 controller 尺寸生效，
    /// GUI 仍以本地格子渲染。
    pub const SMALLEST_SIZE_V1: &str = "smallest-size-v1";
    /// 终端自动回包/焦点事件走 `AutoInput` 帧：不改变输入权，仅 controller 的字节写入 PTY。
    /// 不支持的对端：新 GUI 对旧 daemon 仅在自认 controller 时把自动字节作为 `Input` 发出，
    /// 否则丢弃；旧 GUI 发 `Input` 维持旧行为。
    pub const AUTO_INPUT_V1: &str = "auto-input-v1";
    /// 只读观察者在失去输入权时显示只读标记。
    /// 不支持的对端：不显示标记，输入仍被服务端拒绝。
    pub const READONLY_BADGE: &str = "readonly-badge";
    /// 重连自愈：daemon 按分段回放 + 条件 nudge（`Size=22` 不占 seq）。
    /// 不支持的对端：新 daemon 配旧 GUI 靠跳过未知帧单流显示；
    /// 新 GUI 配旧 daemon 按旧单流解析且不抖（无自愈，需按键）；旧+旧保持现状。
    pub const REATTACH_NUDGE_V1: &str = "reattach-nudge-v1";
    /// 远端 Git 数据与操作 RPC（`GitRequest`/`GitReply`）。
    /// 不支持的对端：客户端不发送 Git 请求并保持远端 Git 入口隐藏/禁用，
    /// 不回退访问本机仓库；daemon 对未协商连接的 Git 帧回固定能力错误。
    pub const GIT_V1: &str = "git-v1";
    /// 远端笔记库 RPC（`NoteRequest`/`NoteReply`）。
    /// 不支持的对端：客户端不发送笔记请求并保持远端笔记入口隐藏/禁用，
    /// 不回退访问本机笔记库；daemon 对未协商连接的笔记帧回固定能力错误。
    pub const NOTE_V1: &str = "note-v1";
    /// 远端临时终端：复用 `Create` 帧 + `CreateRequest.scratch`，由远端 daemon
    /// 解析用户主目录与自身环境创建交互 shell（不进入工作区）。
    /// 不支持的对端：客户端隐藏/禁用远端临时终端且不回退本机 shell；
    /// daemon 拒绝未协商连接的 scratch 创建并回固定 `capability_required`。
    pub const REMOTE_SCRATCH_V1: &str = "remote-scratch-v1";
    /// 远端端口转发：复用已配对 LAN TLS 连接，通过追加的 `Forward*` 帧访问
    /// daemon 所在设备的回环端口。
    /// 不支持的对端：客户端不绑定本地监听端口并在设置页显示不支持，不回退本机端口；
    /// daemon 拒绝未协商能力或非远端连接发来的转发打开请求并回固定 `capability_required`。
    pub const PORT_FORWARD_V1: &str = "port-forward-v1";
}

/// 握手请求载荷（`MessageKind::Hello` 的 JSON）。
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandshakeRequest {
    pub version: u32,
    pub capabilities: Vec<String>,
    pub token: String,
}

impl std::fmt::Debug for HandshakeRequest {
    /// 手写脱敏：握手令牌不进入调试输出。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandshakeRequest")
            .field("version", &self.version)
            .field("capabilities", &self.capabilities)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// 握手成功应答（`MessageKind::Welcome` 的 JSON）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandshakeOk {
    pub version: u32,
    /// 双方交集，作为本次连接的生效能力。
    pub capabilities: Vec<String>,
    /// 服务端分配的连接 id；会话 `controller` 与它比较得出"我的角色"。
    pub client_id: u64,
}

/// 固定错误载荷（`MessageKind::Error` 的 JSON）。不含任何会话字段。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
}

/// 握手失败类型。错误值里不含会话字段，文案不含令牌子串。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandshakeError {
    /// 版本不一致。文案 MUST 给出 `crossh daemon stop` 恢复命令。
    VersionMismatch { want: u32, got: u32 },
    /// 令牌缺失/错误。固定文案，不泄露会话信息。
    Unauthorized,
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VersionMismatch { want, got } => write!(
                f,
                "protocol version mismatch (daemon {want}, client {got}); run `crossh daemon stop` then retry"
            ),
            Self::Unauthorized => write!(f, "handshake rejected"),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// 握手结果：成功时返回协商出的能力交集。
pub type HandshakeResult = Result<HandshakeOk, HandshakeError>;

/// 去掉重复、排序后返回；未知标志保留透传，由接收方忽略。
/// 调用方 MUST 对未知标志采取“忽略而不是断开”。
pub fn normalize_capabilities(caps: &[String]) -> Vec<String> {
    let mut out: Vec<String> = caps.to_vec();
    out.sort();
    out.dedup();
    out
}

/// 纯逻辑校验：版本 → 令牌。无 IO，便于单元测试。
pub fn verify_handshake(
    req: &HandshakeRequest,
    expected_version: u32,
    expected_token: &str,
    server_capabilities: &[String],
    client_id: u64,
) -> HandshakeResult {
    if req.version != expected_version {
        return Err(HandshakeError::VersionMismatch {
            want: expected_version,
            got: req.version,
        });
    }
    if !crate::remote::constant_time_eq(req.token.as_bytes(), expected_token.as_bytes()) {
        return Err(HandshakeError::Unauthorized);
    }
    let server = normalize_capabilities(server_capabilities);
    let client = normalize_capabilities(&req.capabilities);
    let agreed: Vec<String> = server.into_iter().filter(|c| client.contains(c)).collect();
    Ok(HandshakeOk {
        version: expected_version,
        capabilities: agreed,
        client_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(version: u32, token: &str, caps: &[&str]) -> HandshakeRequest {
        HandshakeRequest {
            version,
            capabilities: caps.iter().map(|s| s.to_string()).collect(),
            token: token.to_string(),
        }
    }

    #[test]
    fn version_mismatch_names_recovery_command() {
        let err = verify_handshake(&req(999, "t", &[]), PROTOCOL_VERSION, "t", &[], 7).unwrap_err();
        assert!(matches!(err, HandshakeError::VersionMismatch { .. }));
        assert!(err.to_string().contains("crossh daemon stop"));
    }

    #[test]
    fn bad_token_is_fixed_text_without_session_fields() {
        let err = verify_handshake(
            &req(PROTOCOL_VERSION, "wrong", &[]),
            PROTOCOL_VERSION,
            "right",
            &[],
            7,
        )
        .unwrap_err();
        assert_eq!(err, HandshakeError::Unauthorized);
        let text = err.to_string();
        assert!(!text.contains("wrong"));
        assert!(!text.contains("right"));
        assert!(!text.contains("session"));
    }

    #[test]
    fn unknown_flags_do_not_break_common_subset() {
        let ok = verify_handshake(
            &req(
                PROTOCOL_VERSION,
                "t",
                &[capabilities::REPLAY_MARK, "future-flag"],
            ),
            PROTOCOL_VERSION,
            "t",
            &[capabilities::REPLAY_MARK.to_string()],
            42,
        )
        .unwrap();
        assert_eq!(ok.capabilities, vec![capabilities::REPLAY_MARK.to_string()]);
        assert_eq!(ok.client_id, 42);
    }

    #[test]
    fn reattach_nudge_agreed_only_when_both_sides_declare() {
        // 双方都声明才生效：新+新走 daemon nudge，其余退化且不断连。
        let both = verify_handshake(
            &req(PROTOCOL_VERSION, "t", &[capabilities::REATTACH_NUDGE_V1]),
            PROTOCOL_VERSION,
            "t",
            &[capabilities::REATTACH_NUDGE_V1.to_string()],
            1,
        )
        .unwrap();
        assert!(
            both.capabilities
                .contains(&capabilities::REATTACH_NUDGE_V1.to_string())
        );
        let old_daemon = verify_handshake(
            &req(PROTOCOL_VERSION, "t", &[capabilities::REATTACH_NUDGE_V1]),
            PROTOCOL_VERSION,
            "t",
            &[],
            1,
        )
        .unwrap();
        assert!(
            !old_daemon
                .capabilities
                .contains(&capabilities::REATTACH_NUDGE_V1.to_string())
        );
    }
}
