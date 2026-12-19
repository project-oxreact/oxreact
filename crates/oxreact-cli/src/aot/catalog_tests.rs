// SPDX-License-Identifier: MIT
use super::*;
use serde_json::json;

const FULL: &str = "oxreact-compact";
const WINDOW: &str = "oxreact-compact-window";
const RECEIVER: &str = "oxreact-compact-uiir";

fn audit_record(image: &[u8], features: &[&str]) -> Value {
    let sha = crate::aot::sha256(image);
    json!({"schema":"oxreact-v8-exclusion-audit/1","package":"oxreact-compact",
    "verdict":"pass","passed":true,"violations":[],"errors":[],"missingEvidence":[],
    "evidence":{
        "rustGraph":{"status":"pass","v8Detected":false,"root":{"name":"oxreact-compact"},
            "featureClosure":{"verified":true,"violations":[],"activeFeatures":features}},
        "binary":{"status":"pass","v8Detected":false,"sizeBytes":image.len(),"sha256":sha,
            "architecture":std::env::consts::ARCH,"bits":64,"endian":"le",
            "markerScan":{"complete":true,"bytesScanned":image.len()}},
        "imports":{"status":"pass","v8Detected":false},
        "linkMap":{"status":"pass","v8Detected":false,"scanComplete":true},
        "runtimeTrace":{"status":"pass","v8Detected":false,"complete":true,
            "mainExeMatched":true,"platform":std::env::consts::OS,
            "processes":[{"role":"main","sha256":sha,"loadedComplete":true}]}
    }})
}

fn fixtures() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, image, features) in [
        (FULL, "wide", &["default", "developer-tools"][..]),
        (WINDOW, "min", &[]),
        (
            RECEIVER,
            "receiver",
            &["default", "developer-tools", "uiir"],
        ),
    ] {
        fs::write(
            dir.path().join(format!("{name}.audit.json")),
            audit_record(image.as_bytes(), features).to_string(),
        )
        .unwrap();
    }
    dir
}

fn write(path: &Path, names: &[&str], policy: Option<bool>) {
    let mut data = json!({"schema":1, "revision":"abc", "toolchain":"test", "variants":names});
    if let Some(required) = policy {
        data["schema"] = json!(2);
        data["requireUiirReceiver"] = json!(required);
    }
    fs::write(path, data.to_string()).unwrap();
}

#[test]
fn selection_requires_a_complete_audit_and_the_requested_tools() {
    let dir = fixtures();
    let path = dir.path().join("catalog.json");
    write(&path, &[WINDOW], None);
    assert!(select(&path, true).is_err());
    write(&path, &[WINDOW, FULL], None);
    let (_, small) = select(&path, false).unwrap();
    assert_eq!(small.variant.id, WINDOW);
    assert_eq!(select(&path, true).unwrap().1.variant.id, FULL);
    let profile = ImageProfile::Legacy(Profile {
        tools: false,
        uiir: false,
    });
    let plan = json!({"capabilities":["desktop","parser"],"packInputs":{"features":[]}});
    assert!(small.verify(b"min", profile, &plan).is_ok());
    assert!(
        small
            .verify(
                b"min",
                ImageProfile::Legacy(Profile {
                    tools: true,
                    uiir: false
                }),
                &plan
            )
            .is_err()
    );
    assert!(small.verify(b"mix", profile, &plan).is_err());
    for names in [&["../unknown"][..], &[FULL, FULL], &[RECEIVER], &[]] {
        write(&path, names, None);
        assert!(select(&path, false).is_err());
    }
    write(&path, &[WINDOW, FULL], None);
    let audit_path = dir.path().join(format!("{FULL}.audit.json"));
    for pointer in [
        "/evidence/runtimeTrace",
        "/evidence/linkMap/scanComplete",
        "/evidence/binary/architecture",
        "/evidence/runtimeTrace/processes/0/sha256",
        "/evidence/rustGraph/featureClosure/verified",
        "/evidence/binary/v8Detected",
        "/evidence/binary/markerScan/bytesScanned",
    ] {
        let mut bad = audit_record(b"wide", &["developer-tools"]);
        *bad.pointer_mut(pointer).unwrap() = Value::Null;
        fs::write(&audit_path, bad.to_string()).unwrap();
        assert!(select(&path, true).is_err(), "{pointer}");
    }
    for features in [
        &[][..],
        &["developer-tools", "uiir"],
        &["app-runtime", "developer-tools"],
    ] {
        fs::write(&audit_path, audit_record(b"wide", features).to_string()).unwrap();
        assert!(select(&path, true).is_err(), "{features:?}");
    }
}

