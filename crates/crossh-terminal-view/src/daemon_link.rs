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
    Create { cwd: PathBuf, cols: u16, rows: u16 },
    Attach { id: String },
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
