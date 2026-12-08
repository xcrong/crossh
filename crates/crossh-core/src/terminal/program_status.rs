//! OSC 7501「Program Status Protocol」解析与记录树。
//!
//! 规范：<https://www.superlogical.com/rex/docs/build/program-status>（v0.4，2026-10-10）。
//! 序列格式：`ESC ] 7501 ; <k=v> (":" k=v)* (BEL | ESC \`）`，body 为 `:` 分隔的
//! `key=value` 对；另识别 `OSC 9;4` 降级进度（无 `app/msg`，来源标记区分）。
//! 特性探测仅回复 `?`（等价于五个状态 + 三种 kind）。

use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

/// 规范上限：整条序列（OSC 到 ST）4096 字节，超限整条丢弃。
const MAX_SEQUENCE_BYTES: usize = 4096;
/// 规范上限：`msg` 解码后 2048 字节，超限整条丢弃（编码长度已被序列上限覆盖）。
const MAX_MSG_DECODED_BYTES: usize = 2048;
/// `title` 解码后 192 字节上限，超限整条丢弃（明确是解码长）。
const MAX_TITLE_DECODED_BYTES: usize = 192;
/// 记录树上限：`id` 最多 8 层、总长 ≤128、单 pane 最多 32 条（超限整条丢弃 + LRU）。
const MAX_ID_DEPTH: usize = 8;
const MAX_ID_LEN: usize = 128;
const MAX_RECORDS_PER_PANE: usize = 32;

/// 特性探测（`OSC 7501 ; ? ST`）的回复。按规范，不带 `states`/`kinds` 即表示
/// 恰好支持 `idle/working/done/blocked/error` 与 `permission/question/auth`。
pub const FEATURE_DETECTION_REPLY: &str = "\x1b]7501;?\x1b\\";

/// 程序状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramState {
    /// 静止，等待用户下一步指示。
    Idle,
    /// 运行中，可能带 `progress`。
    Working,
    /// 无法继续，等待用户操作。
    Blocked,
    /// 完成，结果尚未被用户查看；随进程退出与提示符存活。
    Done,
    /// 失败并停止；随进程退出与提示符存活。
    Error,
}

/// `blocked` 的细分原因；未知 `kind` 一律视为缺失，不阻断 `state` 生效。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramKind {
    Permission,
    Question,
    Auth,
}

/// 程序事件来源：7501 优先，9;4 只补 `progress`（来源记忆存聚合侧）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramSource {
    #[default]
    Osc7501,
    Osc94,
}

/// 一条程序记录（含根与 `id` 子记录共用形状；聚合结果也是该形状）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStatus {
    pub state: ProgramState,
    /// 稳定的程序标识（如 `cargo`、`claude-code`）；不合法视为缺失。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// base64 解码后的人类可读单行消息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    /// 0-100，仅 `working`/`blocked` 有效；缺省表示不定进度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// 子记录标识（`None`=根）；`/` 分隔、每段 1-32 字符、最多 8 层、总长 ≤128。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 仅 `blocked` 有效；未知视为缺失。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProgramKind>,
    /// base64 短标签，解码后 ≤192 字节；超限/控制字符整条丢弃。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 来源标记（7501 优先，9;4 只补进度）。
    #[serde(default)]
    pub source: ProgramSource,
}

/// 一条 OSC 7501/9;4 报告解析后的动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusUpdate {
    /// 设置一条记录（含 9;4 影子事件，`source` 区分）。
    Set(ProgramStatus),
    /// `state=clear`（7501 按 `id` 清子树、`None` 清整树）或 9;4 `m=0`（只清影子）。
    Clear {
        id: Option<String>,
        source: ProgramSource,
    },
    /// `OSC 7501 ; ? ST` 特性探测，终端必须回复 [`FEATURE_DETECTION_REPLY`]。
    Query,
}

/// value 字符集：`[A-Za-z0-9_.,+/=-]`（规范保证无需转义）。
fn is_value_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-')
}

/// `app`/`id` 段字符集：`[A-Za-z0-9_.+-]{1,32}`，不合法视为缺失（`id` 则整条丢弃）。
fn is_app_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-')
}

/// 校验 `id`：`/` 分隔、每段 1-32 字符集合法、最多 8 层、总长 ≤128 字节。
fn is_valid_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return false;
    }
    let segments: Vec<&str> = id.split('/').collect();
    if segments.len() > MAX_ID_DEPTH {
        return false;
    }
    for seg in segments {
        if seg.is_empty() || seg.len() > 32 || !seg.bytes().all(is_app_byte) {
            return false;
        }
    }
    true
}

/// OSC 7501 的 `state` 字面量。
#[derive(Clone, Copy, PartialEq)]
enum ParsedState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Clear,
}

/// base64 解码并校验字节上限与控制字符；`None` 表示整条报告丢弃。
fn decode_bounded(encoded: &str, max: usize) -> Option<String> {
    let bytes = BASE64.decode(encoded).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    if text.len() > max || text.chars().any(char::is_control) {
        return None;
    }
    Some(text)
}

/// `state` 字面量 → 协议状态；未识别返回 `None`，整条报告忽略。
fn parsed_state_of(value: &str) -> Option<ParsedState> {
    Some(match value {
        "idle" => ParsedState::Idle,
        "working" => ParsedState::Working,
        "done" => ParsedState::Done,
        "blocked" => ParsedState::Blocked,
        "error" => ParsedState::Error,
        "clear" => ParsedState::Clear,
        _ => return None,
    })
}