#[test]
fn receiver_selection_preserves_the_application_profile_and_requires_hooks() {
    let dir = fixtures();
    let path = dir.path().join("catalog.json");
    let names = [RECEIVER, FULL, WINDOW];
    write(&path, &names, Some(false));
    let (_, plain) = select(&path, true).unwrap();
    assert_eq!(plain.variant.id, FULL);
    assert_eq!(select(&path, false).unwrap().1.variant.id, WINDOW);
    write(&path, &[FULL, WINDOW], Some(true));
    assert!(
        select(&path, true)
            .unwrap_err()
            .to_string()
            .contains(UIIR_RECEIVER)
    );
    write(&path, &names, Some(true));
    assert!(select(&path, false).is_err());
    let (_, wide) = select(&path, true).unwrap();
    assert_eq!(wide.variant.id, RECEIVER);
    assert_ne!(wide.variant.cache_key(), plain.variant.cache_key());
    let profile = ImageProfile::V1 {
        profile: Profile {
            tools: true,
            uiir: true,
        },
        app_runtime: false,
    };
    let plan = json!({"capabilities":["web-platform","frames","workers","developer-tools",UIIR_RECEIVER],"packInputs":{"features":[UIIR_RECEIVER]}});
    wide.verify(b"receiver", profile, &plan).unwrap();
    for untrusted in [
        ImageProfile::Legacy(profile.profile()),
        ImageProfile::V1 {
            profile: profile.profile(),
            app_runtime: true,
        },
    ] {
        assert!(
            wide.verify(b"receiver", untrusted, &plan)
                .unwrap_err()
                .to_string()
                .contains("record v1")
        );
    }
    assert!(
        wide.verify(
            b"receiver",
            ImageProfile::V1 {
                profile: Profile {
                    tools: true,
                    uiir: false
                },
                app_runtime: false
            },
            &plan
        )
        .is_err()
    );
    assert!(wide.verify(b"receive!", profile, &plan).is_err());
    assert!(
        wide.verify(
            b"receiver",
            profile,
            &json!({"capabilities":["developer-tools"],"packInputs":{"features":[]}})
        )
        .is_err()
    );
    assert!(
        plain
            .verify(
                b"wide",
                ImageProfile::V1 {
                    profile: Profile {
                        tools: true,
                        uiir: false
                    },
                    app_runtime: false
                },
                &plan
            )
            .is_err()
    );
    assert!(
        wide.verify(
            b"receiver",
            profile,
            &json!({"capabilities":["developer-tools",UIIR_RECEIVER,"native:plugin"],"packInputs":{"features":[UIIR_RECEIVER]}})
        )
        .is_err()
    );
    let mut extra = plan.clone();
    extra["packInputs"]["features"] = json!([UIIR_RECEIVER, "unknown-service"]);
    assert!(wide.verify(b"receiver", profile, &extra).is_err());
    // Prefer the larger feature set for a byte tie, independent of order.
    fs::write(
        dir.path().join(format!("{FULL}.audit.json")),
        audit_record(b"ordinary", &["developer-tools"]).to_string(),
    )
    .unwrap();
    write(&path, &[FULL, RECEIVER], Some(false));
    assert_eq!(select(&path, true).unwrap().1.variant.id, RECEIVER);
}

#[test]
#[ignore = "requires OXREACT_M4_DIR with audited variants, two policies and a web build"]
fn actual_catalog_images_match_the_final_plan() {
    use oxreact_compiler::{PlanInputs, analyze_with_inputs};
    let root = PathBuf::from(std::env::var_os("OXREACT_M4_DIR").expect("set OXREACT_M4_DIR"));
    let mut profiles = Vec::new();
    for (file, tools, receiver, id) in [
        ("prune.json", false, false, WINDOW),
        ("prune.json", true, false, FULL),
        ("require.json", true, true, RECEIVER),
    ] {
        let (path, selection) = select(&root.join(file), tools).unwrap();
        let bytes = fs::read(path).unwrap();
        let profile = crate::aot::verify_image(&bytes).unwrap();
        assert_eq!(
            profile.profile(),
            Profile {
                tools,
                uiir: receiver
            }
        );
        assert_eq!(selection.variant.id, id);
        let mut input = PlanInputs {
            developer_hooks: tools,
            ..Default::default()
        };
        if receiver {
            input.features.insert(UIIR_RECEIVER.into());
        }
        let plan = analyze_with_inputs(
            &root.join("project/dist"),
            "index.html",
            false,
            &input,
            None,
        )
        .unwrap();
        selection.verify(&bytes, profile, &plan).unwrap();
        assert!(plan["reasons"]["web-platform"].is_array());
        profiles.push((selection, bytes, profile, plan));
    }
    let [_, ordinary, planned] = profiles.as_slice() else {
        unreachable!()
    };
    assert!(ordinary.1.len() < planned.1.len());
    assert_eq!(ordinary.3["inputSha256"], planned.3["inputSha256"]);
    assert_ne!(ordinary.3["cacheKey"], planned.3["cacheKey"]);
    assert_eq!(ordinary.3["edges"], planned.3["edges"]);
    assert!(
        planned
            .0
            .verify(&ordinary.1, ordinary.2, &planned.3)
            .is_err()
    );
    assert!(
        ordinary
            .0
            .verify(&planned.1, planned.2, &ordinary.3)
            .is_err()
    );
}

#[test]
fn capability_record_is_exact_versioned_and_unique_across_sections() {
    let mut found = None;
    ImageProfile::scan(b"OXREACT_UIIR_PLAN OXREACT_UIIR_STATS", &mut found).unwrap();
    assert!(found.is_none());
    ImageProfile::scan(b"before\0OXREACT_COMPACT_CAPS_V1:110\0next", &mut found).unwrap();
    let record = found.unwrap();
    assert_eq!(record.profile().id(), RECEIVER);
    assert_eq!(
        record.descriptor().unwrap(),
        json!({
            "schema":1,"developerTools":true,"uiirReceiver":true,"appRuntime":false
        })
    );
    assert!(ImageProfile::scan(b"OXREACT_COMPACT_CAPS_V1:110\0", &mut found).is_err());
    for bad in [
        "V2:110\0",
        "V1:110",
        "V1:010\0",
        "V1:210\0",
        "V1:11",
        "V1:1100\0",
    ] {
        assert!(
            ImageProfile::scan(format!("OXREACT_COMPACT_CAPS_{bad}").as_bytes(), &mut None)
                .is_err(),
            "{bad}"
        );
    }
}
