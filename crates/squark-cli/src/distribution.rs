// SPDX-License-Identifier: MIT
//! Identity and release metadata shared by the pack, bundle and installers.

use std::{fs, path::PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::{config::ProjectConfig, error::CliError};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DistributionConfig {
    pub identifier: Option<String>,
    pub version: Option<String>,
    pub display_name: Option<String>,
    pub publisher: Option<String>,
    pub license_file: Option<String>,
    pub categories: Option<Vec<String>>,
    #[serde(default, rename = "macOS")]
    pub macos: MacConfig,
    #[serde(default)]
    pub signing: SigningConfig,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacConfig {
    pub build_number: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SigningConfig {
    #[serde(default, rename = "macOS")]
    pub macos: MacSigning,
    #[serde(default)]
    pub windows: WindowsSigning,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MacSigning {
    #[serde(default, deserialize_with = "read_selector")]
    pub identity: Option<String>,
    #[serde(default, deserialize_with = "read_selector")]
    pub notary_profile: Option<String>,
}

fn valid_selector(s: &str) -> bool {
    !s.trim().is_empty() && !s.starts_with('-') && !s.chars().any(char::is_control)
}

fn read_selector<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(de)?;
    if !valid_selector(&value) {
        return Err(serde::de::Error::custom("invalid macOS signing selector"));
    }
    Ok(Some(value))
}

fn selector(key: &str, configured: &Option<String>) -> Result<Option<String>, CliError> {
    let value = match std::env::var(key) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => configured.clone(),
        Err(_) => return Err(CliError::Usage(format!("{key} must be UTF-8"))),
    };
    if value.as_deref().is_some_and(|s| !valid_selector(s)) {
        return Err(CliError::Usage(format!(
            "invalid signing selector for {key}"
        )));
    }
    Ok(value)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowsSigning {
    pub thumbprint: Option<String>,
    pub timestamp_url: Option<String>,
}

impl WindowsSigning {
    pub(crate) fn resolved(&self) -> Result<Self, CliError> {
        let thumbprint = selector("SQUARK_WINDOWS_SIGN_THUMBPRINT", &self.thumbprint)?;
        let timestamp_url = selector("SQUARK_WINDOWS_TIMESTAMP_URL", &self.timestamp_url)?;
        if thumbprint
            .as_ref()
            .is_some_and(|s| s.len() != 40 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(CliError::Usage(
                "Windows signing thumbprint must have 40 hexadecimal digits".into(),
            ));
        }
        if thumbprint.is_some() != timestamp_url.is_some() {
            return Err(CliError::Usage(
                "Windows signing requires both a thumbprint and an HTTPS timestamp URL".into(),
            ));
        }
        if let Some(s) = &timestamp_url {
            let valid = url::Url::parse(s).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.host().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.fragment().is_none()
            });
            if !valid || s.chars().any(char::is_whitespace) {
                return Err(CliError::Usage(
                    "invalid HTTPS timestamp URL for Windows signing".into(),
                ));
            }
        }
        Ok(Self {
            thumbprint,
            timestamp_url,
        })
    }
}

impl MacSigning {
    pub(crate) fn resolved(&self) -> Result<Self, CliError> {
        let identity = selector("SQUARK_MAC_SIGN_IDENTITY", &self.identity)?;
        let notary_profile = selector("SQUARK_MAC_NOTARY_PROFILE", &self.notary_profile)?;
        if notary_profile.is_some() && identity.is_none() {
            return Err(CliError::Usage(
                "macOS notarization requires a Developer ID signing identity".into(),
            ));
        }
        Ok(Self {
            identity,
            notary_profile,
        })
    }
}

/// Public fields consumed by the updater and shell in both build and dev packs.
#[derive(Debug, Clone, Serialize)]
pub struct AppIdentity {
    pub identifier: String,
    pub version: String,
}

#[derive(Debug, Clone)]
pub struct Distribution {
    pub identity: AppIdentity,
    pub display_name: String,
    pub publisher: Option<String>,
    pub license_file: Option<PathBuf>,
    pub categories: Vec<String>,
    pub macos_signing: MacSigning,
    pub windows_signing: WindowsSigning,
    pub short_version: String,
    pub build_number: String,
}

#[derive(Default, Deserialize)]
struct Package {
    version: Option<String>,
    author: Option<serde_json::Value>,
}

fn invalid(field: &str, message: &str) -> CliError {
    CliError::Usage(format!("distribution.{field} {message}"))
}

impl Distribution {
    pub fn resolve(project: &ProjectConfig) -> Result<Self, CliError> {
        if matches!(project.app_name.as_str(), "." | "..") {
            return Err(CliError::Usage(
                "app name must name an executable file".into(),
            ));
        }
        let config = &project.raw.distribution;
        let path = project.dir.join("package.json");
        let pkg: Package = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Package::default(),
            Err(source) => return Err(CliError::Io { path, source }),
        };
        let identifier = config
            .identifier
            .clone()
            .unwrap_or_else(|| crate::bundle::bundle_identifier(&project.app_name));
        if identifier.len() > 128
            || !identifier.contains('.')
            || !identifier.split('.').all(|part| {
                !part.is_empty()
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(invalid(
                "identifier",
                "must be a dotted ASCII app ID of at most 128 characters with alphanumeric label ends",
            ));
        }
        let version = config
            .version
            .clone()
            .or(pkg.version)
            .unwrap_or_else(|| "1.0.0".into());
        let parsed = Version::parse(&version)
            .map_err(|_| invalid("version", "must be a full SemVer version"))?;
        let short_version = format!("{}.{}.{}", parsed.major, parsed.minor, parsed.patch);
        let build_number = config
            .macos
            .build_number
            .clone()
            .unwrap_or_else(|| short_version.clone());
        if build_number.split('.').count() > 3
            || !build_number.split('.').all(|part| {
                !part.is_empty()
                    && part.bytes().all(|b| b.is_ascii_digit())
                    && part.parse::<u64>().is_ok()
            })
        {
            return Err(invalid(
                "macOS.buildNumber",
                "must have one to three numeric components",
            ));
        }
        let display_name = config
            .display_name
            .clone()
            .unwrap_or_else(|| project.window_title());
        let publisher = config.publisher.clone().or_else(|| {
            let author = pkg.author?;
            let name = author.as_str().or_else(|| author.get("name")?.as_str())?;
            Some(name.split(['<', '(']).next()?.trim().to_owned()).filter(|s| !s.is_empty())
        });
        for (field, value) in [
            ("displayName", Some(&display_name)),
            ("publisher", publisher.as_ref()),
            ("licenseFile", config.license_file.as_ref()),
        ] {
            if value.is_some_and(|s| s.trim().is_empty() || s.chars().any(char::is_control)) {
                return Err(invalid(field, "must contain nonempty single-line text"));
            }
        }
        let categories = config
            .categories
            .clone()
            .unwrap_or_else(|| vec!["Utility".into()]);
        if categories.is_empty()
            || categories
                .iter()
                .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            return Err(invalid(
                "categories",
                "must be a nonempty list of desktop category tokens",
            ));
        }
        let license_file = config
            .license_file
            .as_ref()
            .map(|file| project.config_base_dir().join(file));
        if let Some(path) = &license_file {
            fs::read_to_string(path).map_err(|source| CliError::Io {
                path: path.clone(),
                source,
            })?;
        }
        Ok(Self {
            identity: AppIdentity {
                identifier,
                version,
            },
            macos_signing: config.signing.macos.clone(),
            windows_signing: config.signing.windows.clone(),
            short_version,
            build_number,
            display_name,
            publisher,
            license_file,
            categories,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_package_defaults_and_rejects_invalid_overrides() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("package.json"),
            r#"{"name":"@acme/notes_ui","version":"2.4.0-rc.1+build.7","author":{"name":"Acme"}}"#,
        )
        .unwrap();
        let resolve =
            || Distribution::resolve(&ProjectConfig::load(dir.path(), dir.path(), None).unwrap());
        let d = resolve().unwrap();
        assert_eq!(d.identity.identifier, "app.strange-quark.notes-ui");
        assert_eq!(d.identity.version, "2.4.0-rc.1+build.7");
        assert_eq!(d.build_number, "2.4.0");
        assert_eq!(d.publisher.as_deref(), Some("Acme"));
        for fields in [
            r#"{"identifier":"org..app"}"#,
            r#"{"version":"1.0.0-01"}"#,
            r#"{"categories":["Utility;Game"]}"#,
            r#"{"macOS":{"buildNumber":"3.0-rc"}}"#,
        ] {
            fs::write(
                dir.path().join("squark.config.json"),
                format!(r#"{{"distribution":{fields}}}"#),
            )
            .unwrap();
            assert!(resolve().is_err(), "{fields}");
        }
    }
}
