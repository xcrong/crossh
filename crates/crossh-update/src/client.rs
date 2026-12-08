//! HTTPS release manifest and artifact transport.

#[cfg(feature = "network")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(feature = "network")]
use std::sync::OnceLock;
#[cfg(feature = "network")]
use std::time::Duration;

#[cfg(feature = "network")]
use reqwest::StatusCode;
#[cfg(any(feature = "network", test))]
use sha2::{Digest, Sha256};
use thiserror::Error;
#[cfg(feature = "network")]
use tokio::io::AsyncWriteExt;

#[cfg(any(feature = "network", test))]
use super::model::MAX_DOWNLOAD_BYTES;
#[cfg(feature = "network")]
use super::model::{MAX_MANIFEST_BYTES, parse_manifest, validate_https_url};
use super::model::{UpdateArtifact, UpdateManifest};
#[cfg(feature = "network")]
use crate::DEFAULT_ACCELERATE_PREFIX;

#[cfg(feature = "network")]
/// manifest 很小，30 秒总时限足够，也能避免卡死。
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(feature = "network")]
/// 安装包可能几十 MB：只限制建连与两次数据之间的间隔，
/// 不设总时限，慢速但持续的下载可以完成。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(feature = "network")]
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(feature = "network")]
/// 每个通道的最大尝试轮数（两轮 = 加速源 + 原站各两次）。
const ATTEMPTS: usize = 2;
#[cfg(feature = "network")]
const RETRY_DELAY: Duration = Duration::from_millis(400);

#[derive(Debug, Error)]
pub enum UpdateError {
    #[cfg(feature = "network")]
    #[error("update request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[cfg(feature = "network")]
    #[error("update server returned HTTP {0}")]
    HttpStatus(StatusCode),
    #[error("update manifest is too large")]
    ManifestTooLarge,
    #[error("update manifest is invalid: {0}")]
    Manifest(#[from] super::model::ManifestError),
    #[error("update file operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("update download is too large")]
    TooLarge,
    #[error("update download size mismatch: expected {expected}, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("update checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("update network is disabled in this build (rebuild with updates-network)")]
    Disabled,
}

impl UpdateError {
    /// 包含底层 source 的可读错误文本。reqwest 的顶层消息经常只有
    /// “error decoding response body”，真正的超时或连接中断在 source 链里。
    pub fn describe(&self) -> String {
        error_chain(self)
    }

    /// 是否为传输层错误（换通道重试有意义）；校验类错误不在此列。
    /// 加速源与 GitHub 原站两条通道共享此分类：传输错误触发回退，
    /// 校验失败（内容不可信）直接返回、不再换通道尝试。
    #[cfg(feature = "network")]
    pub(crate) fn is_transport(&self) -> bool {
        matches!(self, UpdateError::Request(_) | UpdateError::HttpStatus(_))
    }
}

/// 把错误及其 source 链拼成一行，避免底层原因被顶层消息吞掉。
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(next) = source {
        message.push_str(": ");
        message.push_str(&next.to_string());
        source = next.source();
    }
    message
}

#[cfg(feature = "network")]
/// 把 GitHub release 资产 URL 重写为加速前缀 + 原始完整 URL；
/// 非 github.com 域名的 URL 原样返回（不重写）。
fn rewrite_url(url: &str, prefix: &str) -> String {
    if url.starts_with("https://github.com/") {
        format!("{prefix}{url}")
    } else {
        url.to_owned()
    }
}

#[cfg(feature = "network")]
/// 候选请求序列：加速优先、GitHub 原站兜底；重写不生效时去重为单候选。
fn candidate_urls(url: &str) -> Vec<String> {
    let accelerated = rewrite_url(url, DEFAULT_ACCELERATE_PREFIX);
    if accelerated == url {
        vec![url.to_owned()]
    } else {
        vec![accelerated, url.to_owned()]
    }
}

#[cfg(feature = "network")]
static MANIFEST_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
#[cfg(feature = "network")]
static DOWNLOAD_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

