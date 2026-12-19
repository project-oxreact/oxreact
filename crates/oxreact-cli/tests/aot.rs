// SPDX-License-Identifier: MIT
//! Exercise the same command surface used by the npm wrapper.

use std::{fs, path::Path, process::Command};

use oxreact_cli::{
    inspect::inspect_bytes,
    pack::{MimeSpec, PackBuilder},
};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxreact"))
}

fn web(root: &Path) {
    fs::create_dir(root.join("dist")).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"name":"probe","version":"1.0.0"}"#,
    )
    .unwrap();
    fs::write(
        root.join("dist/index.html"),
        r#"<script type="module" src="./entry.js"></script>"#,
    )
    .unwrap();
    fs::write(
        root.join("dist/entry.js"),
        "throw Error('must never execute at build time');",
    )
    .unwrap();
}

#[test]
fn analyze_is_read_only_and_flags_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    web(root);
    let run = cli()
        .arg("analyze")
        .arg(root.join("dist"))
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(report["schema"], 1);
    assert_eq!(report["precalculation"]["rewrites"], 0);
    assert!(!root.join("target").exists());
    assert_eq!(fs::read_dir(root.join("dist")).unwrap().count(), 2);

    let build = || {
        let mut cmd = cli();
        cmd.arg("build")
            .arg(root)
            .args(["--skip-app-build", "--no-installer"])
            .env("OXREACT_AOT_DIR", root.join("target/oxreact"))
            .env("OXREACT_RUNTIME_BIN", env!("CARGO_BIN_EXE_oxreact"))
            .env("OXREACT_COMPACT_BIN", root.join("absent"));
        cmd
    };
    for flag in ["--strict-aot", "--compact-source", "--no-precalculation"] {
        let out = build().arg(flag).output().unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("require --runtime compact"),
            "{out:?}"
        );
    }
    assert!(
        !build()
            .arg("--experimental-precalculation")
            .output()
            .unwrap()
            .status
            .success()
    );
    for conflict in ["--strict-aot", "--no-precalculation", "--compact-source"] {
        let out = build()
            .args([
                "--runtime",
                "compact",
                "--experimental-precalculation",
                conflict,
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be used with"));
    }
    let missing = build().args(["--runtime", "compact"]).output().unwrap();
    assert!(String::from_utf8_lossy(&missing.stderr).contains("compact runtime unavailable"));
    let bad = root.join("bad-image");
    fs::write(&bad, oxreact_bytecode::abi_marker()).unwrap();
    let compact = || {
        let mut cmd = build();
        cmd.env("OXREACT_COMPACT_BIN", &bad)
            .args(["--runtime", "compact"]);
        cmd
    };
    for flag in ["--no-precalculation", "--compact-source"] {
        let out = compact().arg(flag).output().unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("incompatible compact runtime"),
            "{out:?}"
        );
    }
    let strict = compact().arg("--strict-aot").output().unwrap();
    assert!(!strict.status.success());
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("parser-free"),
        "{strict:?}"
    );
    assert!(!root.join("dist/probe").exists());
}

#[test]
fn compiler_namespace_is_not_available_to_web_assets() {
    let dir = tempfile::tempdir().unwrap();
    web(dir.path());
    let dist = dir.path().join("dist");
    fs::create_dir(dist.join("__oxreact_aot")).unwrap();
    fs::write(dist.join("__oxreact_aot/manifest.json"), "{}").unwrap();
    let path = dir.path().join("test.oxpak");
    let output = cli()
        .arg("pack")
        .arg(&dist)
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("reserved compiler artifact path"),
        "{output:?}"
    );
    assert!(!path.exists());
}

#[test]
fn inspector_checks_both_digests_without_running_the_module() {
    let dir = tempfile::tempdir().unwrap();
    web(dir.path());
    let dist = dir.path().join("dist");
    let extras = oxreact_bytecode::precompile(&dist, "index.html").unwrap();
    for tamper in ["", ".qbc", "entry.js"] {
        let mut builder = PackBuilder::new();
        let sources = ["index.html", "entry.js"]
            .into_iter()
            .map(|name| (format!("/{name}"), fs::read(dist.join(name)).unwrap()));
        for (path, mut bytes) in sources.chain(extras.iter().cloned()) {
            if !tamper.is_empty() && path.ends_with(tamper) {
                bytes[0] ^= 1;
            }
            builder
                .add_entry(path, MimeSpec::from_mime("application/octet-stream"), bytes)
                .unwrap();
        }
        // Recompute all archive checksums, leaving only the artifact mismatch.
        let bytes = builder.build_v2().unwrap();
        let result = inspect_bytes(&bytes);
        if tamper.is_empty() {
            let summary = result.unwrap().pack.unwrap().compact.unwrap();
            assert_eq!(summary.engine, "quickjs-ng");
            assert_eq!(summary.modules, 1);
            assert!(summary.bytecode_bytes > 0);
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("compact artifact mismatch")
            );
        }
    }
}

#[test]
fn reports_and_cache_cannot_replace_the_runtime_or_enter_the_pack() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    web(root);
    for (where_to, output, expected) in [
        ("dist/nested", "bin", "outside the web build"),
        ("artifacts", "artifacts/build-report.json", "separate from"),
        ("artifacts", "artifacts/bytecode/output", "separate from"),
        ("artifacts", "bin", "incompatible compact runtime"),
    ] {
        let out = cli()
            .arg("build")
            .arg(root)
            .args([
                "--runtime",
                "compact",
                "--explain",
                "--skip-app-build",
                "--no-installer",
                "--out",
            ])
            .arg(root.join(output))
            .env("OXREACT_AOT_DIR", root.join(where_to))
            .env("OXREACT_COMPACT_BIN", env!("CARGO_BIN_EXE_oxreact"))
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{out:?}"
        );
        assert!(!root.join(output).is_file());
    }
    assert!(!root.join("dist/nested").exists());
}

#[test]
fn inspection_distinguishes_module_identity_from_the_shared_source_path() {
    let dir = tempfile::tempdir().unwrap();
    web(dir.path());
    let dist = dir.path().join("dist");
    let html = r#"<script type="module" src="./entry.js?version=1"></script>
                  <script type="module" src="./entry.js?version=2"></script>"#;
    fs::write(dist.join("index.html"), html).unwrap();
    let mut builder = PackBuilder::new();
    let sources = ["index.html", "entry.js"]
        .into_iter()
        .map(|file| (format!("/{file}"), fs::read(dist.join(file)).unwrap()));
    let extras = oxreact_bytecode::precompile(&dist, "index.html").unwrap();
    for (path, data) in sources.chain(extras) {
        builder
            .add_entry(path, MimeSpec::from_mime("application/octet-stream"), data)
            .unwrap();
    }
    let summary = inspect_bytes(&builder.build_v2().unwrap())
        .unwrap()
        .pack
        .unwrap()
        .compact
        .unwrap();
    assert_eq!(summary.modules, 3);
}
