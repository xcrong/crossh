//! Release metadata, download verification, and standalone installation.
//!
//! The UI owns update state and presentation, while this crate owns all
//! network, archive, checksum, signature, and process-replacement behavior.

mod client;
mod installer;
mod model;
pub mod signature;

pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/xcrong/crossh/releases/latest/download/stable.json";

#[cfg(feature = "network")]
/// 更新加速前缀：manifest 与 artifact 请求默认优先经此前缀转发，
/// 加速通道不可达时回退 GitHub 原站。
pub(crate) const DEFAULT_ACCELERATE_PREFIX: &str = "https://gh-proxy.com/";

pub use client::{UpdateError, download_artifact, download_artifact_with_progress, fetch_manifest};
pub use installer::{InstallerError, run_from_args, spawn_updater};
pub use model::{
    ArtifactFormat, ManifestError, UpdateArtifact, UpdateCandidate, UpdateManifest, UpdateResult,
    UpdateTarget, current_version, parse_manifest, take_update_result,
};
pub use signature::{
    DEFAULT_PUBLIC_KEY, parse_signing_key, parse_verifying_key, sign_manifest,
    verify_manifest_signature_with_key,
};