/// `id` 校验：空或字符合集非法 → 外层 `None` 表示整条丢弃（含 `clear(id)` 形态）。
fn parse_id(raw: Option<&str>) -> Option<Option<String>> {
    match raw {
        Some(raw) if raw.is_empty() || !is_valid_id(raw) => None,
        Some(raw) => Some(Some(raw.to_string())),
        None => Some(None),
    }
}

/// `ParsedState` → [`ProgramState`]；`Clear` 在调用前已返回，故不可达。
fn program_state_of(state: ParsedState) -> ProgramState {
    match state {
        ParsedState::Idle => ProgramState::Idle,
        ParsedState::Working => ProgramState::Working,
        ParsedState::Done => ProgramState::Done,
        ParsedState::Blocked => ProgramState::Blocked,
        ParsedState::Error => ProgramState::Error,
        ParsedState::Clear => unreachable!(),
    }
}

/// `kind` 仅对 `blocked` 有效，未知视为缺失且不影响 `state` 生效。
fn parsed_kind(state: ProgramState, raw: Option<&str>) -> Option<ProgramKind> {
    if state != ProgramState::Blocked {
        return None;
    }
    match raw {
        Some("permission") => Some(ProgramKind::Permission),
        Some("question") => Some(ProgramKind::Question),
        Some("auth") => Some(ProgramKind::Auth),
        _ => None,
    }
}

/// 解析一条 OSC 7501 的 body（`7501;` 与终止符之间的部分）。
///
/// 规则：`state` 缺失或未识别 → 整条忽略；畸形 pair（无 `=`、空 key、非法字节）
/// 跳过且不影响其余部分；重复 key 后者覆盖；base64 解码失败或解码后含控制字符
/// → 整条丢弃；`id` 非法 → 整条丢弃；未知 `kind` 视为缺失；`title` 解码后超限 → 整条丢弃。
pub fn parse_program_status(body: &str) -> Option<StatusUpdate> {
    if body.len() > MAX_SEQUENCE_BYTES {
        return None;
    }
    // body 整体为 `?` 是特性探测
    if body.trim() == "?" {
        return Some(StatusUpdate::Query);
    }

    let mut state: Option<ParsedState> = None;
    let mut app: Option<String> = None;
    let mut msg_raw: Option<&str> = None;
    let mut progress_raw: Option<&str> = None;
    let mut id_raw: Option<&str> = None;
    let mut kind_raw: Option<&str> = None;
    let mut title_raw: Option<&str> = None;

    for pair in body.split(':') {
        let pair = pair.trim();
        let Some((key, value)) = pair.split_once('=') else {
            continue; // 畸形 pair：跳过，其余照常处理
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase()) {
            continue;
        }
        // `id` 非法整条丢弃：即使值字符集外也需捕获，后续统一校验
        if key == "id" {
            id_raw = Some(value);
            continue;
        }
        if !value.bytes().all(is_value_byte) {
            continue; // 值字符集外：pair 跳过
        }
        match key {
            // 未识别的 state：整条报告忽略，避免降级成 idle
            "state" => state = Some(parsed_state_of(value)?),
            "id" => id_raw = Some(value),
            "app" => {
                app = if !value.is_empty() && value.len() <= 32 && value.bytes().all(is_app_byte) {
                    Some(value.to_string())
                } else {
                    None // 不合法视为缺失
                };
            }
            "msg" => msg_raw = Some(value),
            "progress" => progress_raw = Some(value),
            "kind" => kind_raw = Some(value),
            "title" => title_raw = Some(value),
            // 未知 key 一律忽略（协议扩展点）
            _ => {}
        }
    }

    // `id` 非法整条丢弃（含 `clear(id)` 形态）
    let id = parse_id(id_raw)?;
    let state = state?;

    if state == ParsedState::Clear {
        // `clear` 不看其他字段，按 `id` 清子树（`None`=清空整树）
        return Some(StatusUpdate::Clear {
            id,
            source: ProgramSource::Osc7501,
        });
    }

    let state = program_state_of(state);

    let msg = match msg_raw {
        // 解码失败、超限或含控制字符：整条丢弃
        Some(encoded) => Some(decode_bounded(encoded, MAX_MSG_DECODED_BYTES)?),
        None => None,
    };

    let title = match title_raw {
        // 解码后 ≤192 字节，含控制字符整条丢弃（明确是解码长）
        Some(encoded) => {
            Some(decode_bounded(encoded, MAX_TITLE_DECODED_BYTES)?).filter(|text| !text.is_empty())
        }
        None => None,
    };

    // `kind` 仅对 `blocked` 有效，未知视为缺失且不影响 `state` 生效
    let kind = parsed_kind(state, kind_raw);

    let progress = progress_raw
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|p| *p <= 100)
        // progress 仅对 working/blocked 有意义，其余视为缺失
        .filter(|_| matches!(state, ProgramState::Working | ProgramState::Blocked));

    Some(StatusUpdate::Set(ProgramStatus {
        state,
        app,
        msg,
        progress,
        id,
        kind,
        title,
        source: ProgramSource::Osc7501,
    }))
}

