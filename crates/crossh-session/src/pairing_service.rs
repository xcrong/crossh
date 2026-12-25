//! 临时 4 位配对码服务客户端。
//!
//! 配对码保存在 `crossh.xcrong.me` Worker 的 Durable Object 中：daemon 侧把
//! 当前配对串发布成 4 位码（3 分钟有效），客户端凭码换回配对串。传输固定走
//! HTTPS，服务地址可用 `CROSSH_PAIR_SERVICE_URL` 覆盖（仅用于本地开发/测试）。

use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::remote::Pairing;

/// 配对码有效期（秒），与 Worker 端保持一致。
pub const PAIR_CODE_TTL_SECS: u64 = 180;

const SERVICE_URL_ENV: &str = "CROSSH_PAIR_SERVICE_URL";
const DEFAULT_SERVICE_URL: &str = "https://crossh.xcrong.me";
const DEVICE_ID_FILE: &str = "device_id";
const DEVICE_ID_LOCK_FILE: &str = ".device_id-cleanup.lock";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingServiceError {
    InvalidCode,
    InvalidUri(String),
    InvalidRequest(String),
    NotFound,
    RateLimited,
    Unavailable,
    Http(u16),
    Network(String),
    Storage(String),
    InvalidResponse(String),
}

impl fmt::Display for PairingServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCode => f.write_str("pairing code must be 4 digits"),
            Self::InvalidUri(message) => write!(f, "invalid pairing URI: {message}"),
            Self::InvalidRequest(message) => {
                write!(f, "pairing service rejected request: {message}")
            }
            Self::NotFound => f.write_str("pairing code not found or expired"),
            Self::RateLimited => f.write_str("pairing service rate limited; try again later"),
            Self::Unavailable => f.write_str("pairing service unavailable"),
            Self::Http(status) => write!(f, "pairing service returned HTTP {status}"),
            Self::Network(message) => write!(f, "pairing service request failed: {message}"),
            Self::Storage(message) => write!(f, "local device identity failed: {message}"),
            Self::InvalidResponse(message) => {
                write!(f, "invalid pairing service response: {message}")
            }
        }
    }
}

impl std::error::Error for PairingServiceError {}

/// 服务端生成的 4 位配对码与过期时间。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingCode {
    pub code: String,
    pub expires_at_unix_ms: u64,
    pub expires_in_seconds: u64,
}

