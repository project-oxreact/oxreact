// SPDX-License-Identifier: MIT
//! A trusted local catalog supplies build policy and independent audit results.
//! Every variant keeps the full compact application surface. The optional
//! journal receiver consumes only trusted host input, never script or pack data.

use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use oxreact_compiler::runtime::{RuntimeIdentity, UIIR_RECEIVER, Variant, select_runtime};
use serde::Deserialize;
use serde_json::Value;

use crate::error::CliError;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Catalog {
    schema: u32,
    revision: String,
    toolchain: String,
    variants: Vec<String>,
    // Schema 2 requires an explicit decision. Do not infer runtime policy
    // from the CLI's environment, a missing web API reference or a trace.
    require_uiir_receiver: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct Selection {
    pub schema: u32,
    pub variant: Variant,
    pub required: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Profile {
    pub tools: bool,
    pub uiir: bool,
}

/// Older templates have no capabilities record. Never synthesize a v1
/// attestation from a filename, audit metadata or environment string.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageProfile {
    Legacy(Profile),
    V1 { profile: Profile, app_runtime: bool },
}

impl ImageProfile {
    pub fn profile(self) -> Profile {
        match self {
            Self::Legacy(profile) | Self::V1 { profile, .. } => profile,
        }
    }

    pub fn descriptor(self) -> Option<Value> {
        let Self::V1 {
            profile,
            app_runtime,
        } = self
        else {
            return None;
        };
        Some(
            serde_json::json!({"schema":1, "developerTools":profile.tools,
            "uiirReceiver":profile.uiir, "appRuntime":app_runtime}),
        )
    }

    // See oxreact-compact/src/descriptor.rs. Search only read-only image
    // sections. Reject unknown layouts and duplicate or truncated records.
    pub fn scan(data: &[u8], found: &mut Option<Self>) -> Result<(), CliError> {
        const PREFIX: &[u8] = b"OXREACT_COMPACT_CAPS_";
        for offset in memchr::memmem::find_iter(data, PREFIX) {
            let record = &data[offset + PREFIX.len()..];
            if found.is_some() {
                return Err(CliError::Usage(
                    "duplicate compact capability record".into(),
                ));
            }
            let [
                b'V',
                b'1',
                b':',
                tools @ (b'0' | b'1'),
                uiir @ (b'0' | b'1'),
                native @ (b'0' | b'1'),
                0,
                ..,
            ] = record
            else {
                return Err(CliError::Usage("invalid compact capability record".into()));
            };
            let profile = Profile {
                tools: *tools == b'1',
                uiir: *uiir == b'1',
            };
            if profile.uiir && !profile.tools {
                return Err(CliError::Usage(
                    "UIIR receiver requires developer tools".into(),
                ));
            }
            *found = Some(Self::V1 {
                profile,
                app_runtime: *native == b'1',
            });
        }
        Ok(())
    }
}

impl Profile {
    pub fn id(self) -> &'static str {
        if self.uiir {
            "oxreact-compact-uiir"
        } else if self.tools {
            "oxreact-compact"
        } else {
            "oxreact-compact-window"
        }
    }

    fn capabilities(self) -> BTreeSet<String> {
        let mut names = BTreeSet::from(["full-compact".to_string()]);
        if self.tools {
            names.insert("developer-tools".into());
        }
        if self.uiir {
            names.insert(UIIR_RECEIVER.into());
        }
        names
    }
}

fn json(path: &Path) -> Result<Vec<u8>, CliError> {
    const LIMIT: u64 = 16 << 20;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|source| CliError::Io {
            path: path.into(),
            source,
        })?;
    if bytes.len() as u64 > LIMIT {
        return Err(CliError::Usage("oversized runtime catalog or audit".into()));
    }
    Ok(bytes)
}