#[cfg(feature = "network")]
fn manifest_client() -> Result<&'static reqwest::Client, reqwest::Error> {
    if let Some(client) = MANIFEST_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!("crossh/", env!("CARGO_PKG_VERSION")))
        .timeout(MANIFEST_TIMEOUT)
        .build()?;
    let _ = MANIFEST_CLIENT.set(client);
    Ok(MANIFEST_CLIENT.get().expect("client just set"))
}

#[cfg(feature = "network")]
fn download_client() -> Result<&'static reqwest::Client, reqwest::Error> {
    if let Some(client) = DOWNLOAD_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!("crossh/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(DOWNLOAD_READ_TIMEOUT)
        .build()?;
    let _ = DOWNLOAD_CLIENT.set(client);
    Ok(DOWNLOAD_CLIENT.get().expect("client just set"))
}

#[cfg(feature = "network")]
/// 加速源优先、GitHub 原站兜底的共用重试：仅传输类错误换通道重试，
/// 校验类错误（验签/校验和/尺寸不可信）直接返回，不换通道。
async fn with_accel_retry<T, F, Fut>(url: &str, mut attempt: F) -> Result<T, UpdateError>
where
    F: FnMut(&str) -> Fut,
    Fut: std::future::Future<Output = Result<T, UpdateError>>,
{
    let candidates = candidate_urls(url);
    let mut last_error = None;
    for round in 0..ATTEMPTS {
        if round > 0 {
            tokio::time::sleep(RETRY_DELAY * round as u32).await;
        }
        for candidate in &candidates {
            match attempt(candidate).await {
                Ok(value) => return Ok(value),
                Err(error) if error.is_transport() => last_error = Some(error),
                Err(error) => return Err(error),
            }
        }
    }
    // 候选非空且至少跑一轮：必有传输错误兜底；panic=abort 下不用 expect，不可达则降级。
    let Some(error) = last_error else {
        debug_assert!(false, "update candidates must record an error");
        log::error!("update: no transport error recorded for {url}");
        return Err(UpdateError::Disabled);
    };
    Err(error)
}

#[cfg(any(feature = "network", test))]
/// 响应头尺寸判定：超限与声明不符走同一函数（前两层：上限 / 与 manifest 声明比对）。
/// 落盘后实际校验只判 `SizeMismatch`（见 `DownloadVerifier::finish`），上限由
/// `push` 逐块拦截，`finish` 不重复判 `MAX`，避免同一超限在不同层报不同变体。
fn check_size(expected: u64, actual: u64) -> Result<(), UpdateError> {
    if actual > MAX_DOWNLOAD_BYTES {
        return Err(UpdateError::TooLarge);
    }
    if actual != expected {
        return Err(UpdateError::SizeMismatch { expected, actual });
    }
    Ok(())
}

#[cfg(feature = "network")]
pub async fn fetch_manifest(url: &str) -> Result<UpdateManifest, UpdateError> {
    with_accel_retry(url, |candidate| {
        let candidate = candidate.to_owned();
        async move { fetch_manifest_once(&candidate).await }
    })
    .await
}

#[cfg(not(feature = "network"))]
pub async fn fetch_manifest(_url: &str) -> Result<UpdateManifest, UpdateError> {
    Err(UpdateError::Disabled)
}

