// SPDX-License-Identifier: MIT
//! Validated shell options shared by the runtime manifest and installer writers.

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "serde_json::Map<String, serde_json::Value>"
)]
pub struct ShellConfig {
    pub url_schemes: Vec<String>,
    pub file_associations: Vec<FileAssociation>,
    pub single_instance: bool,
    pub window_state: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileAssociation {
    pub name: String,
    pub extensions: Vec<String>,
    pub mime_type: String,
    #[serde(default)]
    pub role: FileRole,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub uti: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub enum FileRole {
    #[default]
    Viewer,
    Editor,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawShell {
    #[serde(default)]
    url_schemes: Vec<String>,
    #[serde(default)]
    file_associations: Vec<serde_json::Map<String, serde_json::Value>>,
    #[serde(default, deserialize_with = "present")]
    single_instance: Option<bool>,
    #[serde(default)]
    window_state: bool,
}

// An omitted optional field takes its default; an explicit null is a type error.
pub(super) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn token(s: &str, punctuation: &[u8]) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
}

impl TryFrom<serde_json::Map<String, serde_json::Value>> for ShellConfig {
    type Error = String;

    fn try_from(fields: serde_json::Map<String, serde_json::Value>) -> Result<Self, String> {
        let mut raw: RawShell = serde_json::from_value(fields.into()).map_err(|e| e.to_string())?;
        let mut schemes = HashSet::new();
        for scheme in &mut raw.url_schemes {
            scheme.make_ascii_lowercase();
            if scheme.len() > 255
                || !token(scheme, b"+.-")
                || !scheme.as_bytes()[0].is_ascii_alphabetic()
                || matches!(
                    scheme.as_str(),
                    "about"
                        | "blob"
                        | "data"
                        | "file"
                        | "ftp"
                        | "http"
                        | "https"
                        | "javascript"
                        | "mailto"
                        | "oxreact"
                        | "ws"
                        | "wss"
                )
                || !schemes.insert(scheme.as_str())
            {
                return Err(format!(
                    "invalid, reserved or duplicate shell.urlSchemes entry {scheme:?}"
                ));
            }
        }
        let mut extensions = HashSet::new();
        let mut associations = Vec::with_capacity(raw.file_associations.len());
        for fields in raw.file_associations {
            let mut association: FileAssociation =
                serde_json::from_value(fields.into()).map_err(|e| e.to_string())?;
            let name = &association.name;
            if name.trim().is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
                return Err(
                    "shell.fileAssociations requires a printable name up to 255 bytes".into(),
                );
            }
            association.mime_type.make_ascii_lowercase();
            if !association
                .mime_type
                .split_once('/')
                .is_some_and(|(ty, sub)| {
                    [ty, sub]
                        .iter()
                        .all(|s| s.len() <= 127 && token(s, b"!#$&^_.+-"))
                })
            {
                return Err(format!(
                    "invalid shell.fileAssociations MIME type {:?}",
                    association.mime_type
                ));
            }
            if let Some(uti) = &association.uti
                && (uti.len() > 255
                    || !uti.contains('.')
                    || !uti.split('.').all(|part| token(part, b"-")))
            {
                return Err(format!("invalid shell.fileAssociations UTI {uti:?}"));
            }
            if association.extensions.is_empty() {
                return Err(
                    "shell.fileAssociations requires at least one extension per type".into(),
                );
            }
            for ext in &mut association.extensions {
                ext.make_ascii_lowercase();
                if ext.len() > 255 || !token(ext, b"_-+") || !extensions.insert(ext.clone()) {
                    return Err(format!(
                        "invalid or duplicate shell.fileAssociations extension {ext:?}"
                    ));
                }
            }
            associations.push(association);
        }
        let associated = !associations.is_empty() || !raw.url_schemes.is_empty();
        if raw.single_instance == Some(false) && associated {
            return Err(
                "shell.singleInstance must be true for URL schemes and file associations".into(),
            );
        }
        Ok(Self {
            single_instance: raw.single_instance.unwrap_or(associated),
            window_state: raw.window_state,
            url_schemes: raw.url_schemes,
            file_associations: associations,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::config::RawOxreactConfig;
    use serde_json::{Value, json};

    #[test]
    fn validates_the_same_shell_config_as_the_npm_package() {
        let cases: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/shell/config-cases.json"
        ))
        .unwrap();
        for pair in cases["valid"].as_array().unwrap() {
            let raw: RawOxreactConfig = serde_json::from_value(pair[0].clone()).unwrap();
            assert_eq!(serde_json::to_value(raw.shell).unwrap(), pair[1]);
        }
        for shell in cases["invalid"].as_array().unwrap() {
            assert!(
                serde_json::from_value::<RawOxreactConfig>(json!({"shell": shell})).is_err(),
                "{shell}"
            );
        }
        assert!(
            serde_json::from_value::<RawOxreactConfig>(json!({}))
                .unwrap()
                .shell
                .is_none()
        );
    }
}
