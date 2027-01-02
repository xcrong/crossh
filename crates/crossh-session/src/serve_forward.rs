//! daemon 端口转发连接处理：打开回环目标、双向帧转发与方向性半关闭。

use std::io;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::protocol::{FORWARD_CHUNK, ForwardOpenRequest, MessageKind};
use crate::serve::{ConnWriter, err_payload, send_frame};

/// 端口转发激活状态：目标是 daemon 回环 `127.0.0.1:<port>`。
pub(crate) struct ForwardState {
    /// 客户端 → 目标方向的写半端；收到 `ForwardClose` 后置空（方向性半关闭）。
    pub(crate) target_write: Option<tokio::net::tcp::OwnedWriteHalf>,
    /// 目标 → 客户端方向的读任务；连接结束/出错时 abort。
    pub(crate) reader_task: tokio::task::JoinHandle<()>,
}

/// 连接断开时清理转发状态：停目标读任务并关闭目标写半端。
pub(crate) fn cleanup(forward: &mut Option<ForwardState>) {
    if let Some(forward) = forward.take() {
        forward.reader_task.abort();
        drop(forward.target_write);
    }
}

pub(crate) async fn handle_forward_open(
    allowed: bool,
    dedicated: bool,
    forward_slot: &mut Option<ForwardState>,
    writer: &Arc<Mutex<ConnWriter>>,
    payload: &[u8],
) -> io::Result<()> {
    if !allowed {
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload(
                "capability_required",
                "port-forward-v1 capability not negotiated",
            ),
        )
        .await;
    }
    if !dedicated || forward_slot.is_some() {
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload("bad_request", "forward requires a dedicated connection"),
        )
        .await;
    }
    let req: ForwardOpenRequest = match serde_json::from_slice(payload) {
        Ok(req) => req,
        Err(_) => {
            return send_frame(
                writer,
                MessageKind::Error,
                &err_payload("bad_request", "malformed forward open"),
            )
            .await;
        }
    };
    if req.port == 0 {
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload("bad_request", "forward port must be non-zero"),
        )
        .await;
    }
    let target = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::TcpStream::connect(("127.0.0.1", req.port)),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        _ => {
            return send_frame(
                writer,
                MessageKind::Error,
                &err_payload(
                    "forward_connect_failed",
                    "cannot connect to daemon loopback port",
                ),
            )
            .await;
        }
    };
    let _ = target.set_nodelay(true);
    let (mut target_read, target_write) = target.into_split();
    // 先回 `ForwardOpened`，后续读任务写 `ForwardData` 与它共享同一有序 writer。
    send_frame(writer, MessageKind::ForwardOpened, &[]).await?;
    let writer_task = writer.clone();
    let reader_task = tokio::spawn(async move {
        let mut buf = vec![0u8; FORWARD_CHUNK];
        loop {
            match target_read.read(&mut buf).await {
                Ok(0) => {
                    let _ = send_frame(&writer_task, MessageKind::ForwardClose, &[]).await;
                    break;
                }
                Ok(n) => {
                    if send_frame(&writer_task, MessageKind::ForwardData, &buf[..n])
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(_) => {
                    let _ = send_frame(&writer_task, MessageKind::ForwardClose, &[]).await;
                    break;
                }
            }
        }
    });
    *forward_slot = Some(ForwardState {
        target_write: Some(target_write),
        reader_task,
    });
    Ok(())
}

pub(crate) async fn handle_forward_data(
    forward_slot: &mut Option<ForwardState>,
    writer: &Arc<Mutex<ConnWriter>>,
    payload: &[u8],
) -> io::Result<()> {
    let Some(forward) = forward_slot.as_mut() else {
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload("bad_request", "no active forward connection"),
        )
        .await;
    };
    let Some(target) = forward.target_write.as_mut() else {
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload("bad_request", "forward write direction already closed"),
        )
        .await;
    };
    if payload.is_empty() {
        return Ok(());
    }
    if target.write_all(payload).await.is_err() {
        forward.target_write = None;
        forward.reader_task.abort();
        return send_frame(
            writer,
            MessageKind::Error,
            &err_payload("forward_io", "remote target write failed"),
        )
        .await;
    }
    Ok(())
}

pub(crate) async fn handle_forward_close(
    forward_slot: &mut Option<ForwardState>,
) -> io::Result<()> {
    if let Some(forward) = forward_slot.as_mut()
        && let Some(mut target) = forward.target_write.take()
    {
        let _ = target.shutdown().await;
    }
    Ok(())
}
