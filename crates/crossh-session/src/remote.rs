//! 局域网直连的配对、凭证与 TLS 传输。
//!
//! 协议帧与 `Hello` 令牌握手保持不变；本模块只负责「连到哪台 daemon」与
//! 「TLS 之上承载既有帧流」。配置根统一走 `crossh_core::config::config_root()`，
//! 因此 `CROSSH_CONFIG_DIR` 可隔离测试与真实用户数据。

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};

use crate::instance::DaemonAddr;

/// 局域网默认监听端口；不允许端口 0（配对串需要稳定端口）。
pub const DEFAULT_LAN_PORT: u16 = 42731;

/// TLS SNI 固定值：身份由证书指纹确定，不依赖 DNS 名称。
const TLS_SERVER_NAME: &str = "crossh-remote";

/// 生成 256-bit 密码学随机令牌（64 位小写十六进制）。
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("getrandom failed");
    hex::encode(bytes)
}

/// 证书 DER 的 SHA-256 小写十六进制指纹。
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// 常量时间字节比较（用于指纹与令牌校验）。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 配对串：`crossh-remote://<host>:<port>#<64hex-fingerprint>@<64hex-token>`。
#[derive(Clone, PartialEq, Eq)]
pub struct Pairing {
    pub host: String,
    pub port: u16,
    /// 服务端 TLS 证书 DER 的 SHA-256。
    pub fingerprint: String,
    pub token: String,
}

impl fmt::Debug for Pairing {
    /// 手写脱敏：配对串含令牌，Debug 不打印原文。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pairing")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("fingerprint", &"<redacted>")
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingError(pub String);

impl fmt::Display for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PairingError {}

impl Pairing {
    pub fn format(&self) -> String {
        format!(
            "crossh-remote://{}:{}#{}@{}",
            self.host, self.port, self.fingerprint, self.token
        )
    }

    pub fn parse(text: &str) -> Result<Self, PairingError> {
        let err = |msg: &str| PairingError(format!("invalid pairing URI: {msg}"));
        let rest = text
            .strip_prefix("crossh-remote://")
            .ok_or_else(|| err("expected crossh-remote:// prefix"))?;
        let (authority, secret) = rest.split_once('#').ok_or_else(|| err("missing #"))?;
        let (fingerprint, token) = secret.split_once('@').ok_or_else(|| err("missing @"))?;
        let (host, port) = authority
            .rsplit_once(':')
            .ok_or_else(|| err("missing port"))?;
        if host.is_empty()
            || host.contains(|c: char| c.is_whitespace() || matches!(c, '/' | '#' | '@' | ':'))
        {
            return Err(err("bad host"));
        }
        let port: u16 = port.parse().map_err(|_| err("bad port"))?;
        if port == 0 {
            return Err(err("port must be non-zero"));
        }
        if !is_sha256_hex(fingerprint) {
            return Err(err("bad certificate fingerprint"));
        }
        if !is_sha256_hex(token) {
            return Err(err("bad token"));
        }
        Ok(Self {
            host: host.to_string(),
            port,
            fingerprint: fingerprint.to_string(),
            token: token.to_string(),
        })
    }

    pub fn addr(&self) -> DaemonAddr {
        DaemonAddr {
            host: self.host.clone(),
            port: self.port,
            token: self.token.clone(),
            tls_fingerprint: Some(self.fingerprint.clone()),
        }
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// 客户端保存的远端绑定。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteBinding {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub token: String,
}

impl fmt::Debug for RemoteBinding {
    /// 手写脱敏：token 与指纹不进入日志。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteBinding")
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("fingerprint", &"<redacted>")
            .field("token", &"<redacted>")
            .finish()
    }
}

impl RemoteBinding {
    pub fn from_pairing(name: String, pairing: &Pairing) -> Self {
        Self {
            name,
            host: pairing.host.clone(),
            port: pairing.port,
            fingerprint: pairing.fingerprint.clone(),
            token: pairing.token.clone(),
        }
    }

    pub fn pairing(&self) -> Pairing {
        Pairing {
            host: self.host.clone(),
            port: self.port,
            fingerprint: self.fingerprint.clone(),
            token: self.token.clone(),
        }
    }

    pub fn addr(&self) -> DaemonAddr {
        self.pairing().addr()
    }
}

/// 单条端口转发规则：本机 `127.0.0.1:<local_port>` → 远端 daemon 回环
/// `127.0.0.1:<remote_port>`。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PortForwardRule {
    pub local_port: u16,
    pub remote_port: u16,
}

impl PortForwardRule {
    /// 两端端口必须在 `1..=65535`（零端口非法）。
    pub fn validate(&self) -> Result<(), String> {
        if self.local_port == 0 || self.remote_port == 0 {
            return Err("ports must be in 1..=65535".to_string());
        }
        Ok(())
    }
}

/// `remote.toml` 中端口转发规则的加载诊断；不持久化。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortForwardLoadError {
    /// 出错规则所属绑定名；整表结构错误时为 `None`。
    pub remote: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConfig {
    #[serde(default)]
    pub remotes: Vec<RemoteBinding>,
    /// 当前选中的远端名；`None` 表示本地模式。
    #[serde(default)]
    pub active: Option<String>,
    /// 按绑定名索引的端口转发规则（与 `RemoteBinding` 分离，避免编辑规则触发重连）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub port_forwards: BTreeMap<String, Vec<PortForwardRule>>,
    /// 手工配置中非法/重复规则的诊断；加载时填充，保存时不写入。
    #[serde(skip)]
    pub port_forward_errors: Vec<PortForwardLoadError>,
}