/// 是否为合法的 4 位数字配对码（保留前导零）。
pub fn is_valid_pair_code(code: &str) -> bool {
    code.len() == 4 && code.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn is_valid_device_id(id: &str) -> bool {
    (16..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// 本机稳定匿名设备标识：首次生成后持久化到配置根 `device_id`，后续不变。
pub fn local_device_id() -> io::Result<String> {
    let root = crossh_core::config::config_root()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config root"))?;
    device_id_in(&root)
}

pub fn device_id_in(root: &Path) -> io::Result<String> {
    let path = root.join(DEVICE_ID_FILE);
    std::fs::create_dir_all(root)?;
    crossh_core::config::restrict_dir(root)?;
    for _ in 0..100 {
        match read_device_id_file(&path)? {
            DeviceIdFile::Valid(id) => return Ok(id),
            DeviceIdFile::Missing => {
                let id = generate_device_id();
                if claim_device_id(root, &path, &id)? {
                    return Ok(id);
                }
            }
            DeviceIdFile::Invalid => {
                if let Some(lock) = try_acquire_cleanup_lock(root)? {
                    let result = (|| -> io::Result<Option<String>> {
                        match read_device_id_file(&path)? {
                            DeviceIdFile::Valid(id) => Ok(Some(id)),
                            DeviceIdFile::Missing | DeviceIdFile::Invalid => {
                                log::warn!(
                                    "pairing service: invalid device_id file at {}; regenerating",
                                    path.display()
                                );
                                match std::fs::remove_file(&path) {
                                    Ok(()) => {}
                                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                                    Err(error) => return Err(error),
                                }
                                let id = generate_device_id();
                                if claim_device_id(root, &path, &id)? {
                                    Ok(Some(id))
                                } else {
                                    Ok(None)
                                }
                            }
                        }
                    })();
                    drop(lock);
                    let _ = std::fs::remove_file(root.join(DEVICE_ID_LOCK_FILE));
                    if let Some(id) = result? {
                        return Ok(id);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
    }
    match read_device_id_file(&path)? {
        DeviceIdFile::Valid(id) => Ok(id),
        _ => Err(io::Error::other("device id creation raced")),
    }
}

enum DeviceIdFile {
    Valid(String),
    Missing,
    Invalid,
}

fn read_device_id_file(path: &Path) -> io::Result<DeviceIdFile> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DeviceIdFile::Missing);
        }
        Err(error) => return Err(error),
    };
    let id = text.trim();
    if is_valid_device_id(id) {
        Ok(DeviceIdFile::Valid(id.to_string()))
    } else {
        Ok(DeviceIdFile::Invalid)
    }
}

fn try_acquire_cleanup_lock(root: &Path) -> io::Result<Option<std::fs::File>> {
    let path = root.join(DEVICE_ID_LOCK_FILE);
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let stale = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(5));
            if stale {
                let _ = std::fs::remove_file(&path);
            }
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// 以临时文件 + 硬链接原子抢占设备 ID，避免并发首次启动互相覆盖。
fn claim_device_id(root: &Path, path: &Path, id: &str) -> io::Result<bool> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).expect("getrandom failed");
    let tmp = root.join(format!(".device_id-{}.tmp", hex::encode(suffix)));
    let write_result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
        crossh_core::config::restrict_file(&tmp)?;
        Ok(())
    })();
    let result = match write_result {
        Ok(()) => match std::fs::hard_link(&tmp, path) {
            Ok(()) => {
                let _ = crossh_core::config::sync_dir(root);
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    let _ = std::fs::remove_file(&tmp);
    result
}

fn generate_device_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("getrandom failed");
    hex::encode(bytes)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateRequest<'a> {
    uri: &'a str,
    device_id: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateResponse {
    code: String,
    expires_at: u64,
    #[serde(default)]
    expires_in_seconds: u64,
}

#[derive(Serialize)]
struct RedeemRequest<'a> {
    code: &'a str,
}

#[derive(Deserialize)]
struct RedeemResponse {
    uri: String,
}

#[derive(Deserialize)]
struct ErrorResponse {
    error: String,
}

fn rejected_request(text: &str) -> PairingServiceError {
    let message = serde_json::from_str::<ErrorResponse>(text)
        .map(|body| body.error)
        .unwrap_or_else(|_| "invalid_request".to_string());
    PairingServiceError::InvalidRequest(message)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Endpoint {
    tls: bool,
    host: String,
    port: u16,
}

impl Endpoint {
    fn authority(&self) -> String {
        let default_port = if self.tls { 443 } else { 80 };
        if self.port == default_port {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn connect_host(&self) -> &str {
        self.host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(&self.host)
    }
}

fn is_valid_endpoint_host(host: &str) -> bool {
    if let Some(inner) = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
    {
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.'));
    }
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

fn parse_endpoint(raw: &str) -> Option<Endpoint> {
    parse_endpoint_with(raw, cfg!(debug_assertions))
}

fn parse_endpoint_with(raw: &str, allow_loopback_http: bool) -> Option<Endpoint> {
    let (scheme, rest) = raw.split_once("://")?;
    let tls = match scheme {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host.to_string(), port.parse::<u16>().ok()?),
        None => (rest.to_string(), if tls { 443 } else { 80 }),
    };
    if !is_valid_endpoint_host(&host) {
        return None;
    }
    // 发布构建只接受 https；调试/测试仅允许回环 http mock。
    if !tls && !(allow_loopback_http && is_loopback_host(&host)) {
        return None;
    }
    Some(Endpoint {
        tls,
        host,
        port: if port == 0 { return None } else { port },
    })
}

fn endpoint() -> Result<Endpoint, PairingServiceError> {
    let raw = std::env::var(SERVICE_URL_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_SERVICE_URL.to_string());
    parse_endpoint(&raw)
        .ok_or_else(|| PairingServiceError::Network(format!("invalid service URL {raw}")))
}

fn tls_connector() -> Result<TlsConnector, PairingServiceError> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let config = CONFIG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        let result = rustls_native_certs::load_native_certs();
        for cert in result.certs {
            let _ = roots.add(cert);
        }
        if roots.is_empty() {
            log::warn!("pairing service: no native root certificates loaded");
        }
        Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("rustls supports TLS 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth(),
        )
    });
    Ok(TlsConnector::from(config.clone()))
}

async fn exchange<S>(
    mut stream: S,
    authority: &str,
    path: &str,
    body: &str,
) -> io::Result<(u16, String)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let read = stream.read(&mut buf).await?;
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..read]);
        if raw.len() > MAX_RESPONSE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response too large",
            ));
        }
    }
    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> io::Result<(u16, String)> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed HTTP response"))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing HTTP status"))?;
    let chunked = lines.any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body_bytes = &raw[split + 4..];
    let decoded = if chunked {
        decode_chunked(body_bytes)?
    } else {
        body_bytes.to_vec()
    };
    Ok((status, String::from_utf8_lossy(&decoded).into_owned()))
}