/// 解析 `OSC 9;4` 的 body 后缀（`9;` 之后的部分，即 `4;m[;p]`）。
/// 非该形态返回 `None`（忽略且不污染 7501 树）。
fn parse_osc94(body: &[u8]) -> Option<StatusUpdate> {
    let text = std::str::from_utf8(body).ok()?;
    let mut parts = text.split(';');
    if parts.next()? != "4" {
        return None;
    }
    let mode = parts.next()?;
    let param = parts.next();
    match mode {
        "0" => Some(StatusUpdate::Clear {
            id: None,
            source: ProgramSource::Osc94,
        }),
        "1" => {
            let progress = param
                .and_then(|p| p.parse::<u8>().ok())
                .filter(|p| *p <= 100);
            Some(StatusUpdate::Set(ProgramStatus {
                state: ProgramState::Working,
                app: None,
                msg: None,
                progress,
                id: None,
                kind: None,
                title: None,
                source: ProgramSource::Osc94,
            }))
        }
        "2" => Some(StatusUpdate::Set(ProgramStatus {
            state: ProgramState::Error,
            app: None,
            msg: None,
            progress: None,
            id: None,
            kind: None,
            title: None,
            source: ProgramSource::Osc94,
        })),
        "3" => Some(StatusUpdate::Set(ProgramStatus {
            state: ProgramState::Working,
            app: None,
            msg: None,
            progress: None,
            id: None,
            kind: None,
            title: None,
            source: ProgramSource::Osc94,
        })),
        _ => None,
    }
}

/// 单 pane 的程序记录树：根 + `id` 子树 + 9;4 影子。
///
/// - `Set` 按 `source` 分流：7501 进树，9;4 进影子；
/// - `Clear{source: Osc7501}` 按 `id` 清子树（`None`=清空整树，不碰影子）；
/// - `Clear{source: Osc94}` 只清影子，不碰 7501 树；
/// - 聚合优先级 `blocked>working>done/error>idle`，同级取最近更新；
/// - 子记录继承离它最近的祖先 `app`（含根）；
/// - 容量 8 层/128 总长/单 pane 32 条 LRU（超限新记录整条丢弃）。
#[derive(Debug, Default, Clone)]
pub struct RecordStore {
    root: Option<StoredRecord>,
    records: HashMap<String, StoredRecord>,
    osc94: Option<Osc94Shadow>,
    seq: u64,
}

#[derive(Debug, Clone)]
struct StoredRecord {
    status: ProgramStatus,
    seq: u64,
}

#[derive(Debug, Clone)]
struct Osc94Shadow {
    state: ProgramState,
    progress: Option<u8>,
}