fn audit(record: &Value, profile: Profile) -> Result<(u64, String), CliError> {
    let invalid =
        || CliError::Usage("missing or failed V8 exclusion audit in runtime catalog".into());
    let evidence = &record["evidence"];
    let binary = &evidence["binary"];
    let trace = &evidence["runtimeTrace"];
    let closure = &evidence["rustGraph"]["featureClosure"];
    let sha = binary["sha256"].as_str().ok_or_else(invalid)?;
    let bytes = binary["sizeBytes"].as_u64().ok_or_else(invalid)?;
    let mut main = trace["processes"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter(|p| p["role"] == "main");
    let executable = main.next().ok_or_else(invalid)?;
    if record["schema"] != "oxreact-v8-exclusion-audit/1"
        || record["package"] != "oxreact-compact"
        || record["passed"] != true
        || record["verdict"] != "pass"
        || ["rustGraph", "binary", "imports", "linkMap", "runtimeTrace"]
            .iter()
            .any(|layer| {
                evidence[*layer]["status"] != "pass" || evidence[*layer]["v8Detected"] != false
            })
        || ["violations", "missingEvidence", "errors"]
            .iter()
            .any(|key| !record[*key].as_array().is_some_and(Vec::is_empty))
        || evidence["rustGraph"]["root"]["name"] != "oxreact-compact"
        || evidence["linkMap"]["scanComplete"] != true
        || binary["architecture"] != std::env::consts::ARCH
        || binary["bits"] != 64
        || binary["endian"] != "le"
        || binary["markerScan"]["complete"] != true
        || binary["markerScan"]["bytesScanned"] != bytes
        || trace["platform"] != std::env::consts::OS
        || trace["complete"] != true
        || trace["mainExeMatched"] != true
        || executable["sha256"] != sha
        || executable["loadedComplete"] != true
        || main.next().is_some()
        || closure["verified"] != true
        || !closure["violations"].as_array().is_some_and(Vec::is_empty)
    {
        return Err(invalid());
    }
    // Labels, even on a V8-free binary, cannot attest to the Cargo features.
    let active: BTreeSet<String> =
        serde_json::from_value(closure["activeFeatures"].clone()).map_err(|_| invalid())?;
    if active.contains("uiir") != profile.uiir
        || active.contains("developer-tools") != profile.tools
        || active.contains("default") && !profile.tools
        || active
            .iter()
            .any(|s| !matches!(s.as_str(), "uiir" | "default" | "developer-tools"))
    {
        return Err(CliError::Usage(format!(
            "runtime audit feature mismatch for {}",
            profile.id()
        )));
    }
    Ok((bytes, sha.to_owned()))
}

pub(crate) fn select(path: &Path, tools: bool) -> Result<(PathBuf, Selection), CliError> {
    let catalog: Catalog = serde_json::from_slice(&json(path)?)?;
    let parent = path
        .parent()
        .ok_or_else(|| CliError::Usage("invalid catalog path".into()))?;
    let uiir = match (catalog.schema, catalog.require_uiir_receiver) {
        (1, None) if catalog.variants.len() <= 2 => false,
        (2, Some(required)) if catalog.variants.len() <= 3 => required,
        _ => {
            return Err(CliError::Usage(
                "unsupported compact runtime catalog or missing receiver policy".into(),
            ));
        }
    };
    if uiir && !tools {
        return Err(CliError::Usage(
            "UIIR receiver requires enabled developer hooks".into(),
        ));
    }
    let required = Profile { tools, uiir }.capabilities();
    let descriptor = oxreact_bytecode::descriptor();
    let identity = RuntimeIdentity {
        target: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        toolchain: catalog.toolchain,
        revision: catalog.revision,
        engine: descriptor["engineBuild"].as_str().unwrap().into(),
        abi: descriptor.to_string(),
        native_modules: Default::default(),
    };
    let mut variants = Vec::<Variant>::new();
    for id in catalog.variants {
        let profile = Profile {
            tools: id != "oxreact-compact-window",
            uiir: id == "oxreact-compact-uiir",
        };
        if id != profile.id()
            || (profile.uiir && catalog.schema != 2)
            || variants.iter().any(|v| v.id == id)
        {
            return Err(CliError::Usage(
                "unknown or repeated compact runtime variant".into(),
            ));
        }
        let record = parent.join(format!("{id}.audit.json"));
        let (bytes, sha256) = audit(&serde_json::from_slice(&json(&record)?)?, profile)?;
        variants.push(Variant {
            capabilities: profile.capabilities(),
            id,
            identity: identity.clone(),
            bytes,
            sha256,
            verified_v8_free: true,
        });
    }
    let variant = select_runtime(&identity, &required, &variants)
        .map_err(CliError::Usage)?
        .clone();
    let image = parent.join(format!("{}{}", variant.id, std::env::consts::EXE_SUFFIX));
    Ok((
        image,
        Selection {
            schema: catalog.schema,
            variant,
            required,
        },
    ))
}

impl Selection {
    pub fn verify_image(&self, bytes: &[u8], image: ImageProfile) -> Result<(), CliError> {
        if self.schema == 2
            && !matches!(
                image,
                ImageProfile::V1 {
                    app_runtime: false,
                    ..
                }
            )
        {
            return Err(CliError::Usage(
                "schema 2 catalog requires a standalone compact capability record v1".into(),
            ));
        }
        let profile = image.profile();
        let capabilities = profile.capabilities();
        if self.variant.id != profile.id() || !capabilities.is_superset(&self.required) {
            return Err(CliError::Usage(
                "compact template does not match the requested host profile".into(),
            ));
        }
        self.variant
            .verify_image(bytes, &self.variant.identity, &capabilities)
            .map_err(CliError::Usage)
    }

    pub fn verify(&self, bytes: &[u8], image: ImageProfile, plan: &Value) -> Result<(), CliError> {
        // Runtime resolution precedes the web build analysis in the packer.
        // Reconcile the actual plan with the exact bytes about to be sealed.
        let closure: BTreeSet<String> = serde_json::from_value(plan["capabilities"].clone())?;
        let required = Profile {
            tools: closure.contains("developer-tools"),
            uiir: closure.contains(UIIR_RECEIVER),
        }
        .capabilities();
        let features: BTreeSet<String> =
            serde_json::from_value(plan["packInputs"]["features"].clone())?;
        if required != self.required
            || features.iter().any(|s| s != UIIR_RECEIVER)
            || features.contains(UIIR_RECEIVER) != closure.contains(UIIR_RECEIVER)
            || closure.iter().any(|s| s.starts_with("native:"))
        {
            return Err(CliError::Usage(
                "compact template does not match the planned host requirements".into(),
            ));
        }
        self.verify_image(bytes, image)
    }
}

#[cfg(test)]
#[path = "aot/catalog_tests.rs"]
mod tests;
