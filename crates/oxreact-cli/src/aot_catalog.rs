// SPDX-License-Identifier: MIT
//! A catalog is an explicitly trusted local build input, like a runtime
//! override. Check its audit records and the actual selected image separately.
//! The initial two variants share all application-facing code. No observation
//! of an app lets us discard a web API. Only the sealed CLI policy differs.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use oxreact_compiler::runtime::{RuntimeIdentity, Variant, select_runtime};
use serde::Deserialize;
use serde_json::Value;

use crate::error::CliError;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema: u32,
    revision: String,
    toolchain: String,
    variants: Vec<String>,
}

fn capabilities(tools: bool) -> BTreeSet<String> {
    let mut names = BTreeSet::from(["full-compact".to_string()]);
    if tools {
        names.insert("developer-tools".into());
    }
    names
}

fn json(path: &Path) -> Result<Vec<u8>, CliError> {
    let bytes = fs::read(path).map_err(|source| CliError::Io {
        path: path.into(),
        source,
    })?;
    if bytes.len() > 16 << 20 {
        return Err(CliError::Usage("oversized runtime catalog or audit".into()));
    }
    Ok(bytes)
}

fn audit(record: &Value) -> Result<(u64, String), CliError> {
    let invalid =
        || CliError::Usage("missing or failed V8 exclusion audit in runtime catalog".into());
    let evidence = &record["evidence"];
    if record["schema"] != "oxreact-v8-exclusion-audit/1"
        || record["package"] != "oxreact-compact"
        || record["passed"] != true
        || record["verdict"] != "pass"
        || ["rustGraph", "binary", "imports", "linkMap", "runtimeTrace"]
            .iter()
            .any(|layer| evidence[*layer]["status"] != "pass")
        || ["violations", "missingEvidence", "errors"]
            .iter()
            .any(|key| !record[*key].as_array().is_some_and(Vec::is_empty))
    {
        return Err(invalid());
    }
    let binary = &evidence["binary"];
    Ok((
        binary["sizeBytes"].as_u64().ok_or_else(invalid)?,
        binary["sha256"].as_str().ok_or_else(invalid)?.to_owned(),
    ))
}

pub(crate) fn select(path: &Path, tools: bool) -> Result<(PathBuf, Variant), CliError> {
    let catalog: Catalog = serde_json::from_slice(&json(path)?)?;
    let parent = path
        .parent()
        .ok_or_else(|| CliError::Usage("invalid catalog path".into()))?;
    let descriptor = oxreact_bytecode::descriptor();
    let identity = RuntimeIdentity {
        target: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        toolchain: catalog.toolchain,
        revision: catalog.revision,
        engine: descriptor["engineBuild"].as_str().unwrap().into(),
        abi: descriptor.to_string(),
        native_modules: Default::default(),
    };
    if catalog.schema != 1 || catalog.variants.len() > 2 {
        return Err(CliError::Usage(
            "unsupported compact runtime catalog".into(),
        ));
    }
    let mut variants = Vec::<Variant>::new();
    for id in catalog.variants {
        if variants.iter().any(|v| v.id == id)
            || !matches!(id.as_str(), "oxreact-compact" | "oxreact-compact-window")
        {
            return Err(CliError::Usage(
                "unknown or repeated compact runtime variant".into(),
            ));
        }
        let record = parent.join(format!("{id}.audit.json"));
        let (bytes, sha256) = audit(&serde_json::from_slice(&json(&record)?)?)?;
        variants.push(Variant {
            capabilities: capabilities(id == "oxreact-compact"),
            id,
            identity: identity.clone(),
            bytes,
            sha256,
            verified_v8_free: true,
        });
    }
    let selected =
        select_runtime(&identity, &capabilities(tools), &variants).map_err(CliError::Usage)?;
    let image = parent.join(format!("{}{}", selected.id, std::env::consts::EXE_SUFFIX));
    Ok((image, selected.clone()))
}

pub(crate) fn verify(selected: &Variant, bytes: &[u8], tools: bool) -> Result<(), CliError> {
    selected
        .verify_image(bytes, &selected.identity, &capabilities(tools))
        .map_err(CliError::Usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selection_requires_a_complete_audit_and_the_requested_tools() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("catalog.json");
        let write = |variants: &[&str]| {
            let data =
                json!({"schema":1, "revision":"abc", "toolchain":"test", "variants":variants});
            fs::write(&catalog, data.to_string()).unwrap();
        };
        let full = "oxreact-compact";
        let window = "oxreact-compact-window";
        let mut data = json!({"schema":"oxreact-v8-exclusion-audit/1","package":"oxreact-compact",
            "verdict":"pass","passed":true,"violations":[],"errors":[],"missingEvidence":[],
            "evidence":{"rustGraph":{"status":"pass"},"binary":{"status":"pass"},
                "imports":{"status":"pass"},"linkMap":{"status":"pass"},"runtimeTrace":{"status":"pass"}}});
        for (name, image) in [(full, "wide"), (window, "min")] {
            data["evidence"]["binary"]["sizeBytes"] = json!(image.len());
            data["evidence"]["binary"]["sha256"] = json!(crate::aot::sha256(image.as_bytes()));
            fs::write(
                dir.path().join(format!("{name}.audit.json")),
                data.to_string(),
            )
            .unwrap();
        }
        write(&[window]);
        assert!(select(&catalog, true).is_err());
        write(&[window, full]);
        let (_, small) = select(&catalog, false).unwrap();
        assert_eq!(small.id, window);
        assert_eq!(select(&catalog, true).unwrap().1.id, full);
        assert!(verify(&small, b"min", false).is_ok());
        assert!(verify(&small, b"min", true).is_err());
        assert!(verify(&small, b"mix", false).is_err());
        data["evidence"]["runtimeTrace"] = Value::Null;
        assert!(audit(&data).is_err());
        write(&["../unknown"]);
        assert!(select(&catalog, false).is_err());
    }
}