impl RemoteConfig {
    /// 指定绑定的合法规则（无规则返回空切片）。
    pub fn forwards_for(&self, remote: &str) -> &[PortForwardRule] {
        self.port_forwards
            .get(remote)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// 添加规则：绑定必须存在、端口非零且同绑定 `local_port` 不重复。
    pub fn add_port_forward(&mut self, remote: &str, rule: PortForwardRule) -> Result<(), String> {
        if self.find(remote).is_none() {
            return Err(format!("unknown remote binding: {remote}"));
        }
        rule.validate()?;
        if self
            .forwards_for(remote)
            .iter()
            .any(|existing| existing.local_port == rule.local_port)
        {
            return Err(format!(
                "local port {} is already forwarded for {remote}",
                rule.local_port
            ));
        }
        self.port_forwards
            .entry(remote.to_string())
            .or_default()
            .push(rule);
        Ok(())
    }

    /// 移除指定绑定中本地端口对应的规则；不存在返回 false。
    pub fn remove_port_forward(&mut self, remote: &str, local_port: u16) -> bool {
        let Some(rules) = self.port_forwards.get_mut(remote) else {
            return false;
        };
        let before = rules.len();
        rules.retain(|rule| rule.local_port != local_port);
        let removed = before != rules.len();
        if rules.is_empty() {
            self.port_forwards.remove(remote);
        }
        removed
    }
    pub fn active_addr(&self) -> Option<DaemonAddr> {
        let name = self.active.as_deref()?;
        self.remotes
            .iter()
            .find(|r| r.name == name)
            .map(RemoteBinding::addr)
    }

    pub fn add(&mut self, binding: RemoteBinding) {
        if let Some(existing) = self.remotes.iter_mut().find(|r| r.name == binding.name) {
            *existing = binding;
        } else {
            self.remotes.push(binding);
        }
    }

    pub fn find(&self, name: &str) -> Option<&RemoteBinding> {
        self.remotes.iter().find(|binding| binding.name == name)
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.remotes.len();
        self.remotes.retain(|r| r.name != name);
        if self.active.as_deref() == Some(name) {
            self.active = None;
        }
        // 移除绑定同时清理其转发规则与加载诊断；同名重新配对保留规则。
        self.port_forwards.remove(name);
        self.port_forward_errors
            .retain(|error| error.remote.as_deref() != Some(name));
        before != self.remotes.len()
    }
}

/// `remote.toml` 的结构化读取：先解析合法 `remotes`/`active`，再宽松解析规则。
#[derive(Deserialize, Default)]
struct RemoteConfigFile {
    #[serde(default)]
    remotes: Vec<RemoteBinding>,
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    port_forwards: Option<toml::Value>,
}

fn parse_forward_rule(value: &toml::Value, index: usize) -> Result<PortForwardRule, String> {
    let Some(table) = value.as_table() else {
        return Err(format!("rule {index} must be a table"));
    };
    let parse_port = |field: &str| -> Result<u16, String> {
        let Some(value) = table.get(field) else {
            return Err(format!("rule {index}: missing {field}"));
        };
        let Some(number) = value.as_integer() else {
            return Err(format!("rule {index}: {field} must be an integer"));
        };
        if !(1..=65535).contains(&number) {
            return Err(format!("rule {index}: {field} must be in 1..=65535"));
        }
        Ok(number as u16)
    };
    Ok(PortForwardRule {
        local_port: parse_port("local_port")?,
        remote_port: parse_port("remote_port")?,
    })
}

fn parse_port_forwards(value: toml::Value, cfg: &mut RemoteConfig) {
    let Some(table) = value.as_table() else {
        cfg.port_forward_errors.push(PortForwardLoadError {
            remote: None,
            message: "port_forwards must be a table indexed by remote name".to_string(),
        });
        return;
    };
    for (remote, rules_value) in table {
        if cfg.find(remote).is_none() {
            cfg.port_forward_errors.push(PortForwardLoadError {
                remote: Some(remote.clone()),
                message: "port_forwards references unknown remote binding".to_string(),
            });
            continue;
        }
        let Some(entries) = rules_value.as_array() else {
            cfg.port_forward_errors.push(PortForwardLoadError {
                remote: Some(remote.clone()),
                message: "port_forwards entry must be an array of rules".to_string(),
            });
            continue;
        };
        let mut rules = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            match parse_forward_rule(entry, index) {
                Ok(rule) => {
                    if rules
                        .iter()
                        .any(|existing: &PortForwardRule| existing.local_port == rule.local_port)
                    {
                        cfg.port_forward_errors.push(PortForwardLoadError {
                            remote: Some(remote.clone()),
                            message: format!(
                                "rule {index}: duplicate local_port {}",
                                rule.local_port
                            ),
                        });
                        continue;
                    }
                    rules.push(rule);
                }
                Err(message) => cfg.port_forward_errors.push(PortForwardLoadError {
                    remote: Some(remote.clone()),
                    message,
                }),
            }
        }
        if !rules.is_empty() {
            cfg.port_forwards.insert(remote.clone(), rules);
        }
    }
}

fn config_file(root: &Path) -> PathBuf {
    root.join("remote.toml")
}