fn decode_chunked(mut raw: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = raw
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad chunk header"))?;
        let line = std::str::from_utf8(&raw[..line_end])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk header"))?;
        let size_text = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
        raw = &raw[line_end + 2..];
        if size == 0 {
            break;
        }
        let chunk_len = size
            .checked_add(2)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
        if raw.len() < chunk_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated chunk body",
            ));
        }
        out.extend_from_slice(&raw[..size]);
        if &raw[size..chunk_len] != b"\r\n" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bad chunk terminator",
            ));
        }
        raw = &raw[chunk_len..];
    }
    Ok(out)
}

async fn post_json(path: &str, body: &str) -> Result<(u16, String), PairingServiceError> {
    let endpoint = endpoint()?;
    let request = async {
        let tcp = TcpStream::connect((endpoint.connect_host(), endpoint.port)).await?;
        let _ = tcp.set_nodelay(true);
        let authority = endpoint.authority();
        if endpoint.tls {
            let name = rustls::pki_types::ServerName::try_from(endpoint.connect_host().to_string())
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
            let stream = tls_connector()
                .map_err(|error| io::Error::other(error.to_string()))?
                .connect(name, tcp)
                .await?;
            exchange(stream, &authority, path, body).await
        } else {
            exchange(tcp, &authority, path, body).await
        }
    };
    let (status, text) = tokio::time::timeout(REQUEST_TIMEOUT, request)
        .await
        .map_err(|_| PairingServiceError::Network("request timed out".to_string()))?
        .map_err(|error| PairingServiceError::Network(error.to_string()))?;
    Ok((status, text))
}

/// 发布配对串并取回 3 分钟有效的 4 位配对码。
pub async fn publish_pairing_code(uri: &str) -> Result<PairingCode, PairingServiceError> {
    let pairing = Pairing::parse(uri.trim())
        .map_err(|error| PairingServiceError::InvalidUri(error.to_string()))?;
    let device_id =
        local_device_id().map_err(|error| PairingServiceError::Storage(error.to_string()))?;
    let canonical = pairing.format();
    let body = serde_json::to_string(&CreateRequest {
        uri: &canonical,
        device_id: &device_id,
    })
    .map_err(|error| PairingServiceError::InvalidResponse(error.to_string()))?;
    let (status, text) = post_json("/api/pair", &body).await?;
    match status {
        200 => {}
        400 => return Err(rejected_request(&text)),
        429 => return Err(PairingServiceError::RateLimited),
        503 => return Err(PairingServiceError::Unavailable),
        other => return Err(PairingServiceError::Http(other)),
    }
    let response: CreateResponse = serde_json::from_str(&text)
        .map_err(|error| PairingServiceError::InvalidResponse(error.to_string()))?;
    if !is_valid_pair_code(&response.code) {
        return Err(PairingServiceError::InvalidResponse(
            "bad pairing code".to_string(),
        ));
    }
    Ok(PairingCode {
        code: response.code,
        expires_at_unix_ms: response.expires_at,
        expires_in_seconds: if response.expires_in_seconds == 0 {
            PAIR_CODE_TTL_SECS
        } else {
            response.expires_in_seconds
        },
    })
}