impl RecordStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 应用一条更新，返回聚合是否变化（调用方据此决定是否发布快照）。
    pub fn apply(&mut self, update: StatusUpdate) -> bool {
        let before = self.aggregated();
        match update {
            StatusUpdate::Set(status) => {
                if status.source == ProgramSource::Osc94 {
                    self.seq += 1;
                    // 9;4 只认 working/error，其余形态不污染树
                    match status.state {
                        ProgramState::Working | ProgramState::Error => {
                            self.osc94 = Some(Osc94Shadow {
                                state: status.state,
                                progress: status.progress,
                            });
                        }
                        _ => {}
                    }
                } else {
                    self.seq += 1;
                    let seq = self.seq;
                    match status.id.clone() {
                        None => {
                            self.root = Some(StoredRecord { status, seq });
                        }
                        Some(id) => {
                            if self.records.contains_key(&id) {
                                self.records.insert(id, StoredRecord { status, seq });
                            } else {
                                if self.records.len() >= MAX_RECORDS_PER_PANE {
                                    // LRU：驱逐最早更新的一条后仍超限则丢弃本条
                                    if let Some(victim) = self
                                        .records
                                        .iter()
                                        .min_by_key(|(_, r)| r.seq)
                                        .map(|(k, _)| k.clone())
                                    {
                                        self.records.remove(&victim);
                                    }
                                    if self.records.len() >= MAX_RECORDS_PER_PANE {
                                        return before != self.aggregated();
                                    }
                                }
                                self.records.insert(id, StoredRecord { status, seq });
                            }
                        }
                    }
                }
            }
            StatusUpdate::Clear { id, source } => {
                if source == ProgramSource::Osc94 {
                    self.osc94 = None;
                } else {
                    match id {
                        None => {
                            self.root = None;
                            self.records.clear();
                        }
                        Some(id) => {
                            self.records.remove(&id);
                            // 按 `id` 前缀删子树（`id/` 开头）
                            let prefix = format!("{id}/");
                            let doomed: Vec<String> = self
                                .records
                                .keys()
                                .filter(|k| k.starts_with(&prefix))
                                .cloned()
                                .collect();
                            for key in doomed {
                                self.records.remove(&key);
                            }
                            // 根不受 `id` 清除影响
                        }
                    }
                }
            }
            StatusUpdate::Query => return false,
        }
        before != self.aggregated()
    }

    /// 提示符上升沿：清 `working/blocked`，保留 `done/error/idle`（标题通道不触发）。
    pub fn clear_prompt_states(&mut self) -> bool {
        let before = self.aggregated();
        if let Some(root) = &self.root
            && matches!(
                root.status.state,
                ProgramState::Working | ProgramState::Blocked
            )
        {
            self.root = None;
        }
        let doomed: Vec<String> = self
            .records
            .iter()
            .filter(|(_, r)| {
                matches!(
                    r.status.state,
                    ProgramState::Working | ProgramState::Blocked
                )
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in doomed {
            self.records.remove(&key);
        }
        // 9;4 影子若为 working 同样结束（error 保留待确认）
        if let Some(shadow) = &self.osc94
            && shadow.state == ProgramState::Working
        {
            self.osc94 = None;
        }
        before != self.aggregated()
    }

    /// 用户确认：移除 `done/error`，保留 `working/blocked/idle`；返回是否变化。
    pub fn acknowledge(&mut self) -> bool {
        let before = self.aggregated();
        if let Some(root) = &self.root
            && matches!(root.status.state, ProgramState::Done | ProgramState::Error)
        {
            self.root = None;
        }
        let doomed: Vec<String> = self
            .records
            .iter()
            .filter(|(_, r)| matches!(r.status.state, ProgramState::Done | ProgramState::Error))
            .map(|(k, _)| k.clone())
            .collect();
        for key in doomed {
            self.records.remove(&key);
        }
        if let Some(shadow) = &self.osc94
            && matches!(shadow.state, ProgramState::Error)
        {
            self.osc94 = None;
        }
        before != self.aggregated()
    }

    /// 进程退出：丢弃 `working/blocked`，`done/error` 存活（与提示符联动一致）。
    pub fn clear_exited(&mut self) -> bool {
        self.clear_prompt_states()
    }

    /// 对外聚合：`blocked>working>done/error>idle`，同级取最近更新；7501 优先，
    /// 有 7501 聚合时 9;4 只补 `progress`（不覆盖 `app/msg/kind`）。
    pub fn aggregated(&self) -> Option<ProgramStatus> {
        let mut best_state: Option<ProgramStatus> = None;
        let mut best_seq: u64 = 0;
        let mut best_rank: i32 = -1;
        let mut best_id: Option<String> = None;
        let mut consider = |status: &ProgramStatus, seq: u64| {
            let rank = match status.state {
                ProgramState::Blocked => 3,
                ProgramState::Working => 2,
                ProgramState::Done | ProgramState::Error => 1,
                ProgramState::Idle => return,
            };
            if rank > best_rank || (rank == best_rank && seq > best_seq) {
                best_rank = rank;
                best_seq = seq;
                best_state = Some(status.clone());
                best_id = status.id.clone();
            }
        };
        if let Some(root) = &self.root {
            let (status, seq) = (root.status.clone(), root.seq);
            consider(&status, seq);
        }
        for record in self.records.values() {
            let (status, seq) = (record.status.clone(), record.seq);
            consider(&status, seq);
        }
        if let Some(mut out) = best_state {
            // 子记录继承离它最近的祖先 `app`（含根）
            if out.app.is_none()
                && let Some(id) = best_id
                && let Some(inherited) = self.inherited_app(&id)
            {
                out.app = Some(inherited);
            }
            // 7501 优先：9;4 只补 `progress`
            if let Some(shadow) = &self.osc94
                && let Some(p) = shadow.progress
                && out.progress.is_none()
            {
                out.progress = Some(p);
            } else if let Some(shadow) = &self.osc94
                && out.state == ProgramState::Working
                && shadow.state == ProgramState::Working
                && shadow.progress.is_some()
            {
                out.progress = shadow.progress;
            }
            return Some(out);
        }
        // 无 7501 聚合时影子兜底
        self.osc94.as_ref().map(|shadow| ProgramStatus {
            state: shadow.state,
            app: None,
            msg: None,
            progress: shadow.progress,
            id: None,
            kind: None,
            title: None,
            source: ProgramSource::Osc94,
        })
    }

    /// 是否有未读（聚合为 `blocked/done/error` 即需人处理）。
    pub fn has_unread(&self) -> bool {
        matches!(
            self.aggregated().map(|s| s.state),
            Some(ProgramState::Blocked | ProgramState::Done | ProgramState::Error)
        )
    }

    /// 全量记录（含根在首位，`id` 排序稳定；`app` 已继承）。
    pub fn records(&self) -> Vec<ProgramStatus> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            out.push(root.status.clone());
        }
        let mut ids: Vec<&String> = self.records.keys().collect();
        ids.sort();
        for id in ids {
            if let Some(record) = self.records.get(id) {
                let mut status = record.status.clone();
                if status.app.is_none()
                    && let Some(inherited) = self.inherited_app(id)
                {
                    status.app = Some(inherited);
                }
                out.push(status);
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none() && self.records.is_empty() && self.osc94.is_none()
    }

    fn inherited_app(&self, id: &str) -> Option<String> {
        // 逐级上溯：`a/b/c` → `a/b` → `a` → 根
        let mut current = id;
        while let Some(parent) = current.rfind('/').map(|i| &current[..i]) {
            if parent.is_empty() {
                break;
            }
            if let Some(record) = self.records.get(parent)
                && let Some(app) = &record.status.app
            {
                return Some(app.clone());
            }
            current = parent;
        }
        // 根兜底：`a/b` 的祖先含根
        if let Some(root) = &self.root {
            return root.status.app.clone();
        }
        None
    }
}

/// 流式扫描 PTY 输出中的 OSC 7501 与 OSC 9;4 序列。
///
/// 扫描器只旁路观察：非目标字节不复制不缓冲，[`Osc7501Scanner::feed`]
/// 返回本批字节中完成的报告；字节流本身由调用方原样转发给终端解析器。
#[derive(Debug, Default)]
pub struct Osc7501Scanner {
    state: ScanState,
    /// `ESC ]` 之后收集的 OSC 编号（跨 chunk）。
    num: Vec<u8>,
    /// 7501 的 body（跨 chunk）。
    body: Vec<u8>,
    /// `OSC 9;` 之后收集的后缀（即 `4;m[;p]`，跨 chunk）。
    osc94_body: Vec<u8>,
}

#[derive(Debug, Default, PartialEq)]
enum ScanState {
    /// 普通直通。
    #[default]
    Ground,
    /// Ground 中刚看到 ESC。
    Esc,
    /// 看到 `ESC ]`，正在收集 OSC 编号。
    OscNum,
    /// 编号为 7501 且已见 `;`，收集 body。
    Body,
    /// 编号为 9 且已见 `;`，收集 `4;m[;p]` 后缀。
    Osc94Body,
    /// 其他 OSC，跳过到终止符（不缓冲）。
    Bypass,
    /// Body 中看到 ESC，等待 `\`（ST）。
    EscBody,
    /// Osc94Body 中看到 ESC，等待 `\`（ST）。
    EscOsc94,
    /// Bypass 中看到 ESC，等待 `\`（ST）。
    EscBypass,
}

/// OSC 编号缓冲上限：超过 4 位必然不是 7501，8 位封顶防无限缓冲。
const MAX_OSC_NUM_BYTES: usize = 8;
/// 9;4 后缀上限：`4;m;p` 极短，64 字节封顶防无限缓冲。
const MAX_OSC94_BYTES: usize = 64;

impl Osc7501Scanner {
    /// 喂入一批 PTY 字节，返回其中完成的报告（可能为空，也可能多条）。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<StatusUpdate> {
        let mut updates = Vec::new();
        for &b in bytes {
            self.step(b, &mut updates);
        }
        updates
    }

    fn step(&mut self, b: u8, updates: &mut Vec<StatusUpdate>) {
        self.state = match self.state {
            ScanState::Ground => {
                if b == 0x1b {
                    ScanState::Esc
                } else {
                    ScanState::Ground
                }
            }
            ScanState::Esc => {
                if b == b']' {
                    self.num.clear();
                    ScanState::OscNum
                } else {
                    ScanState::Ground
                }
            }
            // 其余各态逐字节规则较多，各自成表，`step` 只留状态跳转骨架
            ScanState::OscNum => self.step_num(b),
            ScanState::Body => self.step_body(b, updates),
            ScanState::Osc94Body => self.step_osc94_body(b, updates),
            ScanState::Bypass => self.step_bypass(b),
            ScanState::EscBody => self.step_esc_body(b, updates),
            ScanState::EscOsc94 => self.step_esc_osc94(b, updates),
            ScanState::EscBypass => self.step_esc_bypass(b),
        };
    }

    /// `OscNum`：识别 `7501`/`9` 并转入对应 body 态。
    fn step_num(&mut self, b: u8) -> ScanState {
        match b {
            b';' => {
                if self.num.as_slice() == b"7501" {
                    self.body.clear();
                    ScanState::Body
                } else if self.num.as_slice() == b"9" {
                    self.osc94_body.clear();
                    ScanState::Osc94Body
                } else {
                    ScanState::Bypass
                }
            }
            0x07 | 0x1b => ScanState::Ground, // 编号后直接终止/中断，无 body
            _ if b.is_ascii_digit() && self.num.len() < MAX_OSC_NUM_BYTES => {
                self.num.push(b);
                ScanState::OscNum
            }
            _ => ScanState::Ground,
        }
    }

    /// `Body`：吞咽 7501 body 字节，超限后停止缓冲但继续消费。
    fn step_body(&mut self, b: u8, updates: &mut Vec<StatusUpdate>) -> ScanState {
        match b {
            0x07 => {
                self.finish(updates);
                ScanState::Ground
            }
            0x1b => ScanState::EscBody,
            _ => {
                // 超限：停止缓冲，继续消费到终止符后整条丢弃
                if self.body.len() <= MAX_SEQUENCE_BYTES {
                    self.body.push(b);
                }
                ScanState::Body
            }
        }
    }

    /// `Osc94Body`：吞咽 `9;4` 后缀字节。
    fn step_osc94_body(&mut self, b: u8, updates: &mut Vec<StatusUpdate>) -> ScanState {
        match b {
            0x07 => {
                self.finish_osc94(updates);
                ScanState::Ground
            }
            0x1b => ScanState::EscOsc94,
            _ => {
                if self.osc94_body.len() <= MAX_OSC94_BYTES {
                    self.osc94_body.push(b);
                }
                ScanState::Osc94Body
            }
        }
    }

    /// `Bypass`：其他 OSC，只在终止符或 `ESC ]` 时离开。
    fn step_bypass(&mut self, b: u8) -> ScanState {
        match b {
            0x07 => ScanState::Ground,
            0x1b => ScanState::EscBypass,
            _ => ScanState::Bypass,
        }
    }

    /// `EscBody`：body 内的 `ESC` 等待 ST。
    fn step_esc_body(&mut self, b: u8, updates: &mut Vec<StatusUpdate>) -> ScanState {
        if b == b'\\' {
            self.finish(updates);
            ScanState::Ground
        } else if b == 0x1b {
            ScanState::EscBody // ESC ESC \ 仍是合法 ST
        } else {
            // ESC 后跟其他字节：本 OSC 被中断，该 ESC 开启新序列
            if b == b']' {
                self.num.clear();
                ScanState::OscNum
            } else {
                ScanState::Ground
            }
        }
    }

    /// `EscOsc94`：`9;4` 后缀内的 `ESC` 等待 ST。
    fn step_esc_osc94(&mut self, b: u8, updates: &mut Vec<StatusUpdate>) -> ScanState {
        if b == b'\\' {
            self.finish_osc94(updates);
            ScanState::Ground
        } else if b == 0x1b {
            ScanState::EscOsc94
        } else if b == b']' {
            self.num.clear();
            ScanState::OscNum
        } else {
            ScanState::Ground
        }
    }

    /// `EscBypass`：被跳过 OSC 内的 `ESC` 等待 ST。
    fn step_esc_bypass(&mut self, b: u8) -> ScanState {
        if b == b'\\' {
            ScanState::Ground
        } else if b == 0x1b {
            ScanState::EscBypass
        } else if b == b']' {
            self.num.clear();
            ScanState::OscNum
        } else {
            ScanState::Ground
        }
    }

    /// 终止符到达：解析缓冲的 body（超限丢弃）。
    fn finish(&mut self, updates: &mut Vec<StatusUpdate>) {
        if self.body.len() > MAX_SEQUENCE_BYTES {
            return;
        }
        if let Ok(body) = std::str::from_utf8(&self.body)
            && let Some(update) = parse_program_status(body)
        {
            updates.push(update);
        }
    }

    /// 9;4 终止符到达：解析后缀，非形态忽略且不污染 7501 树。
    fn finish_osc94(&mut self, updates: &mut Vec<StatusUpdate>) {
        if self.osc94_body.len() > MAX_OSC94_BYTES {
            return;
        }
        if let Some(update) = parse_osc94(&self.osc94_body) {
            updates.push(update);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(state: ProgramState) -> StatusUpdate {
        StatusUpdate::Set(ProgramStatus {
            state,
            app: None,
            msg: None,
            progress: None,
            id: None,
            kind: None,
            title: None,
            source: ProgramSource::Osc7501,
        })
    }

    /// 将多段字节依次喂入同一个扫描器，收集全部更新。
    fn scan(chunks: &[&[u8]]) -> Vec<StatusUpdate> {
        let mut scanner = Osc7501Scanner::default();
        let mut updates = Vec::new();
        for chunk in chunks {
            updates.extend(scanner.feed(chunk));
        }
        updates
    }

    #[test]
    fn full_sequence_with_st() {
        let updates = scan(&[b"\x1b]7501;state=working:app=cargo\x1b\\"]);
        assert_eq!(updates.len(), 1);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set");
        };
        assert_eq!(status.state, ProgramState::Working);
        assert_eq!(status.app.as_deref(), Some("cargo"));
    }

    #[test]
    fn full_sequence_with_bel() {
        assert_eq!(
            scan(&[b"\x1b]7501;state=idle\x07"]),
            vec![set(ProgramState::Idle)]
        );
    }

    #[test]
    fn sequence_before_and_after_text_is_detected() {
        let updates = scan(&[b"hello \x1b]7501;state=done\x1b\\ world"]);
        assert_eq!(updates, vec![set(ProgramState::Done)]);
    }

    #[test]
    fn split_across_chunks() {
        // 切在编号中间 / body 中间 / 终止符中间
        let cases: [&[&[u8]]; 3] = [
            &[b"\x1b]75", b"01;state=working\x1b\\"],
            &[b"\x1b]7501;state=wor", b"king\x1b\\"],
            &[b"\x1b]7501;state=working\x1b", b"\\"],
        ];
        for chunks in cases {
            assert_eq!(scan(chunks), vec![set(ProgramState::Working)], "{chunks:?}");
        }
    }

    #[test]
    fn query_detection() {
        assert_eq!(scan(&[b"\x1b]7501;?\x1b\\"]), vec![StatusUpdate::Query]);
        assert_eq!(
            scan(&[b"\x1b]7501;state=working:?\x1b\\"]),
            vec![set(ProgramState::Working)]
        );
    }

    #[test]
    fn clear_without_id_clears_all() {
        assert_eq!(
            scan(&[b"\x1b]7501;state=clear\x1b\\"]),
            vec![StatusUpdate::Clear {
                id: None,
                source: ProgramSource::Osc7501
            }]
        );
    }

    #[test]
    fn clear_with_id_carries_prefix() {
        assert_eq!(
            scan(&[b"\x1b]7501;state=clear:id=eu-west\x1b\\"]),
            vec![StatusUpdate::Clear {
                id: Some("eu-west".into()),
                source: ProgramSource::Osc7501
            }]
        );
    }

    #[test]
    fn unknown_state_ignored() {
        assert!(scan(&[b"\x1b]7501;state=building\x1b\\"]).is_empty());
    }

    #[test]
    fn missing_state_ignored() {
        assert!(scan(&[b"\x1b]7501;app=cargo\x1b\\"]).is_empty());
        assert!(scan(&[b"\x1b]7501;\x1b\\"]).is_empty());
    }

    #[test]
    fn progress_only_counts_for_working_and_blocked() {
        let updates = scan(&[b"\x1b]7501;state=working:progress=40\x1b\\"]);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set");
        };
        assert_eq!(status.progress, Some(40));
        // 非 working/blocked：progress 视为缺失，报告本身仍生效
        let updates = scan(&[b"\x1b]7501;state=done:progress=40\x1b\\"]);
        assert_eq!(updates, vec![set(ProgramState::Done)]);
        // 越界/非数字：视为缺失
        for body in ["state=blocked:progress=150", "state=blocked:progress=abc"] {
            let updates = scan(&[format!("\x1b]7501;{body}\x1b\\").as_bytes()]);
            let StatusUpdate::Set(status) = &updates[0] else {
                panic!("expected Set for {body}");
            };
            assert_eq!(status.state, ProgramState::Blocked, "{body}");
            assert_eq!(status.progress, None, "{body}");
        }
    }

    #[test]
    fn unknown_keys_and_malformed_pairs_are_skipped() {
        let updates = scan(&[b"\x1b]7501;future=x:nogood=:state=error\x1b\\"]);
        assert_eq!(updates, vec![set(ProgramState::Error)]);
    }

    #[test]
    fn repeated_key_last_wins() {
        let updates = scan(&[b"\x1b]7501;state=working:state=done\x1b\\"]);
        assert_eq!(updates, vec![set(ProgramState::Done)]);
    }

    #[test]
    fn msg_base64_decode() {
        // "Installing updates"
        let updates = scan(&[b"\x1b]7501;state=working:msg=SW5zdGFsbGluZyB1cGRhdGVz\x1b\\"]);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set");
        };
        assert_eq!(status.msg.as_deref(), Some("Installing updates"));
    }

    #[test]
    fn msg_invalid_base64_discards_report() {
        // 字符集合法但无法解码（长度非 4 的倍数）：整条丢弃
        assert!(scan(&[b"\x1b]7501;state=working:msg=abcde\x1b\\"]).is_empty());
        // 字符集外的 msg 属畸形 pair：跳过该 pair，报告其余部分仍生效
        let updates = scan(&[b"\x1b]7501;state=working:msg=!!!\x1b\\"]);
        assert_eq!(updates, vec![set(ProgramState::Working)]);
    }

    #[test]
    fn msg_control_characters_discard_report() {
        // base64("\n") = "Cg=="
        assert!(scan(&[b"\x1b]7501;state=working:msg=Cg==\x1b\\"]).is_empty());
    }

    #[test]
    fn kind_title_id_fields() {
        // blocked + kind + title + id 共存
        let title_b64 = BASE64.encode("Deploy v2");
        let body =
            format!("\x1b]7501;state=blocked:id=eu-west:kind=permission:title={title_b64}\x1b\\");
        let updates = scan(&[body.as_bytes()]);
        assert_eq!(updates.len(), 1);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set");
        };
        assert_eq!(status.state, ProgramState::Blocked);
        assert_eq!(status.id.as_deref(), Some("eu-west"));
        assert_eq!(status.kind, Some(ProgramKind::Permission));
        assert_eq!(status.title.as_deref(), Some("Deploy v2"));
    }

    #[test]
    fn unknown_kind_treated_as_missing() {
        // blocked 未知 kind：记录仍生效，kind 缺失
        let updates = scan(&[b"\x1b]7501;state=blocked:kind=future2\x1b\\"]);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set");
        };
        assert_eq!(status.state, ProgramState::Blocked);
        assert_eq!(status.kind, None);
        // working 带 kind：kind 忽略，state 生效
        let updates = scan(&[b"\x1b]7501;state=working:kind=permission\x1b\\"]);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set");
        };
        assert_eq!(status.state, ProgramState::Working);
        assert_eq!(status.kind, None);
    }

    #[test]
    fn title_over_limit_discards_report() {
        let long = "a".repeat(MAX_TITLE_DECODED_BYTES + 1);
        let encoded = BASE64.encode(long.as_bytes());
        let body = format!("\x1b]7501;state=working:title={encoded}\x1b\\");
        assert!(scan(&[body.as_bytes()]).is_empty());
        // 含控制字符同样丢弃：base64("\n") = "Cg=="
        assert!(scan(&[b"\x1b]7501;state=working:title=Cg==\x1b\\"]).is_empty());
    }

    #[test]
    fn invalid_id_discards_report() {
        // 空段 / 非法字符 / 超层 / 超长全部整条丢弃
        for body in [
            "state=working:id=a//b",
            "state=working:id=a/b$c",
            "state=clear:id=bad id",
        ] {
            let full = format!("\x1b]7501;{body}\x1b\\");
            assert!(scan(&[full.as_bytes()]).is_empty(), "{body}");
        }
        let deep = (0..9)
            .map(|i| format!("s{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let full = format!("\x1b]7501;state=working:id={deep}\x1b\\");
        assert!(scan(&[full.as_bytes()]).is_empty());
        let long = "a".repeat(MAX_ID_LEN + 1);
        let full = format!("\x1b]7501;state=working:id={long}\x1b\\");
        assert!(scan(&[full.as_bytes()]).is_empty());
    }

    #[test]
    fn record_store_multi_and_subtree_clear() {
        let mut store = RecordStore::new();
        for body in [
            "state=working:app=deploy",
            "state=working:id=us-east:progress=40",
            "state=blocked:id=eu-west:kind=permission",
        ] {
            let update = parse_program_status(body).expect("parse");
            store.apply(update);
        }
        assert_eq!(store.records().len(), 3);
        // 聚合为 blocked
        let agg = store.aggregated().expect("agg");
        assert_eq!(agg.state, ProgramState::Blocked);
        // 子树清除：eu-west 及其子节点消失，其余保留
        let child = parse_program_status("state=working:id=eu-west/canary").expect("parse");
        store.apply(child);
        assert_eq!(store.records().len(), 4);
        store.apply(parse_program_status("state=clear:id=eu-west").expect("parse"));
        assert_eq!(store.records().len(), 2);
        // 无 id 清空全部
        store.apply(parse_program_status("state=clear").expect("parse"));
        assert_eq!(store.aggregated(), None);
        assert!(store.is_empty() || store.aggregated().is_none());
    }

    #[test]
    fn record_store_app_inheritance_and_priority() {
        let mut store = RecordStore::new();
        store.apply(parse_program_status("state=working:app=deploy").expect("parse"));
        store.apply(parse_program_status("state=working:id=us-east").expect("parse"));
        let agg = store.aggregated().expect("agg");
        // us-east 无 app 时继承根 app（最近更新优先，同级取最近）
        assert_eq!(agg.app.as_deref(), Some("deploy"));
        // blocked 抢占
        store.apply(parse_program_status("state=blocked:id=eu-west:kind=question").expect("parse"));
        let agg = store.aggregated().expect("agg");
        assert_eq!(agg.state, ProgramState::Blocked);
        assert_eq!(agg.app.as_deref(), Some("deploy"));
    }

    #[test]
    fn record_store_capacity_lru() {
        let mut store = RecordStore::new();
        for i in 0..(MAX_RECORDS_PER_PANE + 5) {
            let body = format!("state=working:id=task-{i}");
            store.apply(parse_program_status(&body).expect("parse"));
        }
        // 超限后仍为上限，且最早的不在
        assert_eq!(store.records().len(), MAX_RECORDS_PER_PANE);
        assert!(
            store
                .records()
                .iter()
                .all(|s| s.id.as_deref() != Some("task-0"))
        );
    }

    #[test]
    fn osc94_recognized_as_working_without_app() {
        let updates = scan(&[b"\x1b]9;4;1;40\x1b\\"]);
        assert_eq!(updates.len(), 1);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set, got {:?}", updates[0]);
        };
        assert_eq!(status.state, ProgramState::Working);
        assert_eq!(status.progress, Some(40));
        assert_eq!(status.source, ProgramSource::Osc94);
        assert_eq!(status.app, None);
    }

    #[test]
    fn osc94_error_and_clear_shadow_only() {
        let mut store = RecordStore::new();
        store.apply(parse_program_status("state=working:app=deploy").expect("parse"));
        // 9;4 到达只补进度
        let osc94 = scan(&[b"\x1b]9;4;1;77\x1b\\"]).pop().expect("94");
        store.apply(osc94);
        let agg = store.aggregated().expect("agg");
        assert_eq!(agg.app.as_deref(), Some("deploy"));
        assert_eq!(agg.progress, Some(77));
        // 9;4 发 0 只清影子，7501 树不受影响
        let clear94 = scan(&[b"\x1b]9;4;0;0\x1b\\"]).pop().expect("clear94");
        store.apply(clear94);
        let agg = store.aggregated().expect("agg");
        assert_eq!(agg.app.as_deref(), Some("deploy"));
        // 纯 9;4 无 7501 时有圈
        let mut lone = RecordStore::new();
        let only94 = scan(&[b"\x1b]9;4;1;40\x1b\\"]).pop().expect("94");
        lone.apply(only94);
        let _ = lone.aggregated().expect("lone agg");
    }

    #[test]
    fn osc94_takeover_by_7501() {
        let mut store = RecordStore::new();
        store.apply(scan(&[b"\x1b]9;4;1;40\x1b\\"]).pop().expect("94"));
        assert_eq!(
            store.aggregated().map(|s| s.state),
            Some(ProgramState::Working)
        );
        store.apply(parse_program_status("state=working:app=cargo:progress=10").expect("parse"));
        let agg = store.aggregated().expect("agg");
        assert_eq!(agg.app.as_deref(), Some("cargo"));
    }

    #[test]
    fn non_7501_osc_bypassed() {
        assert!(scan(&[b"\x1b]0;window title\x07"]).is_empty());
        assert!(scan(&[b"\x1b]133;A\x1b\\"]).is_empty());
        // 非 4 形态的 OSC 9 忽略且不污染树
        assert!(scan(&[b"\x1b]9;/tmp/plain\x07"]).is_empty());
        assert!(scan(&[b"\x1b]75011;state=working\x1b\\"]).is_empty());
    }

    #[test]
    fn oversize_sequence_discarded() {
        let mut seq = b"\x1b]7501;state=working:msg=".to_vec();
        seq.extend(std::iter::repeat_n(b'A', MAX_SEQUENCE_BYTES + 1));
        seq.extend_from_slice(b"\x1b\\");
        assert!(scan(&[&seq]).is_empty());
        // 解析器防御：直接喂超限 body 同样拒绝
        let body = "A".repeat(MAX_SEQUENCE_BYTES + 1);
        assert_eq!(parse_program_status(&body), None);
    }

    #[test]
    fn aborted_sequence_by_esc_does_not_leak_into_next() {
        // OSC 被中断后，紧随的 ESC ] 7501 仍应正常识别
        let updates = scan(&[b"\x1b]7501;state=working\x1b[2J\x1b]7501;state=done\x1b\\"]);
        assert_eq!(updates, vec![set(ProgramState::Done)]);
    }

    #[test]
    fn body_over_limit_stops_buffering_but_stream_stays_aligned() {
        // 超限报告被丢弃，但其后的合法报告仍能识别（流不丢位）
        let mut seq = b"\x1b]7501;".to_vec();
        seq.extend(std::iter::repeat_n(b'x', MAX_SEQUENCE_BYTES * 2));
        seq.extend_from_slice(b"\x1b\\\x1b]7501;state=idle\x1b\\");
        assert_eq!(scan(&[&seq]), vec![set(ProgramState::Idle)]);
    }

    #[test]
    fn app_charset_and_length() {
        let updates = scan(&[b"\x1b]7501;state=working:app=claude-code\x1b\\"]);
        assert!(
            matches!(&updates[0], StatusUpdate::Set(s) if s.app.as_deref() == Some("claude-code"))
        );
        // 非法字符 / 超长：视为缺失
        let updates = scan(&[b"\x1b]7501;state=working:app=my.app,1\x1b\\"]);
        assert!(matches!(&updates[0], StatusUpdate::Set(s) if s.app.is_none()));
        let long_app = "a".repeat(33);
        let updates =
            scan(&[&format!("\x1b]7501;state=working:app={long_app}\x1b\\").into_bytes()]);
        assert!(matches!(&updates[0], StatusUpdate::Set(s) if s.app.is_none()));
    }

    #[test]
    fn whitespace_around_pairs_is_trimmed() {
        let updates = scan(&[b"\x1b]7501; state = working : app = cargo \x1b\\"]);
        let StatusUpdate::Set(status) = &updates[0] else {
            panic!("expected Set");
        };
        assert_eq!(status.state, ProgramState::Working);
        assert_eq!(status.app.as_deref(), Some("cargo"));
    }
}
