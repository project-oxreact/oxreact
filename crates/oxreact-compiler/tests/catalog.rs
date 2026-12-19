// SPDX-License-Identifier: MIT
//! A catalog can only authorize features that the selected image actually
//! advertises. A complete app needs more evidence than developer-tool selection.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use oxreact_compiler::runtime::{
    RuntimeIdentity, RuntimeImage, Variant, select_runtime, select_verified,
};
use oxreact_compiler::{PlanInputs, analyze_with_images, analyze_with_inputs};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn identity() -> RuntimeIdentity {
    RuntimeIdentity {
        target: "x86_64-unknown-linux-gnu".into(),
        toolchain: "rustc 1.98.1".into(),
        revision: "test".into(),
        engine: "quickjs-ng+flags".into(),
        abi: "abi1".into(),
        native_modules: BTreeMap::from([("desktop".into(), sha(b"module"))]),
    }
}

fn record(id: &str, image: &[u8], features: BTreeSet<String>) -> Variant {
    Variant {
        id: id.into(),
        identity: identity(),
        capabilities: features,
        bytes: image.len() as u64,
        sha256: sha(image),
        verified_v8_free: true,
    }
}

fn image<'a>(
    variant: &'a Variant,
    bytes: &'a [u8],
    identity: &'a RuntimeIdentity,
    advertised: &'a BTreeSet<String>,
) -> RuntimeImage<'a> {
    RuntimeImage {
        variant,
        bytes,
        identity,
        advertised,
    }
}

#[test]
fn verifies_exact_image_identity_native_digests_and_transitive_features() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("index.html"),
        "<script>window[key]();</script>",
    )
    .unwrap();
    let names = ["desktop".to_owned()];
    let inputs = PlanInputs {
        native_modules: &names,
        developer_hooks: true,
        prelude: Some(("/start.js", b"void 0;")),
        features: ["audio-driver".into()].into(),
    };
    let plan = analyze_with_inputs(dir.path(), "index.html", false, &inputs, None).unwrap();
    let needed: BTreeSet<String> = serde_json::from_value(plan["capabilities"].clone()).unwrap();
    let variant = record("app", b"application", needed.clone());
    let expected = identity();
    let advertised = needed.clone();
    let candidate = image(&variant, b"application", &expected, &advertised);
    let select = |images: &[RuntimeImage<'_>]| {
        analyze_with_images(dir.path(), "index.html", false, &inputs, &expected, images)
    };
    let report = select(std::slice::from_ref(&candidate)).unwrap();
    assert_eq!(report["runtime"]["verified"], true);
    assert_eq!(report["runtime"]["selected"], "app");
    assert!(select(&[]).is_err());
    for name in [
        "developer-tools",
        "audio-driver",
        "native:desktop",
        "preloads",
        "gpu",
        "workers",
        "shared-workers",
        "service-workers",
        "frames",
        "parser",
        "loader",
        "messaging",
        "dom",
        "storage",
    ] {
        assert!(needed.contains(name), "{name}");
    }
    for name in &needed {
        let mut reduced = needed.clone();
        assert!(reduced.remove(name));
        let wrong = record("cut", b"narrow", reduced.clone());
        let err = select(&[image(&wrong, b"narrow", &expected, &reduced)]).unwrap_err();
        assert!(err.contains(name), "{name} {err}");
        assert!(select(&[image(&variant, b"application", &expected, &reduced)]).is_err());
    }
    for index in 0..6 {
        let mut changed = identity();
        match index {
            0 => changed.engine.push('2'),
            1 => changed.target = "aarch64-apple-darwin".into(),
            2 => changed.toolchain.push('2'),
            3 => changed.revision.push('2'),
            4 => changed.abi.push('2'),
            _ => {
                changed.native_modules.insert("desktop".into(), sha(b"new"));
            }
        }
        assert!(select(&[image(&variant, b"application", &changed, &advertised)]).is_err());
        let other = Variant {
            identity: changed.clone(),
            ..variant.clone()
        };
        assert_ne!(other.cache_key(), variant.cache_key());
        assert!(select(&[image(&other, b"application", &changed, &advertised)]).is_err());
        let rebuilt = analyze_with_images(
            dir.path(),
            "index.html",
            false,
            &inputs,
            &changed,
            &[image(&other, b"application", &changed, &advertised)],
        )
        .unwrap();
        assert_ne!(rebuilt["cacheKey"], report["cacheKey"]);
    }
    let no_digest = RuntimeIdentity {
        native_modules: BTreeMap::new(),
        ..identity()
    };
    let invalid = Variant {
        identity: no_digest.clone(),
        ..variant
    };
    assert!(
        select_verified(
            &no_digest,
            &needed,
            &[image(&invalid, b"application", &no_digest, &advertised)]
        )
        .unwrap_err()
        .contains("native module digest")
    );
}