/// 用 4 位配对码兑换配对串；兑换成功后服务端立即作废该码。
pub async fn redeem_pairing_code(code: &str) -> Result<Pairing, PairingServiceError> {
    let code = code.trim();
    if !is_valid_pair_code(code) {
        return Err(PairingServiceError::InvalidCode);
    }
    let body = serde_json::to_string(&RedeemRequest { code })
        .map_err(|error| PairingServiceError::InvalidResponse(error.to_string()))?;
    let (status, text) = post_json("/api/pair/redeem", &body).await?;
    match status {
        200 => {}
        400 => return Err(rejected_request(&text)),
        404 => return Err(PairingServiceError::NotFound),
        429 => return Err(PairingServiceError::RateLimited),
        503 => return Err(PairingServiceError::Unavailable),
        other => return Err(PairingServiceError::Http(other)),
    }
    let response: RedeemResponse = serde_json::from_str(&text)
        .map_err(|error| PairingServiceError::InvalidResponse(error.to_string()))?;
    Pairing::parse(&response.uri)
        .map_err(|error| PairingServiceError::InvalidResponse(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_code_validation_requires_four_digits() {
        assert!(is_valid_pair_code("0000"));
        assert!(is_valid_pair_code("1234"));
        assert!(!is_valid_pair_code("123"));
        assert!(!is_valid_pair_code("12345"));
        assert!(!is_valid_pair_code("12a4"));
        assert!(!is_valid_pair_code("１２３４"));
    }

    #[test]
    fn device_id_is_stable_and_persisted_in_config_root() {
        let dir = std::env::temp_dir().join(format!(
            "crossh-device-id-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let first = device_id_in(&dir).unwrap();
        let second = device_id_in(&dir).unwrap();
        assert_eq!(first, second);
        assert!(is_valid_device_id(&first));
        assert!(dir.join(DEVICE_ID_FILE).is_file());
        assert!(!is_valid_device_id("short"));
        assert!(!is_valid_device_id("has space and much longer than limit"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_id_corrupt_file_is_regenerated() {
        let dir = std::env::temp_dir().join(format!(
            "crossh-device-id-corrupt-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(DEVICE_ID_FILE), "bad id").unwrap();
        let id = device_id_in(&dir).unwrap();
        assert!(is_valid_device_id(&id));
        assert_eq!(
            std::fs::read_to_string(dir.join(DEVICE_ID_FILE))
                .unwrap()
                .trim(),
            id
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_id_concurrent_first_start_converges() {
        use std::sync::{Arc, Barrier};

        let dir = std::env::temp_dir().join(format!(
            "crossh-device-id-concurrent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let root = dir.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                device_id_in(&root).unwrap()
            }));
        }
        let ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(ids.iter().all(|id| id == &ids[0]));
        assert_eq!(
            std::fs::read_to_string(dir.join(DEVICE_ID_FILE))
                .unwrap()
                .trim(),
            ids[0]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn endpoint_parsing_defaults_and_overrides() {
        assert_eq!(
            parse_endpoint("https://crossh.xcrong.me").unwrap(),
            Endpoint {
                tls: true,
                host: "crossh.xcrong.me".into(),
                port: 443,
            }
        );
        assert_eq!(
            parse_endpoint("http://127.0.0.1:8788/").unwrap(),
            Endpoint {
                tls: false,
                host: "127.0.0.1".into(),
                port: 8788,
            }
        );
        let ipv6 = parse_endpoint("https://[::1]:8443").unwrap();
        assert_eq!(ipv6.connect_host(), "::1");
        assert_eq!(ipv6.authority(), "[::1]:8443");
        assert_eq!(
            ipv6,
            Endpoint {
                tls: true,
                host: "[::1]".into(),
                port: 8443,
            }
        );
        assert!(parse_endpoint("ftp://host").is_none());
        assert!(parse_endpoint("https://host:0").is_none());
        assert!(parse_endpoint("https://host/path").is_none());
        assert!(parse_endpoint("https://host\r\nX:443").is_none());
        assert!(parse_endpoint_with("http://example.com", true).is_none());
        assert!(parse_endpoint_with("http://127.0.0.1:8788", false).is_none());
        assert!(parse_endpoint_with("http://127.0.0.1:8788", true).is_some());
    }

    #[test]
    fn parses_content_length_and_chunked_http_responses() {
        let (status, body) =
            parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{\"ok\":1}").unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "{\"ok\":1}");

        let chunked =
            b"HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(chunked).unwrap();
        assert_eq!(status, 404);
        assert_eq!(body, "hello");

        let overflow = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n";
        assert!(parse_http_response(overflow).is_err());
    }
}
