//! 配对码服务客户端：经本地 HTTP mock 验证请求路径、设备标识与兑换往返。

use crossh_session::pairing_service::{
    PairingServiceError, is_valid_pair_code, publish_pairing_code, redeem_pairing_code,
};
use crossh_session::remote::Pairing;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn read_request(stream: &mut TcpStream) -> (String, String) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    let header_end = loop {
        let read = stream.read(&mut buf).await.unwrap();
        assert!(read > 0, "connection closed before headers");
        raw.extend_from_slice(&buf[..read]);
        if let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let path = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or_default()
        .to_string();
    let content_length = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse::<usize>().ok())
        })
        .unwrap_or_default();
    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut buf).await.unwrap();
        assert!(read > 0, "connection closed before body");
        body.extend_from_slice(&buf[..read]);
    }
    body.truncate(content_length);
    (path, String::from_utf8_lossy(&body).into_owned())
}

async fn serve_json(listener: &TcpListener, status: &str, body: String) -> (String, String) {
    let (mut stream, _) = listener.accept().await.unwrap();
    let request = read_request(&mut stream).await;
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(reply.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    request
}

#[cfg(debug_assertions)]
#[tokio::test]
#[serial_test::file_serial(crossh_env)]
async fn publishes_and_redeems_code_over_http_service() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = std::env::temp_dir().join(format!("crossh-pair-service-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config);
    // SAFETY: 本测试用串行锁隔离环境变量，且无其他线程在读写该变量。
    unsafe {
        std::env::set_var(
            "CROSSH_PAIR_SERVICE_URL",
            format!("http://127.0.0.1:{port}"),
        );
        std::env::set_var("CROSSH_CONFIG_DIR", &config);
    }
    let uri = Pairing {
        host: "192.168.1.5".into(),
        port: 42731,
        fingerprint: "a".repeat(64),
        token: "b".repeat(64),
    };
    let expected_uri = uri.format();
    let redeem_body = format!(r#"{{"uri":"{expected_uri}"}}"#);
    let server = tokio::spawn(async move {
        let requests = vec![
            serve_json(
                &listener,
                "200 OK",
                r#"{"code":"0123","expiresAt":1760000000000,"expiresInSeconds":180}"#.to_string(),
            )
            .await,
            serve_json(
                &listener,
                "200 OK",
                r#"{"code":"0456","expiresAt":1760000000000,"expiresInSeconds":180}"#.to_string(),
            )
            .await,
            serve_json(&listener, "200 OK", redeem_body).await,
            serve_json(
                &listener,
                "404 Not Found",
                r#"{"error":"not_found"}"#.to_string(),
            )
            .await,
            serve_json(
                &listener,
                "400 Bad Request",
                r#"{"error":"invalid_request"}"#.to_string(),
            )
            .await,
            serve_json(
                &listener,
                "429 Too Many Requests",
                r#"{"error":"rate_limited"}"#.to_string(),
            )
            .await,
            serve_json(
                &listener,
                "503 Service Unavailable",
                r#"{"error":"service_unavailable"}"#.to_string(),
            )
            .await,
            serve_json(
                &listener,
                "200 OK",
                r#"{"uri":"not-a-pairing-uri"}"#.to_string(),
            )
            .await,
        ];
        requests
    });

    let code = publish_pairing_code(&expected_uri).await.unwrap();
    assert_eq!(code.code, "0123");
    assert_eq!(code.expires_in_seconds, 180);
    assert!(is_valid_pair_code(&code.code));
    let second = publish_pairing_code(&expected_uri).await.unwrap();
    assert_eq!(second.code, "0456");

    let pairing = redeem_pairing_code("0123").await.unwrap();
    assert_eq!(pairing, uri);
    let error = redeem_pairing_code("9999").await.unwrap_err();
    assert_eq!(error, PairingServiceError::NotFound);

    let invalid_request = publish_pairing_code(&expected_uri).await.unwrap_err();
    assert_eq!(
        invalid_request,
        PairingServiceError::InvalidRequest("invalid_request".to_string())
    );
    let rate_limited = publish_pairing_code(&expected_uri).await.unwrap_err();
    assert_eq!(rate_limited, PairingServiceError::RateLimited);
    let unavailable = publish_pairing_code(&expected_uri).await.unwrap_err();
    assert_eq!(unavailable, PairingServiceError::Unavailable);
    let invalid_response = redeem_pairing_code("0123").await.unwrap_err();
    assert!(matches!(
        invalid_response,
        PairingServiceError::InvalidResponse(_)
    ));

    let requests = server.await.unwrap();
    let device_id = std::fs::read_to_string(config.join("device_id")).unwrap();
    let device_id = device_id.trim();
    assert_eq!(requests[0].0, "/api/pair");
    assert_eq!(requests[1].0, "/api/pair");
    assert!(requests[0].1.contains(&expected_uri));
    assert!(
        requests[0]
            .1
            .contains(&format!(r#""deviceId":"{device_id}""#))
    );
    assert_eq!(requests[0].1, requests[1].1);
    assert_eq!(requests[2].0, "/api/pair/redeem");
    assert!(requests[2].1.contains("0123"));
    assert_eq!(requests[3].0, "/api/pair/redeem");
    assert!(requests[3].1.contains("9999"));
    assert_eq!(requests.len(), 8);
    for request in &requests[4..7] {
        assert_eq!(request.0, "/api/pair");
        assert!(request.1.contains(&expected_uri));
    }
    assert_eq!(requests[7].0, "/api/pair/redeem");
    // SAFETY: 只在本测试持有的串行区间内清理环境变量。
    unsafe {
        std::env::remove_var("CROSSH_PAIR_SERVICE_URL");
        std::env::remove_var("CROSSH_CONFIG_DIR");
    }
    let _ = std::fs::remove_dir_all(&config);
}