pub fn load_config_in(root: &Path) -> RemoteConfig {
    let Some(text) = std::fs::read_to_string(config_file(root)).ok() else {
        return RemoteConfig::default();
    };
    let raw: RemoteConfigFile = match toml::from_str(&text) {
        Ok(raw) => raw,
        Err(_) => return RemoteConfig::default(),
    };
    let mut cfg = RemoteConfig {
        remotes: raw.remotes,
        active: raw.active,
        ..RemoteConfig::default()
    };
    if let Some(value) = raw.port_forwards {
        parse_port_forwards(value, &mut cfg);
    }
    cfg
}

pub fn save_config_in(root: &Path, cfg: &RemoteConfig) -> io::Result<()> {
    let path = config_file(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        crossh_core::config::restrict_dir(parent)?;
    }
    let text = toml::to_string_pretty(cfg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    crossh_core::config::atomic_write(&path, text.as_bytes(), false)?;
    crossh_core::config::restrict_file(&path)?;
    crossh_core::config::sync_dir(path.parent().unwrap_or(root))
}

pub fn load_config() -> Option<RemoteConfig> {
    crossh_core::config::config_root().map(|root| load_config_in(&root))
}

pub fn save_config(cfg: &RemoteConfig) -> io::Result<()> {
    let root = crossh_core::config::config_root()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config root"))?;
    save_config_in(&root, cfg)
}

/// 当前选定的远端地址；未选远端返回 `None`（本地模式）。
pub fn configured_addr() -> Option<DaemonAddr> {
    load_config().and_then(|cfg| cfg.active_addr())
}

pub fn is_remote_mode() -> bool {
    configured_addr().is_some()
}

/// 从给定配置解析绑定；找不到时返回给查看器 CLI 的稳定错误文本。
pub fn resolve_binding(config: &RemoteConfig, name: &str) -> Result<RemoteBinding, String> {
    config
        .find(name)
        .cloned()
        .ok_or_else(|| format!("unknown remote binding: {name}"))
}

/// 按绑定名读取已保存的远端绑定（查看器进程只接收绑定名，自行读取凭证）。
pub fn find_binding(name: &str) -> Option<RemoteBinding> {
    let cfg = load_config()?;
    cfg.find(name).cloned()
}

/// daemon 侧局域网凭证（由 `crossh daemon remote on` 生成、daemon 监听使用）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonCredentials {
    pub enabled: bool,
    pub port: u16,
    pub token: String,
    pub cert_der_hex: String,
    pub key_der_hex: String,
}

impl fmt::Debug for DaemonCredentials {
    /// 手写脱敏：令牌、证书与私钥十六进制不进入调试输出。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonCredentials")
            .field("enabled", &self.enabled)
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .field("cert_der_hex", &"<redacted>")
            .field("key_der_hex", &"<redacted>")
            .finish()
    }
}

pub fn daemon_remote_dir(root: &Path) -> PathBuf {
    root.join("daemon").join("remote")
}

fn credentials_file(root: &Path) -> PathBuf {
    daemon_remote_dir(root).join("state.toml")
}

pub fn load_daemon_credentials_in(root: &Path) -> Option<DaemonCredentials> {
    let text = std::fs::read_to_string(credentials_file(root)).ok()?;
    toml::from_str(&text).ok()
}

pub fn load_daemon_credentials() -> Option<DaemonCredentials> {
    crossh_core::config::config_root().and_then(|root| load_daemon_credentials_in(&root))
}

pub fn save_daemon_credentials_in(root: &Path, cred: &DaemonCredentials) -> io::Result<()> {
    let path = credentials_file(root);
    let dir = path.parent().unwrap_or(root);
    std::fs::create_dir_all(dir)?;
    crossh_core::config::restrict_dir(dir)?;
    let text = toml::to_string_pretty(cred)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    crossh_core::config::atomic_write(&path, text.as_bytes(), false)?;
    crossh_core::config::restrict_file(&path)?;
    crossh_core::config::sync_dir(dir)
}

pub fn save_daemon_credentials(cred: &DaemonCredentials) -> io::Result<()> {
    let root = crossh_core::config::config_root()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config root"))?;
    save_daemon_credentials_in(&root, cred)
}

/// 删除 daemon 侧凭证：控制器据此关闭 LAN 监听并撤销所有配对串。
pub fn clear_daemon_credentials() -> io::Result<()> {
    let root = crossh_core::config::config_root()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config root"))?;
    clear_daemon_credentials_in(&root)
}

pub fn clear_daemon_credentials_in(root: &Path) -> io::Result<()> {
    let path = credentials_file(root);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // atomic_write 会把旧凭证留成 .bak/.tmp，撤销时一并清除其中的私钥与令牌。
    if let Some(dir) = path.parent()
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("state.toml.bak") || name.starts_with("state.toml.tmp") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}

/// 生成自签证书与 256-bit 令牌；`fingerprint()` 为配对串中的指纹。
pub fn generate_credentials(port: u16) -> io::Result<DaemonCredentials> {
    let cert = rcgen::generate_simple_self_signed(vec![TLS_SERVER_NAME.to_string()])
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(DaemonCredentials {
        enabled: true,
        port,
        token: new_token(),
        cert_der_hex: hex::encode(cert.cert.der()),
        key_der_hex: hex::encode(cert.signing_key.serialize_der()),
    })
}

impl DaemonCredentials {
    pub fn cert_der(&self) -> io::Result<Vec<u8>> {
        hex::decode(&self.cert_der_hex)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }

    pub fn fingerprint(&self) -> io::Result<String> {
        Ok(sha256_hex(&self.cert_der()?))
    }

