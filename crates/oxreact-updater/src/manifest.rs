// SPDX-License-Identifier: MIT
//! Release manifest schema, target triples, configuration validation, and update evaluation.

use std::{collections::BTreeMap, fmt, str::FromStr};

use semver::Version;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    UpdaterError,
    crypto::{PublicKeys, Signature, SignedPayload, encode_sha256_hex, parse_sha256_hex},
};

/// Maximum release manifest JSON payload accepted by the updater (256 KiB).
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// Maximum update artifact size accepted by the updater (512 MiB).
pub const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;

/// Supported desktop update targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Target {
    #[serde(rename = "linux-x86_64")]
    LinuxX86_64,
    #[serde(rename = "linux-aarch64")]
    LinuxAarch64,
    #[serde(rename = "darwin-aarch64")]
    DarwinAarch64,
    #[serde(rename = "darwin-x86_64")]
    DarwinX86_64,
    #[serde(rename = "windows-x86_64")]
    WindowsX86_64,
    #[serde(rename = "windows-aarch64")]
    WindowsAarch64,
}

impl Target {
    pub const ALL: [Self; 6] = [
        Self::LinuxX86_64,
        Self::LinuxAarch64,
        Self::DarwinAarch64,
        Self::DarwinX86_64,
        Self::WindowsX86_64,
        Self::WindowsAarch64,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinuxX86_64 => "linux-x86_64",
            Self::LinuxAarch64 => "linux-aarch64",
            Self::DarwinAarch64 => "darwin-aarch64",
            Self::DarwinX86_64 => "darwin-x86_64",
            Self::WindowsX86_64 => "windows-x86_64",
            Self::WindowsAarch64 => "windows-aarch64",
        }
    }

    /// Resolve a target from `(os, arch)` using the distribution naming (`darwin` for macOS).
    pub fn from_os_arch(os: &str, arch: &str) -> Result<Self, UpdaterError> {
        match (os, arch) {
            ("linux", "x86_64") => Ok(Self::LinuxX86_64),
            ("linux", "aarch64") => Ok(Self::LinuxAarch64),
            ("darwin" | "macos", "aarch64") => Ok(Self::DarwinAarch64),
            ("darwin" | "macos", "x86_64") => Ok(Self::DarwinX86_64),
            ("windows", "x86_64") => Ok(Self::WindowsX86_64),
            ("windows", "aarch64") => Ok(Self::WindowsAarch64),
            _ => Err(UpdaterError::UnsupportedTarget(format!("{os}-{arch}"))),
        }
    }

    /// Current compiled host target.
    pub fn current() -> Result<Self, UpdaterError> {
        let os = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        };
        Self::from_os_arch(os, std::env::consts::ARCH)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Target {
    type Err = UpdaterError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "linux-x86_64" => Ok(Self::LinuxX86_64),
            "linux-aarch64" => Ok(Self::LinuxAarch64),
            "darwin-aarch64" => Ok(Self::DarwinAarch64),
            "darwin-x86_64" => Ok(Self::DarwinX86_64),
            "windows-x86_64" => Ok(Self::WindowsX86_64),
            "windows-aarch64" => Ok(Self::WindowsAarch64),
            other => Err(UpdaterError::UnsupportedTarget(other.to_owned())),
        }
    }
}

/// Validate that a URL uses `https://`, has a host, and contains no embedded credentials.
pub fn validate_https_url(raw: &str) -> Result<Url, UpdaterError> {
    let url = Url::parse(raw.trim())
        .map_err(|error| UpdaterError::Config(format!("invalid URL {raw:?}: {error}")))?;
    if url.scheme() != "https" {
        return Err(UpdaterError::Config(format!(
            "updater URL must use https:// (got {}://)",
            url.scheme()
        )));
    }
    if url.host().is_none() {
        return Err(UpdaterError::Config(format!(
            "updater URL must include a host: {raw:?}"
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(UpdaterError::Config(
            "updater URL must not contain embedded credentials".to_owned(),
        ));
    }
    Ok(url)
}

/// Validated updater configuration embedded in `/__oxreact/manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterConfig {
    pub endpoint: Url,
    pub public_keys: PublicKeys,
}

impl UpdaterConfig {
    /// Check an `updater` section as `oxreact.config` writes it: an endpoint,
    /// and exactly one of `publicKey` and `publicKeys`.
    pub fn parse<S: AsRef<str>>(
        endpoint: &str,
        public_key: Option<&str>,
        public_keys: Option<&[S]>,
    ) -> Result<Self, UpdaterError> {
        Ok(Self {
            endpoint: validate_https_url(endpoint)?,
            public_keys: PublicKeys::from_config(public_key, public_keys)?,
        })
    }

    /// The section as a pack records it: the endpoint and the list of keys.
    pub fn from_keys(endpoint: &str, public_keys: &[String]) -> Result<Self, UpdaterError> {
        Self::parse(endpoint, None, Some(public_keys))
    }
}

/// Release manifest JSON served at the configured `updater.endpoint`.
///
/// Note: `pub_date` and `notes` are informational metadata and are **not**
/// covered by the artifact signature. Callers must treat them as untrusted
/// plain text and never render them as HTML.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub platforms: BTreeMap<String, PlatformArtifact>,
}

/// One platform's downloadable artifact entry in [`ReleaseManifest`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformArtifact {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub signature: String,
}

/// Detached signature fragment produced by `oxreact update sign` and merged by
/// `oxreact update manifest`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedFragment {
    pub app: String,
    pub version: String,
    pub target: Target,
    pub size: u64,
    pub sha256: String,
    pub signature: String,
}

