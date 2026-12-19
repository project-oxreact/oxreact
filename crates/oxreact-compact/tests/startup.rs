// SPDX-License-Identifier: MIT
//! Exercise the real headless document and first paint without a window.
#![cfg(feature = "developer-tools")]

use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_types::pack::DOCUMENT_PATH;
use serde_json::{Value, json};
use std::{fs, process::Command};

fn launch(profile: bool, corrupt: bool) -> std::process::Output {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let html = r#"<!doctype html><p>initial</p><script type="module" src="./private.js"></script>"#;
    let mut pack = PackBuilder::new();
    let binary = MimeSpec::from_mime("application/octet-stream");
    let document = compile_html_to_document_bin(html, "/index.html").unwrap();
    pack.add_entry(DOCUMENT_PATH, binary.clone(), document.bytes)
        .unwrap();
    for (path, src) in [
        ("index.html", html),
        (
            "private.js",
            r#"
            await new Promise(resolve => requestAnimationFrame(resolve));
            document.querySelector("p").textContent = "loaded";
        "#,
        ),
        ("unused.js", "export const lazy = 1"),
    ] {
        let file = dir.join(path);
        fs::write(&file, src).unwrap();
        pack.add_entry(
            format!("/{path}"),
            MimeSpec::from_path(&file),
            src.as_bytes().to_vec(),
        )
        .unwrap();
    }
    let mut extras = oxreact_bytecode::precompile(dir, "index.html").unwrap();
    if corrupt {
        let manifest = extras
            .iter()
            .find(|(k, _)| k.ends_with("/manifest.json"))
            .unwrap();
        let manifest: Value = serde_json::from_slice(&manifest.1).unwrap();
        let unused = manifest["modules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["url"] == "/unused.js")
            .unwrap();
        let image = extras
            .iter_mut()
            .find(|(k, _)| unused["artifact"] == *k)
            .unwrap();
        image.1[0] ^= 1;
    }
    for (path, data) in extras {
        pack.add_entry(path, binary.clone(), data).unwrap();
    }
    fs::write(dir.join("fixture.oxpak"), pack.build_v2().unwrap()).unwrap();
    fs::write(dir.join("trace.json"), r#"[{"resize":[810,600]}]"#).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_oxreact-compact"));
    child
        .current_dir(dir)
        .env("XDG_DATA_HOME", dir)
        .env_remove("OXREACT_STARTUP_PROFILE");
    if profile {
        child.env("OXREACT_STARTUP_PROFILE", "1");
    }
    child
        .args([
            "--headless",
            "--pack",
            "fixture.oxpak",
            "--trace",
            "trace.json",
            "--eval",
            "[document.readyState,document.querySelector('p').textContent,innerWidth]",
        ])
        .output()
        .unwrap()
}

#[test]
fn phases_are_opt_in_once_per_document_and_do_not_change_startup() {
    let plain = launch(false, false);
    let profiled = launch(true, false);
    for output in [&plain, &profiled] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["results"][1], json!(["complete", "loaded", 810]));
        assert_eq!(report["bytecodeManifest"], true);
        assert_eq!(report["shutdown"], true);
    }
    assert_eq!(plain.stdout, profiled.stdout);
    assert!(!String::from_utf8_lossy(&plain.stderr).contains("oxreact-startup compact-"));
    let log = String::from_utf8(profiled.stderr).unwrap();
    assert!(!log.contains("private.js"));
    let phases: Vec<_> = log
        .lines()
        .filter_map(|line| {
            let sample = line
                .strip_prefix("oxreact-startup compact-")?
                .strip_suffix(" ms")?;
            let (name, value) = sample.split_once(' ').unwrap();
            let ms: f64 = value.parse().unwrap();
            assert!(ms.is_finite() && ms >= 0.);
            Some(name)
        })
        .collect();
    assert_eq!(
        phases,
        [
            "trust",
            "host",
            "realm",
            "document-decode",
            "dom-modules",
            "dom-start",
            "initial-scripts",
            "initial-turn",
            "open",
            "first-frame-turn",
            "first-layout",
            "first-paint",
            "first-commit",
        ]
    );
}

#[test]
fn invalid_lazy_module_stops_before_host_startup_even_with_profiling() {
    let output = launch(true, true);
    assert!(!output.status.success());
    let log = String::from_utf8(output.stderr).unwrap();
    assert!(
        log.contains("invalid compact bytecode length or digest for /unused.js"),
        "{log}"
    );
    assert!(log.contains("oxreact-startup compact-trust "));
    assert!(!log.contains("oxreact-startup compact-host "));
    assert!(!log.contains("oxreact-startup compact-first-commit "));
}