    pub fn pairing(&self, host: &str) -> io::Result<Pairing> {
        Ok(Pairing {
            host: host.to_string(),
            port: self.port,
            fingerprint: self.fingerprint()?,
            token: self.token.clone(),
        })
    }
}

/// 证书指纹固定校验器：忽略有效期与主机名，只比对证书的 SHA-256。
struct PinnedCertVerifier {
    fingerprint: String,
}

impl fmt::Debug for PinnedCertVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedCertVerifier")
            .field("fingerprint", &"<redacted>")
            .finish()
    }
}

impl rustls::client::danger::ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let got = sha256_hex(end_entity.as_ref());
        if constant_time_eq(got.as_bytes(), self.fingerprint.as_bytes()) {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("remote_cert_mismatch".to_string()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn server_tls_config(cred: &DaemonCredentials) -> io::Result<Arc<rustls::ServerConfig>> {
    let key_bytes = hex::decode(&cred.key_der_hex)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
        key_bytes,
    ));
    let cert = rustls::pki_types::CertificateDer::from(cred.cert_der()?);
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .map_err(|e| io::Error::other(e.to_string()))?
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    Ok(Arc::new(config))
}

pub fn client_tls_config(fingerprint: &str) -> Arc<rustls::ClientConfig> {
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .expect("ring supports TLS 1.3")
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier {
        fingerprint: fingerprint.to_string(),
    }))
    .with_no_client_auth();
    Arc::new(config)
}

/// 统一传输流：回环为明文 TCP，远端为 TLS 包裹的 TCP，帧编解码完全复用。
pub enum DaemonStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for DaemonStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for DaemonStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// 按地址建立明文或 TLS 流；指纹不匹配时返回 `remote_cert_mismatch`。
pub async fn connect_stream(addr: &DaemonAddr) -> io::Result<DaemonStream> {
    let sock = TcpStream::connect(addr.socket_addr()?).await?;
    let _ = sock.set_nodelay(true);
    let Some(fingerprint) = addr.tls_fingerprint.as_deref() else {
        return Ok(DaemonStream::Plain(sock));
    };
    let name = rustls::pki_types::ServerName::try_from(TLS_SERVER_NAME)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let stream = tokio_rustls::TlsConnector::from(client_tls_config(fingerprint))
        .connect(name, sock)
        .await
        .map_err(|e| {
            let msg = e.to_string();
            let kind = if msg.contains("remote_cert_mismatch") {
                io::ErrorKind::PermissionDenied
            } else {
                io::ErrorKind::Other
            };
            io::Error::new(kind, msg)
        })?;
    Ok(DaemonStream::Tls(Box::new(stream)))
}

/// daemon 侧连接流：回环明文与 LAN TLS 共用同一套帧路由。
pub enum ServerStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::server::TlsStream<TcpStream>>),
}

impl AsyncRead for ServerStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ServerStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// daemon 已实际监听的 LAN 地址与证书指纹；由控制器原子落盘，供 CLI 读取。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveLan {
    pub port: u16,
    pub fingerprint: String,
}

fn clear_remote_error_in(root: &Path) -> io::Result<()> {
    match std::fs::remove_file(error_file(root)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn active_file(root: &Path) -> PathBuf {
    daemon_remote_dir(root).join("active.json")
}

fn error_file(root: &Path) -> PathBuf {
    daemon_remote_dir(root).join("remote.error")
}

pub fn load_active_lan_in(root: &Path) -> Option<ActiveLan> {
    std::fs::read_to_string(active_file(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

pub fn load_remote_error_in(root: &Path) -> Option<String> {
    std::fs::read_to_string(error_file(root)).ok()
}

fn write_text_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        crossh_core::config::restrict_dir(parent)?;
    }
    crossh_core::config::atomic_write(path, text.as_bytes(), false)?;
    crossh_core::config::restrict_file(path)?;
    crossh_core::config::sync_dir(path.parent().unwrap_or(path))
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    write_text_atomic(path, &text)
}

/// 清除上一次开启失败的旧错误：新的 `remote on` 保存凭证前必须调用，
/// 避免旧的 `remote.error` 让本次本可成功的开启立刻失败。
pub fn clear_remote_error() {
    if let Some(root) = crossh_core::config::config_root() {
        let _ = std::fs::remove_file(error_file(&root));
    }
}

/// 候选局域网地址：`host` 用于配对串，`interface` 仅用于界面区分网卡。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanHost {
    pub host: String,
    pub interface: String,
}

/// GUI 远端面板展示的 LAN 监听状态（纯逻辑，不含 IO 副作用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanUiState {
    pub enabled: bool,
    pub port: u16,
    /// 扫描到的可监听局域网地址，默认选中已保存地址或排序第一项。
    pub hosts: Vec<LanHost>,
    pub selected_host: String,
    /// daemon 已实际监听且与当前凭证匹配时的配对串。
    pub pairing: Option<String>,
    pub error: Option<String>,
}

pub fn lan_ui_state() -> LanUiState {
    lan_ui_state_in(crossh_core::config::config_root().as_deref())
}

fn lan_ui_state_in(root: Option<&Path>) -> LanUiState {
    let cred = root.and_then(load_daemon_credentials_in);
    let active = root.and_then(load_active_lan_in);
    let enabled = cred.as_ref().is_some_and(|c| c.enabled);
    let port = cred.as_ref().map(|c| c.port).unwrap_or(DEFAULT_LAN_PORT);
    let hosts = detect_lan_hosts();
    let selected_host = match root {
        Some(root) => resolve_lan_host_in(root, &hosts),
        None => hosts
            .first()
            .map(|h| h.host.clone())
            .unwrap_or_else(|| "127.0.0.1".to_string()),
    };
    let pairing = cred
        .filter(|c| c.enabled)
        .zip(active)
        .filter(|(c, a)| c.fingerprint().ok().as_deref() == Some(a.fingerprint.as_str()))
        .and_then(|(c, _)| c.pairing(&selected_host).ok())
        .map(|p| p.format());
    LanUiState {
        enabled,
        port,
        hosts,
        selected_host,
        pairing,
        error: root.and_then(load_remote_error_in),
    }
}

fn host_file(root: &Path) -> PathBuf {
    daemon_remote_dir(root).join("host.txt")
}

pub fn load_lan_host_selection_in(root: &Path) -> Option<String> {
    std::fs::read_to_string(host_file(root))
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|host| !host.is_empty())
}