#[cfg(feature = "network")]
async fn fetch_manifest_once(url: &str) -> Result<UpdateManifest, UpdateError> {
    validate_https_url(url)?;
    let mut response = manifest_client()?.get(url).send().await?;
    if !response.status().is_success() {
        return Err(UpdateError::HttpStatus(response.status()));
    }
    validate_https_url(response.url().as_str())?;
    if response
        .content_length()
        .is_some_and(|size| size > MAX_MANIFEST_BYTES as u64)
    {
        return Err(UpdateError::ManifestTooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let next_size = body
            .len()
            .checked_add(chunk.len())
            .ok_or(UpdateError::ManifestTooLarge)?;
        if next_size > MAX_MANIFEST_BYTES {
            return Err(UpdateError::ManifestTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(parse_manifest(&body)?)
}

pub async fn download_artifact(
    artifact: &UpdateArtifact,
    version: &str,
    target: &str,
) -> Result<PathBuf, UpdateError> {
    download_artifact_with_progress(artifact, version, target, |_, _| {}).await
}

#[cfg(feature = "network")]
/// 下载 artifact 并按 chunk 上报 `(downloaded, total)`；total 取 manifest 声明的 `artifact.size`。
pub async fn download_artifact_with_progress(
    artifact: &UpdateArtifact,
    version: &str,
    target: &str,
    on_progress: impl Fn(u64, u64) + Send + Sync,
) -> Result<PathBuf, UpdateError> {
    artifact.validate()?;
    let cache_dir = super::model::updates_dir();
    tokio::fs::create_dir_all(&cache_dir).await?;

    let destination = cache_dir.join(format!(
        "crossh-{version}-{target}.{}",
        artifact.format.as_str()
    ));
    let temporary = destination.with_extension("part");

    // 加速源优先、GitHub 原站兜底；传输类错误按轮重试，
    // 校验类错误（checksum/size 不匹配等）直接返回，不换通道重试。
    // 只捕获共享引用（`&` 为 Copy），`async move` 每次调用复制引用，不搬走 `temporary` / `on_progress`。
    let temporary_ref = &temporary;
    let progress_ref = &on_progress;
    with_accel_retry(&artifact.url, |url| {
        let url = url.to_owned();
        async move {
            let result = download_from(&url, artifact, temporary_ref, progress_ref).await;
            if result.is_err() {
                let _ = tokio::fs::remove_file(temporary_ref).await;
            }
            result
        }
    })
    .await?;
    if let Err(error) = tokio::fs::rename(&temporary, &destination).await {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(error.into());
    }
    Ok(destination)
}

#[cfg(not(feature = "network"))]
pub async fn download_artifact_with_progress(
    _artifact: &UpdateArtifact,
    _version: &str,
    _target: &str,
    _on_progress: impl Fn(u64, u64) + Send + Sync,
) -> Result<PathBuf, UpdateError> {
    Err(UpdateError::Disabled)
}

#[cfg(feature = "network")]
async fn download_from(
    url: &str,
    artifact: &UpdateArtifact,
    temporary: &Path,
    on_progress: &(impl Fn(u64, u64) + Send + Sync),
) -> Result<(), UpdateError> {
    let response = download_client()?.get(url).send().await?;
    if !response.status().is_success() {
        return Err(UpdateError::HttpStatus(response.status()));
    }
    validate_https_url(response.url().as_str())?;
    if let Some(size) = response.content_length() {
        check_size(artifact.size, size)?;
    }
    write_and_verify(
        response,
        temporary,
        &artifact.sha256,
        artifact.size,
        on_progress,
    )
    .await
}

#[cfg(feature = "network")]
async fn write_and_verify(
    mut response: reqwest::Response,
    temporary: &Path,
    expected_checksum: &str,
    expected_size: u64,
    on_progress: &(impl Fn(u64, u64) + Send + Sync),
) -> Result<(), UpdateError> {
    let mut file = tokio::fs::File::create(temporary).await?;
    let mut verifier = DownloadVerifier::new(expected_checksum, expected_size);

    while let Some(chunk) = response.chunk().await? {
        verifier.push(&chunk)?;
        file.write_all(&chunk).await?;
        on_progress(verifier.downloaded(), expected_size);
    }
    file.flush().await?;
    file.sync_all().await?;
    verifier.finish()
}

#[cfg(any(feature = "network", test))]
struct DownloadVerifier<'a> {
    hasher: Sha256,
    downloaded: u64,
    expected_checksum: &'a str,
    expected_size: u64,
}

#[cfg(any(feature = "network", test))]
impl<'a> DownloadVerifier<'a> {
    fn new(expected_checksum: &'a str, expected_size: u64) -> Self {
        Self {
            hasher: Sha256::new(),
            downloaded: 0,
            expected_checksum,
            expected_size,
        }
    }

    #[cfg(feature = "network")]
    fn downloaded(&self) -> u64 {
        self.downloaded
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), UpdateError> {
        self.downloaded = self
            .downloaded
            .checked_add(chunk.len() as u64)
            .ok_or(UpdateError::TooLarge)?;
        if self.downloaded > MAX_DOWNLOAD_BYTES {
            return Err(UpdateError::TooLarge);
        }
        self.hasher.update(chunk);
        Ok(())
    }

    fn finish(self) -> Result<(), UpdateError> {
        // 落盘后只判声明一致：超限已在 `push` 逐块拦截，这里不再判 `MAX`，
        // 否则同一超限在不同层报不同变体（`TooLarge` vs `SizeMismatch`）。
        if self.downloaded != self.expected_size {
            return Err(UpdateError::SizeMismatch {
                expected: self.expected_size,
                actual: self.downloaded,
            });
        }
        let actual = hex::encode(self.hasher.finalize());
        if !actual.eq_ignore_ascii_case(self.expected_checksum) {
            return Err(UpdateError::ChecksumMismatch {
                expected: self.expected_checksum.to_owned(),
                actual,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "network")]
    use crate::DEFAULT_ACCELERATE_PREFIX;

    fn checksum(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hex::encode(hasher.finalize())
    }

    #[test]
    fn error_chain_includes_nested_sources() {
        #[derive(Debug, thiserror::Error)]
        #[error("outer")]
        struct Outer(#[source] Inner);

        #[derive(Debug, thiserror::Error)]
        #[error("inner")]
        struct Inner;

        assert_eq!(error_chain(&Outer(Inner)), "outer: inner");
    }

    #[test]
    fn verifier_accepts_arbitrary_chunk_boundaries() {
        let bytes = "crossh-update".as_bytes();
        let expected = checksum(bytes);
        let mut verifier = DownloadVerifier::new(&expected, bytes.len() as u64);
        for chunk in bytes.chunks(2) {
            verifier.push(chunk).unwrap();
        }
        verifier.finish().unwrap();
    }

    #[test]
    fn verifier_rejects_size_and_checksum_mismatches() {
        let expected = checksum(b"crossh");
        let mut short = DownloadVerifier::new(&expected, 7);
        short.push(b"crossh").unwrap();
        assert!(matches!(
            short.finish(),
            Err(UpdateError::SizeMismatch {
                expected: 7,
                actual: 6
            })
        ));

        let mut corrupt = DownloadVerifier::new(&expected, 6);
        corrupt.push(b"crosSh").unwrap();
        assert!(matches!(
            corrupt.finish(),
            Err(UpdateError::ChecksumMismatch { .. })
        ));
    }

    #[cfg(feature = "network")]
    #[test]
    fn spec_20260818_update_accel_rewrite_url_prefixes_github_release_urls() {
        let url =
            "https://github.com/xcrong/crossh/releases/download/v1/crossh-1.0.0-aarch64-macos.zip";
        assert_eq!(
            rewrite_url(url, DEFAULT_ACCELERATE_PREFIX),
            format!("{DEFAULT_ACCELERATE_PREFIX}{url}")
        );
    }

    #[cfg(feature = "network")]
    #[test]
    fn spec_20260818_update_accel_rewrite_url_covers_latest_download_path() {
        let url = "https://github.com/xcrong/crossh/releases/latest/download/stable.json";
        assert_eq!(
            rewrite_url(url, DEFAULT_ACCELERATE_PREFIX),
            "https://gh-proxy.com/https://github.com/xcrong/crossh/releases/latest/download/stable.json"
        );
    }

    #[cfg(feature = "network")]
    #[test]
    fn spec_20260818_update_accel_rewrite_url_leaves_non_github_urls_unchanged() {
        let url = "https://example.com/crossh/stable.json";
        assert_eq!(rewrite_url(url, DEFAULT_ACCELERATE_PREFIX), url);
    }

    #[cfg(feature = "network")]
    #[test]
    fn spec_20260818_update_accel_candidate_urls_are_accelerated_first_and_deduped() {
        let github = "https://github.com/xcrong/crossh/releases/latest/download/stable.json";
        assert_eq!(
            candidate_urls(github),
            vec![
                "https://gh-proxy.com/https://github.com/xcrong/crossh/releases/latest/download/stable.json"
                    .to_owned(),
                github.to_owned(),
            ]
        );

        let non_github = "https://example.com/stable.json";
        assert_eq!(candidate_urls(non_github), vec![non_github.to_owned()]);
    }

    #[cfg(feature = "network")]
    #[test]
    fn spec_20260818_update_accel_transport_errors_are_retryable_verification_errors_are_not() {
        assert!(UpdateError::HttpStatus(StatusCode::BAD_GATEWAY).is_transport());

        assert!(!UpdateError::ManifestTooLarge.is_transport());
        assert!(
            !UpdateError::Manifest(super::super::model::ManifestError::MissingSignature)
                .is_transport()
        );
        assert!(!UpdateError::TooLarge.is_transport());
        assert!(
            !UpdateError::SizeMismatch {
                expected: 1,
                actual: 2,
            }
            .is_transport()
        );
        assert!(
            !UpdateError::ChecksumMismatch {
                expected: "a".into(),
                actual: "b".into(),
            }
            .is_transport()
        );
        assert!(!UpdateError::Io(std::io::Error::other("disk")).is_transport());
    }

    #[cfg(feature = "network")]
    #[tokio::test]
    async fn spec_20260818_update_accel_request_error_is_classified_as_transport() {
        // 127.0.0.1:1 无服务监听，连接立即被拒绝，构造真实的传输层错误。
        // no_proxy() 必须显式禁用，否则本机 http_proxy 代理会转发请求并返回 502。
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let error = client.get("http://127.0.0.1:1/").send().await.unwrap_err();
        assert!(UpdateError::from(error).is_transport());
    }

    #[test]
    fn check_size_reports_header_layers_and_finish_stays_size_mismatch() {
        // 三层分工：响应头走 `check_size`（上限 + 声明比对），逐块 `push` 拦上限，
        // 落盘 `finish` 只判声明一致，避免同一超限报不同变体。
        assert!(check_size(10, 10).is_ok());
        assert!(matches!(
            check_size(10, 5),
            Err(UpdateError::SizeMismatch {
                expected: 10,
                actual: 5
            })
        ));
        assert!(matches!(
            check_size(10, MAX_DOWNLOAD_BYTES + 1),
            Err(UpdateError::TooLarge)
        ));
        // `finish` 只判 `SizeMismatch`：短缺即声明不符，不升级为 `TooLarge`。
        let expected = checksum(b"crossh");
        let mut short = DownloadVerifier::new(&expected, 7);
        short.push(b"crossh").unwrap();
        assert!(matches!(
            short.finish(),
            Err(UpdateError::SizeMismatch {
                expected: 7,
                actual: 6
            })
        ));
    }

    #[cfg(feature = "network")]
    #[test]
    fn check_size_variants_are_not_transport() {
        // `check_size` 两变体均为校验类错误：换通道重试无意义，直接返回。
        let too_large = check_size(10, MAX_DOWNLOAD_BYTES + 1).unwrap_err();
        assert!(matches!(too_large, UpdateError::TooLarge));
        assert!(!too_large.is_transport());
        let mismatch = check_size(10, 5).unwrap_err();
        assert!(matches!(
            mismatch,
            UpdateError::SizeMismatch {
                expected: 10,
                actual: 5
            }
        ));
        assert!(!mismatch.is_transport());
    }
}