impl SignedFragment {
    pub fn to_payload(&self) -> Result<(SignedPayload, Signature), UpdaterError> {
        let version = Version::parse(&self.version).map_err(|error| {
            UpdaterError::Manifest(format!(
                "invalid SemVer version {:?}: {error}",
                self.version
            ))
        })?;
        let sha256 = parse_sha256_hex(&self.sha256)?;
        let signature = Signature::parse(&self.signature)?;
        Ok((
            SignedPayload {
                app: self.app.clone(),
                target: self.target,
                version,
                size: self.size,
                sha256,
            },
            signature,
        ))
    }
}

impl ReleaseManifest {
    /// Parse a release manifest JSON payload while enforcing [`MAX_MANIFEST_BYTES`].
    pub fn parse_json(bytes: &[u8]) -> Result<Self, UpdaterError> {
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(UpdaterError::SizeExceeded {
                limit: MAX_MANIFEST_BYTES,
                actual: bytes.len() as u64,
            });
        }
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|error| UpdaterError::Manifest(format!("invalid JSON: {error}")))?;
        Version::parse(&manifest.version).map_err(|error| {
            UpdaterError::Manifest(format!(
                "invalid SemVer version {:?}: {error}",
                manifest.version
            ))
        })?;
        if manifest.platforms.is_empty() {
            return Err(UpdaterError::Manifest(
                "manifest must include at least one platform entry".to_owned(),
            ));
        }
        Ok(manifest)
    }

    pub fn to_json_pretty(&self) -> Result<String, UpdaterError> {
        serde_json::to_string_pretty(self).map_err(|error| {
            UpdaterError::Manifest(format!("failed to serialize manifest: {error}"))
        })
    }
}

/// A manifest entry whose version, HTTPS URL, size bounds, and ML-DSA-65
/// signature have all been verified against the app's embedded public key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedUpdate {
    pub app: String,
    pub current_version: Version,
    pub version: Version,
    pub target: Target,
    pub url: Url,
    pub size: u64,
    pub sha256: [u8; 32],
    pub signature: Signature,
    /// Unsigned informational timestamp; treat as untrusted plain text.
    pub pub_date: Option<String>,
    /// Unsigned release notes; treat as untrusted plain text (never HTML).
    pub notes: Option<String>,
}

impl VerifiedUpdate {
    pub fn payload(&self) -> SignedPayload {
        SignedPayload {
            app: self.app.clone(),
            target: self.target,
            version: self.version.clone(),
            size: self.size,
            sha256: self.sha256,
        }
    }

    pub fn sha256_hex(&self) -> String {
        encode_sha256_hex(&self.sha256)
    }
}

/// Require strictly monotonic SemVer upgrades (`candidate > current`).
pub fn require_upgrade(current: &Version, candidate: &Version) -> Result<(), UpdaterError> {
    if candidate > current {
        Ok(())
    } else {
        Err(UpdaterError::Downgrade {
            current: current.to_string(),
            candidate: candidate.to_string(),
        })
    }
}

/// Evaluate a release manifest for `app_id` running `current_version` on `target`.
///
/// - Returns `Ok(None)` if `manifest.version <= current_version` (already up to date;
///   downgrades are never offered).
/// - Validates the target artifact's `https://` URL, size bounds (`1..=MAX_ARTIFACT_BYTES`),
///   SHA-256 hex format, and ML-DSA-65 signature before returning `Ok(Some(VerifiedUpdate))`.
pub fn evaluate_manifest(
    manifest: &ReleaseManifest,
    app_id: &str,
    current_version: &Version,
    target: Target,
    public_keys: &PublicKeys,
) -> Result<Option<VerifiedUpdate>, UpdaterError> {
    if app_id.trim().is_empty() {
        return Err(UpdaterError::Config(
            "application identifier must not be empty".to_owned(),
        ));
    }
    let candidate_version = Version::parse(&manifest.version).map_err(|error| {
        UpdaterError::Manifest(format!(
            "invalid SemVer version {:?}: {error}",
            manifest.version
        ))
    })?;
    if candidate_version <= *current_version {
        return Ok(None);
    }

    let entry = manifest
        .platforms
        .get(target.as_str())
        .ok_or_else(|| UpdaterError::UnsupportedTarget(target.as_str().to_owned()))?;
    let url = validate_https_url(&entry.url).map_err(|error| {
        UpdaterError::Manifest(format!("invalid download URL for {target}: {error}"))
    })?;
    if entry.size == 0 {
        return Err(UpdaterError::Manifest(format!(
            "artifact size for {target} must be positive"
        )));
    }
    if entry.size > MAX_ARTIFACT_BYTES {
        return Err(UpdaterError::SizeExceeded {
            limit: MAX_ARTIFACT_BYTES,
            actual: entry.size,
        });
    }
    let sha256 = parse_sha256_hex(&entry.sha256)?;
    let signature = Signature::parse(&entry.signature)?;

    let payload = SignedPayload {
        app: app_id.to_owned(),
        target,
        version: candidate_version.clone(),
        size: entry.size,
        sha256,
    };
    public_keys.verify_payload(&payload, &signature)?;

    Ok(Some(VerifiedUpdate {
        app: app_id.to_owned(),
        current_version: current_version.clone(),
        version: candidate_version,
        target,
        url,
        size: entry.size,
        sha256,
        signature,
        pub_date: manifest.pub_date.clone(),
        notes: manifest.notes.clone(),
    }))
}