#[test]
fn rejects_catalog_ambiguity_partial_feature_graphs_and_corrupt_images() {
    let target = identity();
    let root = BTreeSet::from(["clipboard".to_owned()]);
    let features = BTreeSet::from(["clipboard".to_owned(), "files".to_owned()]);
    let missing = record("short", b"inc", root.clone());
    assert!(
        select_runtime(&target, &root, &[missing])
            .unwrap_err()
            .contains("files")
    );
    let compact = record("short", b"short", features.clone());
    let full = record("wide", b"wider!", features.clone());
    for unsupported in ["native:unlinked", "canvas"] {
        let mut spoof = full.clone();
        spoof.capabilities.insert(unsupported.into());
        assert!(
            spoof
                .verify_image(b"wider!", &target, &spoof.capabilities)
                .is_err()
        );
        assert!(select_runtime(&target, &root, &[spoof]).is_err());
    }
    let mut dup = full.clone();
    dup.id = compact.id.clone();
    assert!(
        select_runtime(&target, &root, &[compact.clone(), dup])
            .unwrap_err()
            .contains("duplicate")
    );
    let mut inconsistent = compact.clone();
    inconsistent.id = "alias".into();
    inconsistent.capabilities.remove("files");
    assert!(
        select_runtime(&target, &root, &[compact.clone(), inconsistent])
            .unwrap_err()
            .contains("conflicting")
    );
    let bad = image(&compact, b"wrong", &target, &features);
    let good = image(&full, b"wider!", &target, &features);
    assert!(
        select_verified(&target, &root, &[good, bad])
            .unwrap_err()
            .contains("image")
    );
    for malformed in [
        Variant {
            id: "../out".into(),
            ..compact.clone()
        },
        Variant {
            sha256: "0".repeat(63),
            ..compact.clone()
        },
        Variant {
            verified_v8_free: false,
            ..compact.clone()
        },
        Variant {
            bytes: 0,
            ..compact.clone()
        },
    ] {
        assert!(select_runtime(&target, &root, &[malformed]).is_err());
    }
}

#[test]
#[ignore = "requires existing audited Linux catalog in target/aot/finish/catalog"]
fn linux_audited_templates_are_packaging_profiles_only() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/aot/finish/catalog");
    let json =
        |name: &str| serde_json::from_slice::<Value>(&fs::read(path.join(name)).unwrap()).unwrap();
    let catalog = json("catalog.json");
    let descriptor = &json("ctr-results.json")["descriptor"];
    let identity = RuntimeIdentity {
        target: format!(
            "{}-{}",
            descriptor["os"].as_str().unwrap(),
            descriptor["arch"].as_str().unwrap()
        ),
        engine: descriptor["engineBuild"].as_str().unwrap().into(),
        abi: descriptor.to_string(),
        revision: catalog["revision"].as_str().unwrap().into(),
        toolchain: catalog["toolchain"].as_str().unwrap().into(),
        native_modules: BTreeMap::new(),
    };
    let mut rows = Vec::new();
    for id in catalog["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
    {
        let audit = json(&format!("{id}.audit.json"));
        assert_eq!(audit["schema"], "oxreact-v8-exclusion-audit/1");
        assert_eq!(audit["package"], "oxreact-compact");
        assert_eq!(audit["passed"], true);
        assert_eq!(audit["verdict"], "pass");
        for field in ["errors", "violations", "missingEvidence"] {
            assert!(audit[field].as_array().unwrap().is_empty());
        }
        let evidence = &audit["evidence"];
        for layer in ["rustGraph", "binary", "imports", "linkMap", "runtimeTrace"] {
            assert_eq!(evidence[layer]["status"], "pass");
        }
        let bytes = fs::read(path.join(id)).unwrap();
        assert_eq!(&bytes[..6], b"\x7fELF\x02\x01");
        assert_eq!(&bytes[18..20], &[62, 0]);
        let has = |marker: &str| {
            bytes
                .windows(marker.len())
                .any(|slice| slice == marker.as_bytes())
        };
        assert!(has(&format!("OXREACT_COMPACT_ABI_V1:{}", identity.engine)));
        let tools = has("OXREACT-COMPACT-QUICKJS-NG-0001!");
        assert_ne!(tools, has("OXREACT-COMPACT-QUICKJS-NG-0001-"));
        let mut advertised = BTreeSet::from(["full-compact".to_string()]);
        if tools {
            advertised.insert("developer-tools".into());
        }
        let mut claims = BTreeSet::from(["full-compact".to_string()]);
        if id == "oxreact-compact" {
            claims.insert("developer-tools".into());
        }
        let variant = Variant {
            id: id.into(),
            identity: identity.clone(),
            capabilities: claims,
            bytes: evidence["binary"]["sizeBytes"].as_u64().unwrap(),
            sha256: evidence["binary"]["sha256"].as_str().unwrap().into(),
            verified_v8_free: true,
        };
        rows.push((variant, bytes, advertised));
    }
    let images: Vec<_> = rows
        .iter()
        .map(|(v, bytes, ad)| image(v, bytes, &identity, ad))
        .collect();
    let sealed = select_verified(&identity, &["full-compact".to_owned()].into(), &images).unwrap();
    let hooks = select_verified(
        &identity,
        &["full-compact".to_owned(), "developer-tools".to_owned()].into(),
        &images,
    )
    .unwrap();
    assert_eq!(sealed.id, "oxreact-compact-window");
    assert_eq!(hooks.id, "oxreact-compact");
    assert!(sealed.bytes < hooks.bytes);
    println!(
        "audited window {} bytes, developer {} bytes",
        sealed.bytes, hooks.bytes
    );
    let dir = path.join("../../fixtures/counter/dist");
    let err = analyze_with_images(
        &dir,
        "index.html",
        false,
        &PlanInputs::default(),
        &identity,
        &images,
    )
    .unwrap_err();
    assert!(
        err.contains("javascript") && err.contains("parser"),
        "{err}"
    );
}
