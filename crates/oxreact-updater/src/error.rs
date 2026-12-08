// SPDX-License-Identifier: MIT
//! Error types for update manifest validation, signature verification, and installation.

use std::fmt;

/// Every error an updater check, verification, staging, or installation step can return.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdaterError {
    /// Invalid updater configuration (endpoint URL or public key).
    Config(String),
    /// Invalid, oversized, or malformed release manifest JSON.
    Manifest(String),
    /// Signature parsing or ML-DSA-65 verification failed.
    Signature(String),
    /// Downloaded artifact SHA-256 digest did not match the signed digest.
    HashMismatch { expected: String, actual: String },
    /// Downloaded artifact byte length did not match the signed size.
    SizeMismatch { expected: u64, actual: u64 },
    /// Manifest or artifact exceeded its hard byte limit.
    SizeExceeded { limit: u64, actual: u64 },
    /// Candidate version is not strictly newer than the running version.
    Downgrade { current: String, candidate: String },
    /// The manifest does not list an artifact for the current platform target.
    UnsupportedTarget(String),
    /// In-place updates are not supported for the current installation layout.
    NotSupported(String),
    /// The current installation path is not writable without elevation.
    PermissionDenied(String),
    /// Archive creation or safe extraction failed.
    Archive(String),
    /// Transport / download failure.
    Network(String),
    /// Filesystem I/O error.
    Io(String),
    /// Invalid updater lifecycle state (e.g. install called before download).
    State(String),
}

impl UpdaterError {
    /// Stable error category name for host/JS error surfaces.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Config(_) => "ConfigError",
            Self::Manifest(_) => "ManifestError",
            Self::Signature(_) => "SignatureError",
            Self::HashMismatch { .. } => "HashMismatch",
            Self::SizeMismatch { .. } => "SizeMismatch",
            Self::SizeExceeded { .. } => "SizeExceeded",
            Self::Downgrade { .. } => "DowngradeError",
            Self::UnsupportedTarget(_) => "UnsupportedTarget",
            Self::NotSupported(_) => "NotSupported",
            Self::PermissionDenied(_) => "PermissionDenied",
            Self::Archive(_) => "ArchiveError",
            Self::Network(_) => "NetworkError",
            Self::Io(_) => "IoError",
            Self::State(_) => "StateError",
        }
    }
}

impl fmt::Display for UpdaterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(msg) => write!(f, "invalid updater configuration: {msg}"),
            Self::Manifest(msg) => write!(f, "invalid update manifest: {msg}"),
            Self::Signature(msg) => write!(f, "update signature verification failed: {msg}"),
            Self::HashMismatch { expected, actual } => {
                write!(
                    f,
                    "update digest mismatch (expected {expected}, got {actual})"
                )
            }
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "update size mismatch (expected {expected} bytes, got {actual} bytes)"
                )
            }
            Self::SizeExceeded { limit, actual } => {
                write!(f, "update payload exceeds limit ({actual} > {limit} bytes)")
            }
            Self::Downgrade { current, candidate } => write!(
                f,
                "refusing non-upgrade version {candidate} (current version is {current})"
            ),
            Self::UnsupportedTarget(target) => {
                write!(f, "update manifest has no artifact for target {target}")
            }
            Self::NotSupported(msg) => write!(f, "in-place update not supported: {msg}"),
            Self::PermissionDenied(msg) => write!(f, "installation path is not writable: {msg}"),
            Self::Archive(msg) => write!(f, "update archive error: {msg}"),
            Self::Network(msg) => write!(f, "update download failed: {msg}"),
            Self::Io(msg) => write!(f, "update I/O error: {msg}"),
            Self::State(msg) => write!(f, "invalid updater state: {msg}"),
        }
    }
}

impl std::error::Error for UpdaterError {}

impl From<std::io::Error> for UpdaterError {
    fn from(error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            Self::PermissionDenied(error.to_string())
        } else {
            Self::Io(error.to_string())
        }
    }
}
