//! 局域网直连的信任边界集成测试：TLS 指纹、令牌握手与远程 Shutdown 拒绝。

use std::sync::Arc;

use crossh_session::handshake::{
    ErrorPayload, HandshakeRequest, PROTOCOL_VERSION, verify_handshake,
};
use crossh_session::protocol::{MessageKind, decode_frame, encode_frame};
use crossh_session::remote::{self, Pairing};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> (MessageKind, Vec<u8>) {
    let mut head = [0u8; 5];
    r.read_exact(&mut head).await.unwrap();
    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let mut rest = vec![0u8; len - 1];
    r.read_exact(&mut rest).await.unwrap();
    let mut full = Vec::with_capacity(4 + len);
    full.extend_from_slice(&head[..4]);
    full.push(head[4]);
    full.extend_from_slice(&rest);
    decode_frame(&full).unwrap()
}

async fn send_frame<W: tokio::io::AsyncWrite + Unpin>(
    w: &mut W,
    kind: MessageKind,
    payload: &[u8],
) {
    w.write_all(&encode_frame(kind, payload).unwrap())
        .await
        .unwrap();
}

/// 启动一个最小 LAN TLS daemon：校验版本与令牌，拒绝远端 Shutdown。
async fn spawn_lan_daemon(token: String, tls: Arc<rustls::ServerConfig>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                break;
            };
            let token = token.clone();
            let tls = tls.clone();
            tokio::spawn(async move {
                let Ok(stream) = remote::accept_server_stream(sock, &tls).await else {
                    return;
                };
                let (mut r, mut w) = tokio::io::split(stream);
                let (kind, payload) = read_frame(&mut r).await;
                if kind != MessageKind::Hello {
                    return;
                }
                let hello: HandshakeRequest = serde_json::from_slice(&payload).unwrap();
                match verify_handshake(
                    &hello,
                    PROTOCOL_VERSION,
                    &token,
                    &["workspace-v1".to_string()],
                    42,
                ) {
                    Ok(ok) => {
                        send_frame(
                            &mut w,
                            MessageKind::Welcome,
                            &serde_json::to_vec(&ok).unwrap(),
                        )
                        .await;
                    }
                    Err(error) => {
                        let body = serde_json::to_vec(&ErrorPayload {
                            code: "handshake".to_string(),
                            message: error.to_string(),
                        })
                        .unwrap();
                        send_frame(&mut w, MessageKind::Error, &body).await;
                        return;
                    }
                }
                loop {
                    let Ok((kind, _)) =
                        tokio::time::timeout(std::time::Duration::from_secs(5), async {
                            read_frame(&mut r).await
                        })
                        .await
                    else {
                        break;
                    };
                    match kind {
                        MessageKind::Shutdown => {
                            let body = serde_json::to_vec(&ErrorPayload {
                                code: "shutdown_local_only".to_string(),
                                message: "shutdown is only allowed from loopback".to_string(),
                            })
                            .unwrap();
                            send_frame(&mut w, MessageKind::Error, &body).await;
                        }
                        MessageKind::List => {
                            let body = serde_json::to_vec(&crossh_session::protocol::ListReply {
                                sessions: Vec::new(),
                            })
                            .unwrap();
                            send_frame(&mut w, MessageKind::Listed, &body).await;
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    port
}

#[tokio::test]
async fn lan_tls_pairing_accepts_token_and_rejects_remote_shutdown() {
    let cred = remote::generate_credentials(remote::DEFAULT_LAN_PORT).unwrap();
    let tls = remote::server_tls_config(&cred).unwrap();
    let port = spawn_lan_daemon(cred.token.clone(), tls).await;
    let pairing = Pairing {
        host: "127.0.0.1".into(),
        port,
        fingerprint: cred.fingerprint().unwrap(),
        token: cred.token.clone(),
    };
    let mut client = crossh_session::Client::connect_to(&pairing.addr())
        .await
        .unwrap();
    assert!(client.list().await.unwrap().is_empty());

    // 远端 Shutdown 返回固定错误码且连接存活。
    let stream = remote::connect_stream(&pairing.addr()).await.unwrap();
    let (mut r, mut w) = tokio::io::split(stream);
    let hello = HandshakeRequest {
        version: PROTOCOL_VERSION,
        capabilities: Vec::new(),
        token: cred.token.clone(),
    };
    send_frame(
        &mut w,
        MessageKind::Hello,
        &serde_json::to_vec(&hello).unwrap(),
    )
    .await;
    assert_eq!(read_frame(&mut r).await.0, MessageKind::Welcome);
    send_frame(&mut w, MessageKind::Shutdown, &[]).await;
    let (kind, payload) = read_frame(&mut r).await;
    assert_eq!(kind, MessageKind::Error);
    let err: ErrorPayload = serde_json::from_slice(&payload).unwrap();
    assert_eq!(err.code, "shutdown_local_only");
    send_frame(&mut w, MessageKind::List, &[]).await;
    assert_eq!(read_frame(&mut r).await.0, MessageKind::Listed);
}

#[tokio::test]
async fn wrong_fingerprint_is_rejected_before_hello() {
    let cred = remote::generate_credentials(remote::DEFAULT_LAN_PORT).unwrap();
    let tls = remote::server_tls_config(&cred).unwrap();
    let port = spawn_lan_daemon(cred.token.clone(), tls).await;
    let wrong = Pairing {
        host: "127.0.0.1".into(),
        port,
        fingerprint: remote::new_token(),
        token: cred.token.clone(),
    };
    let error = crossh_session::Client::connect_to(&wrong.addr())
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("remote_cert_mismatch"),
        "got: {error}"
    );
}

#[tokio::test]
async fn wrong_token_gets_fixed_rejection_without_session_info() {
    let cred = remote::generate_credentials(remote::DEFAULT_LAN_PORT).unwrap();
    let tls = remote::server_tls_config(&cred).unwrap();
    let port = spawn_lan_daemon(cred.token.clone(), tls).await;
    let addr = Pairing {
        host: "127.0.0.1".into(),
        port,
        fingerprint: cred.fingerprint().unwrap(),
        token: remote::new_token(),
    }
    .addr();
    let error = crossh_session::Client::connect_to(&addr)
        .await
        .err()
        .unwrap();
    let text = error.to_string();
    assert!(text.contains("handshake rejected"), "got: {text}");
    assert!(!text.contains(&cred.token), "token leaked");
    assert!(!text.contains("session"), "session info leaked");
}

#[test]
fn credentials_clear_and_pairing_roundtrip() {
    let dir = std::env::temp_dir().join(format!("crossh-lan-creds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cred = remote::generate_credentials(remote::DEFAULT_LAN_PORT).unwrap();
    remote::save_daemon_credentials_in(&dir, &cred).unwrap();
    let rotated = remote::generate_credentials(remote::DEFAULT_LAN_PORT).unwrap();
    remote::save_daemon_credentials_in(&dir, &rotated).unwrap();
    assert!(dir.join("daemon/remote/state.toml.bak").is_file());
    assert_eq!(
        remote::load_daemon_credentials_in(&dir),
        Some(rotated.clone())
    );
    let pair = rotated.pairing("192.168.0.101").unwrap();
    assert_eq!(Pairing::parse(&pair.format()).unwrap(), pair);
    remote::clear_daemon_credentials_in(&dir).unwrap();
    assert_eq!(remote::load_daemon_credentials_in(&dir), None);
    assert!(!dir.join("daemon/remote/state.toml.bak").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