pub fn save_lan_host_selection(host: &str) -> io::Result<()> {
    let root = crossh_core::config::config_root()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config root"))?;
    write_text_atomic(&host_file(&root), host.trim())
}

/// 已保存的地址仍出现在当前扫描结果里时使用它，否则回退排序第一项。
/// 这样换网络后旧地址自动失效，不会一直生成连不上的配对串。
fn resolve_lan_host_in(root: &Path, hosts: &[LanHost]) -> String {
    let selected = load_lan_host_selection_in(root);
    let available = hosts
        .iter()
        .find(|h| selected.as_deref() == Some(h.host.as_str()));
    available
        .map(|h| h.host.clone())
        .or_else(|| hosts.first().map(|h| h.host.clone()))
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

/// 当前应写入配对串的主机地址：已保存选择优先，否则扫描第一项。
pub fn preferred_lan_host_in(root: &Path) -> String {
    let hosts = detect_lan_hosts();
    resolve_lan_host_in(root, &hosts)
}

/// 探测并排序本机局域网候选 IPv4；不出包，跳过回环与 TUN/点对点接口。
/// 至少返回一项（无可用网卡时退回默认路由或 `127.0.0.1`）。
pub fn detect_lan_hosts() -> Vec<LanHost> {
    let mut hosts = platform_lan_hosts();
    if hosts.is_empty()
        && let Some(host) = route_lan_host()
    {
        hosts.push(LanHost {
            host,
            interface: String::new(),
        });
    }
    if hosts.is_empty() {
        hosts.push(LanHost {
            host: "127.0.0.1".to_string(),
            interface: String::new(),
        });
    }
    hosts
}

/// 探测本机首选局域网 IPv4；不出包，跳过回环与 TUN/点对点接口，失败回退 `127.0.0.1`。
pub fn detect_lan_host() -> String {
    detect_lan_hosts()
        .into_iter()
        .next()
        .map(|h| h.host)
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

/// 默认路由探测：没有 TUN 接管默认路由时通常就是局域网地址。
fn route_lan_host() -> Option<String> {
    use std::net::UdpSocket;
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|sock| {
            sock.connect("8.8.8.8:80")?;
            sock.local_addr()
        })
        .ok()
        .map(|addr| addr.ip().to_string())
}

/// 非 unix 平台没有 getifaddrs，退回默认路由探测。
#[cfg(not(unix))]
fn platform_lan_hosts() -> Vec<LanHost> {
    Vec::new()
}

/// 枚举可用 IPv4 网卡地址，跳过回环与点对点接口，并按私网/物理网卡排序。
///
/// Clash/mihomo 等 TUN 接口是点对点接口，且地址常为 `198.18.0.0/15`（Fake-IP），
/// 不能作为局域网配对地址，否则配对串指向虚拟网卡导致远端连不上。
#[cfg(unix)]
fn platform_lan_hosts() -> Vec<LanHost> {
    use std::net::Ipv4Addr;

    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs 成功时写入由 freeifaddrs 释放的链表头。
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Vec::new();
    }
    let mut candidates: Vec<(String, Ipv4Addr)> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: cur 是 getifaddrs 返回链表中的有效节点。
        let ifa = unsafe { &*cur };
        let flags = ifa.ifa_flags as libc::c_int;
        let usable = flags & libc::IFF_UP != 0
            && flags & libc::IFF_LOOPBACK == 0
            && flags & libc::IFF_POINTOPOINT == 0;
        if usable && !ifa.ifa_addr.is_null() {
            // SAFETY: 仅在 sa_family 为 AF_INET 时按 sockaddr_in 读取。
            let addr = unsafe { &*ifa.ifa_addr };
            if addr.sa_family as libc::c_int == libc::AF_INET {
                // SAFETY: 同上，ifa_addr 指向有效的 sockaddr_in。
                let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                // SAFETY: ifa_name 是链表节点持有的 NUL 结尾接口名字符串。
                let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
                    .to_string_lossy()
                    .into_owned();
                candidates.push((name, ip));
            }
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: head 由上面的 getifaddrs 分配。
    unsafe { libc::freeifaddrs(head) };
    sort_lan_candidates(candidates)
        .into_iter()
        .map(|(interface, ip)| LanHost {
            host: ip.to_string(),
            interface,
        })
        .collect()
}

#[cfg(unix)]
fn sort_lan_candidates(
    mut candidates: Vec<(String, std::net::Ipv4Addr)>,
) -> Vec<(String, std::net::Ipv4Addr)> {
    candidates.sort_by_key(|(name, ip)| lan_candidate_rank(name, *ip));
    candidates
}

#[cfg(unix)]
fn lan_candidate_rank(name: &str, ip: std::net::Ipv4Addr) -> (u8, u8) {
    const VIRTUAL_PREFIXES: &[&str] = &[
        "docker",
        "veth",
        "virbr",
        "vmnet",
        "vboxnet",
        "br-",
        "tun",
        "tap",
        "utun",
        "wg",
        "zt",
        "tailscale",
    ];
    let virtual_iface = VIRTUAL_PREFIXES.iter().any(|p| name.starts_with(*p));
    ((!ip.is_private()) as u8, virtual_iface as u8)
}

/// 监听控制器：轮询 daemon 凭证文件，将开启/关闭的 LAN 监听推给 `serve::run`。
///
/// CLI 与 daemon 通过受权限保护的状态文件通信，避免新增协议帧。
pub fn spawn_lan_controller()
-> tokio::sync::mpsc::UnboundedReceiver<Option<crate::serve::LanListener>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut seen: Option<(bool, u16, String, String, String)> = None;
        loop {
            let root = crossh_core::config::config_root();
            let cred = root.as_deref().and_then(load_daemon_credentials_in);
            let key = cred.as_ref().map(|c| {
                (
                    c.enabled,
                    c.port,
                    c.token.clone(),
                    c.cert_der_hex.clone(),
                    c.key_der_hex.clone(),
                )
            });
            if key != seen {
                seen = key;
                let enabled_cred = cred.filter(|c| c.enabled);
                match enabled_cred {
                    Some(cred) => {
                        let result = (|| -> io::Result<crate::serve::LanListener> {
                            let std_listener = std::net::TcpListener::bind(("0.0.0.0", cred.port))?;
                            std_listener.set_nonblocking(true)?;
                            let listener = TcpListener::from_std(std_listener)?;
                            let tls = server_tls_config(&cred)?;
                            let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
                            Ok(crate::serve::LanListener {
                                listener,
                                tls,
                                token: cred.token.clone(),
                                shutdown: shutdown_rx,
                                shutdown_tx,
                            })
                        })();
                        match result {
                            Ok(listener) => {
                                if let Some(root) = &root {
                                    if let Ok(fingerprint) = cred.fingerprint() {
                                        let _ = write_json_atomic(
                                            &active_file(root),
                                            &ActiveLan {
                                                port: cred.port,
                                                fingerprint,
                                            },
                                        );
                                    }
                                    let _ = clear_remote_error_in(root);
                                }
                                let _ = tx.send(Some(listener));
                            }
                            Err(error) => {
                                if let Some(root) = &root {
                                    let _ = std::fs::remove_file(active_file(root));
                                    let msg =
                                        format!("cannot listen on LAN port {}: {error}", cred.port);
                                    let _ = write_text_atomic(&error_file(root), &msg);
                                }
                                let _ = tx.send(None);
                            }
                        }
                    }
                    None => {
                        if let Some(root) = &root {
                            let _ = std::fs::remove_file(active_file(root));
                            let _ = std::fs::remove_file(error_file(root));
                        }
                        let _ = tx.send(None);
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    });
    rx
}

/// daemon 侧接受 LAN 连接并做 TLS 握手。
pub async fn accept_server_stream(
    sock: TcpStream,
    tls: &Arc<rustls::ServerConfig>,
) -> io::Result<ServerStream> {
    let _ = sock.set_nodelay(true);
    Ok(ServerStream::Tls(Box::new(
        tokio_rustls::TlsAcceptor::from(tls.clone())
            .accept(sock)
            .await?,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_roundtrip_and_rejects_malformed() {
        let p = Pairing {
            host: "192.168.0.101".into(),
            port: 42731,
            fingerprint: new_token(),
            token: new_token(),
        };
        assert_eq!(Pairing::parse(&p.format()).unwrap(), p);
        assert!(p.addr().is_remote());
        assert!(!DaemonAddr::local(1234, "tok").is_remote());
        for bad in [
            "http://192.168.0.101:42731#",
            &format!(
                "crossh-remote://192.168.0.101:0#{}@{}",
                p.fingerprint, p.token
            ),
            &format!(
                "crossh-remote://192.168.0.101:42731#{}@short",
                p.fingerprint
            ),
            &format!("crossh-remote://:42731#{}@{}", p.fingerprint, p.token),
            &format!("crossh-remote://host:42731/{}@{}", p.fingerprint, p.token),
            &format!(
                "crossh-remote://{}:{}#{}@{}",
                p.host,
                p.port,
                p.fingerprint.to_uppercase(),
                p.token
            ),
            &format!(
                "crossh-remote://{}:{}#{}@{}",
                p.host,
                p.port,
                &p.fingerprint[..62],
                p.token
            ),
        ] {
            assert!(Pairing::parse(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn token_is_256_bit_csprng_and_compare_is_constant_time() {
        let a = new_token();
        let b = new_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(constant_time_eq(a.as_bytes(), a.as_bytes()));
        assert!(!constant_time_eq(a.as_bytes(), b.as_bytes()));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn config_find_reports_missing_binding() {
        let mut cfg = RemoteConfig::default();
        assert!(cfg.find("mac").is_none());
        let pairing = Pairing {
            host: "192.168.0.101".into(),
            port: 42731,
            fingerprint: new_token(),
            token: new_token(),
        };
        cfg.add(RemoteBinding::from_pairing("mac".into(), &pairing));
        assert_eq!(cfg.find("mac").map(|b| b.name.as_str()), Some("mac"));
        assert!(cfg.find("missing").is_none());
    }

    #[test]
    fn debug_output_redacts_tokens_and_fingerprints() {
        let fingerprint = "a".repeat(64);
        let token = "b".repeat(64);
        let addr = DaemonAddr {
            host: "192.168.0.101".into(),
            port: 42731,
            token: token.clone(),
            tls_fingerprint: Some(fingerprint.clone()),
        };
        let pairing = Pairing {
            host: "192.168.0.101".into(),
            port: 42731,
            fingerprint: fingerprint.clone(),
            token: token.clone(),
        };
        let binding = RemoteBinding::from_pairing("mac".into(), &pairing);
        let credentials = DaemonCredentials {
            enabled: true,
            port: 42731,
            token: token.clone(),
            cert_der_hex: "cert-secret".to_string(),
            key_der_hex: "key-secret".to_string(),
        };
        let hello = crate::handshake::HandshakeRequest {
            version: 1,
            capabilities: vec![],
            token: token.clone(),
        };
        let target = crate::data::DataTarget::Remote {
            name: "mac".to_string(),
            fingerprint: fingerprint.clone(),
        };
        for text in [
            format!("{addr:?}"),
            format!("{pairing:?}"),
            format!("{binding:?}"),
            format!("{credentials:?}"),
            format!("{hello:?}"),
            format!("{target:?}"),
        ] {
            assert!(text.contains("<redacted>"), "expected placeholder: {text}");
            assert!(!text.contains(&token), "token leaked: {text}");
            assert!(!text.contains(&fingerprint), "fingerprint leaked: {text}");
            assert!(!text.contains("cert-secret"), "certificate leaked: {text}");
            assert!(!text.contains("key-secret"), "private key leaked: {text}");
        }
    }

    #[test]
    fn config_roundtrip_and_active_selection() {
        let dir = std::env::temp_dir().join(format!("crossh-remote-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pairing = Pairing {
            host: "192.168.0.101".into(),
            port: 42731,
            fingerprint: new_token(),
            token: new_token(),
        };
        let mut cfg = RemoteConfig::default();
        assert_eq!(cfg.active_addr(), None);
        cfg.add(RemoteBinding::from_pairing("mac".into(), &pairing));
        assert_eq!(cfg.find("mac"), Some(cfg.remotes.first().unwrap()));
        cfg.active = Some("mac".into());
        assert_eq!(cfg.active_addr(), Some(pairing.addr()));
        save_config_in(&dir, &cfg).unwrap();
        assert_eq!(load_config_in(&dir), cfg);
        assert!(cfg.remove("mac"));
        assert_eq!(cfg.active, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lan_ui_state_only_pairs_when_active_fingerprint_matches() {
        let dir = std::env::temp_dir().join(format!("crossh-lan-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let off = lan_ui_state_in(Some(&dir));
        assert!(!off.enabled && off.pairing.is_none());

        let cred = generate_credentials(DEFAULT_LAN_PORT).unwrap();
        save_daemon_credentials_in(&dir, &cred).unwrap();
        let pending = lan_ui_state_in(Some(&dir));
        assert!(pending.enabled && pending.pairing.is_none());

        let active = ActiveLan {
            port: DEFAULT_LAN_PORT,
            fingerprint: cred.fingerprint().unwrap(),
        };
        write_json_atomic(&active_file(&dir), &active).unwrap();
        let ready = lan_ui_state_in(Some(&dir));
        assert!(ready.enabled && ready.pairing.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn credentials_fingerprint_stable_and_tls_configs_build() {
        let cred = generate_credentials(DEFAULT_LAN_PORT).unwrap();
        assert_eq!(cred.token.len(), 64);
        assert_eq!(cred.fingerprint().unwrap().len(), 64);
        assert!(server_tls_config(&cred).is_ok());
        let _ = client_tls_config(&cred.fingerprint().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn lan_host_skips_tun_and_virtual_bridges() {
        use std::net::Ipv4Addr;
        let candidates = vec![
            ("docker0".to_string(), Ipv4Addr::new(172, 17, 0, 1)),
            ("tun0".to_string(), Ipv4Addr::new(198, 18, 0, 1)),
            ("wlp2s0".to_string(), Ipv4Addr::new(192, 168, 0, 106)),
        ];
        let sorted = sort_lan_candidates(candidates);
        assert_eq!(
            sorted[0],
            ("wlp2s0".to_string(), Ipv4Addr::new(192, 168, 0, 106))
        );
    }

    #[test]
    fn lan_host_selection_falls_back_when_saved_address_is_gone() {
        let dir = std::env::temp_dir().join(format!("crossh-lan-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hosts = vec![
            LanHost {
                host: "192.168.0.106".into(),
                interface: "wlp2s0".into(),
            },
            LanHost {
                host: "10.0.0.2".into(),
                interface: "eth0".into(),
            },
        ];
        assert_eq!(resolve_lan_host_in(&dir, &hosts), "192.168.0.106");
        write_text_atomic(&host_file(&dir), "10.0.0.2").unwrap();
        assert_eq!(resolve_lan_host_in(&dir, &hosts), "10.0.0.2");
        write_text_atomic(&host_file(&dir), "172.16.0.9").unwrap();
        assert_eq!(resolve_lan_host_in(&dir, &hosts), "192.168.0.106");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_binding(name: &str) -> RemoteBinding {
        RemoteBinding {
            name: name.to_string(),
            host: "192.168.0.101".into(),
            port: DEFAULT_LAN_PORT,
            fingerprint: new_token(),
            token: new_token(),
        }
    }

    #[test]
    fn port_forward_legacy_config_and_roundtrip() {
        let dir = std::env::temp_dir().join(format!("crossh-fw-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = r#"
active = "mac"

[[remotes]]
name = "mac"
host = "192.168.0.101"
port = 42731
fingerprint = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
token = "tttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttt"
"#;
        std::fs::write(config_file(&dir), legacy).unwrap();
        let cfg = load_config_in(&dir);
        assert_eq!(cfg.remotes.len(), 1);
        assert_eq!(cfg.active.as_deref(), Some("mac"));
        assert!(cfg.forwards_for("mac").is_empty());
        assert!(cfg.port_forward_errors.is_empty());

        let mut cfg = cfg;
        let rule = PortForwardRule {
            local_port: 3417,
            remote_port: 3417,
        };
        cfg.add_port_forward("mac", rule.clone()).unwrap();
        assert_eq!(cfg.find("mac").unwrap().name, "mac");
        save_config_in(&dir, &cfg).unwrap();
        let loaded = load_config_in(&dir);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.forwards_for("mac"), &[rule]);
        // 旧绑定字段不含规则，但 add 同名替换保留规则。
        let mut replacement = test_binding("mac");
        replacement.host = "192.168.0.102".into();
        cfg.add(replacement);
        assert_eq!(cfg.forwards_for("mac").len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn port_forward_lenient_load_reports_invalid_and_keeps_valid() {
        let dir = std::env::temp_dir().join(format!("crossh-fw-lenient-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text = r#"
[[remotes]]
name = "mac"
host = "192.168.0.101"
port = 42731
fingerprint = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
token = "tttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttt"

[[remotes]]
name = "linux"
host = "192.168.0.102"
port = 42731
fingerprint = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
token = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"

[port_forwards]
mac = [
  { local_port = 0, remote_port = 3417 },
  { local_port = 70000, remote_port = 3417 },
  { local_port = "abc", remote_port = 3417 },
  { local_port = 3417, remote_port = 3417 },
  { local_port = 3417, remote_port = 8080 },
  { local_port = 3418, remote_port = 0 },
  { local_port = 3419, remote_port = 3000 },
]
linux = [{ local_port = 4000, remote_port = 4000 }]
ghost = [{ local_port = 5000, remote_port = 5000 }]
"#;
        std::fs::write(config_file(&dir), text).unwrap();
        let cfg = load_config_in(&dir);
        assert_eq!(cfg.remotes.len(), 2);
        assert_eq!(
            cfg.forwards_for("mac"),
            &[
                PortForwardRule {
                    local_port: 3417,
                    remote_port: 3417
                },
                PortForwardRule {
                    local_port: 3419,
                    remote_port: 3000
                }
            ]
        );
        assert_eq!(
            cfg.forwards_for("linux"),
            &[PortForwardRule {
                local_port: 4000,
                remote_port: 4000
            }]
        );
        assert!(
            cfg.port_forward_errors
                .iter()
                .any(|e| e.remote.as_deref() == Some("mac") && e.message.contains("duplicate"))
        );
        assert!(
            cfg.port_forward_errors
                .iter()
                .any(|e| e.remote.as_deref() == Some("ghost"))
        );
        assert!(cfg.port_forward_errors.len() >= 6);

        std::fs::write(config_file(&dir), "port_forwards = 1\n").unwrap();
        let bad = load_config_in(&dir);
        assert!(bad.remotes.is_empty());
        assert_eq!(bad.port_forward_errors.len(), 1);
        assert_eq!(bad.port_forward_errors[0].remote, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn port_forward_add_remove_validation_and_binding_lifecycle() {
        let mut cfg = RemoteConfig::default();
        let binding = test_binding("mac");
        cfg.add(binding.clone());
        let before = cfg.find("mac").cloned();
        assert!(
            cfg.add_port_forward(
                "mac",
                PortForwardRule {
                    local_port: 0,
                    remote_port: 3417
                }
            )
            .is_err()
        );
        assert!(
            cfg.add_port_forward(
                "ghost",
                PortForwardRule {
                    local_port: 3417,
                    remote_port: 3417
                }
            )
            .is_err()
        );
        let rule = PortForwardRule {
            local_port: 3417,
            remote_port: 3417,
        };
        cfg.add_port_forward("mac", rule.clone()).unwrap();
        assert!(cfg.add_port_forward("mac", rule.clone()).is_err());
        cfg.add_port_forward(
            "mac",
            PortForwardRule {
                local_port: 3418,
                remote_port: 3000,
            },
        )
        .unwrap();
        // 编辑规则不改绑定身份。
        assert_eq!(cfg.find("mac"), before.as_ref());
        assert!(cfg.remove_port_forward("mac", 3417));
        assert!(!cfg.remove_port_forward("mac", 3417));
        assert_eq!(
            cfg.forwards_for("mac"),
            &[PortForwardRule {
                local_port: 3418,
                remote_port: 3000
            }]
        );
        // 同名重新配对保留规则，移除绑定清理规则。
        let mut changed = binding;
        changed.token = new_token();
        cfg.add(changed);
        assert_eq!(cfg.forwards_for("mac").len(), 1);
        assert!(cfg.remove("mac"));
        assert!(cfg.forwards_for("mac").is_empty());
        assert!(!cfg.port_forwards.contains_key("mac"));
    }
}
