// SPDX-License-Identifier: MIT
//! Integration tests for `squark update` subcommands and `updater` config packing.

use std::{fs, process::Command};

use squark_cli::config::ProjectConfig;
use squark_updater::{ReleaseManifest, SecretKey};

fn squark_bin() -> &'static str {
    env!("CARGO_BIN_EXE_squark")
}

#[test]
fn cli_update_keygen_archive_sign_and_manifest_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("keys/release.key");
    let pub_path = dir.path().join("keys/release.pub");

    // 1. Keygen
    let keygen = Command::new(squark_bin())
        .args(["update", "keygen", "--out"])
        .arg(&key_path)
        .arg("--pub-out")
        .arg(&pub_path)
        .output()
        .unwrap();
    assert!(
        keygen.status.success(),
        "keygen failed: {}",
        String::from_utf8_lossy(&keygen.stderr)
    );
    let pub_key = fs::read_to_string(&pub_path).unwrap();
    assert!(pub_key.trim().starts_with("ml-dsa-65:"));

    // 2. Archive a sample .app bundle
    let bundle = dir.path().join("Demo.app");
    fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    fs::write(bundle.join("Contents/Info.plist"), "<plist/>").unwrap();
    fs::write(bundle.join("Contents/MacOS/demo"), b"demo-macho-v2").unwrap();
    let archive = dir.path().join("Demo-2.0.0.app.tar.gz");
    let arch = Command::new(squark_bin())
        .args(["update", "archive"])
        .arg(&bundle)
        .arg("--out")
        .arg(&archive)
        .output()
        .unwrap();
    assert!(
        arch.status.success(),
        "archive failed: {}",
        String::from_utf8_lossy(&arch.stderr)
    );

    // 3. Sign via SQUARK_UPDATER_PRIVATE_KEY env var
    let secret_env = fs::read_to_string(&key_path).unwrap();
    let sig_path = dir.path().join("demo-arm64.sig.json");
    let sign = Command::new(squark_bin())
        .args([
            "update",
            "sign",
            archive.to_str().unwrap(),
            "--app",
            "org.example.demo",
            "--version",
            "2.0.0",
            "--target",
            "darwin-aarch64",
            "--out",
            sig_path.to_str().unwrap(),
        ])
        .env("SQUARK_UPDATER_PRIVATE_KEY", secret_env.trim())
        .output()
        .unwrap();
    assert!(
        sign.status.success(),
        "sign failed: {}",
        String::from_utf8_lossy(&sign.stderr)
    );

    // 4. Build latest.json manifest
    let manifest_path = dir.path().join("latest.json");
    let entry_arg = format!(
        "https://releases.example.com/Demo-2.0.0.app.tar.gz={}",
        sig_path.display()
    );
    let manifest = Command::new(squark_bin())
        .args([
            "update",
            "manifest",
            "--version",
            "2.0.0",
            "--notes",
            "Demo 2.0.0",
            "--entry",
            &entry_arg,
            "--out",
            manifest_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        manifest.status.success(),
        "manifest failed: {}",
        String::from_utf8_lossy(&manifest.stderr)
    );

    let parsed = ReleaseManifest::parse_json(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(parsed.version, "2.0.0");
    assert!(parsed.platforms.contains_key("darwin-aarch64"));
}

#[test]
fn project_config_validates_updater_section_and_rejects_http() {
    let dir = tempfile::tempdir().unwrap();
    let valid_pub = SecretKey::from_seed([9u8; 32]).public_key().encode();

    fs::write(
        dir.path().join("squark.config.json"),
        serde_json::json!({
            "name": "updater-demo",
            "updater": {
                "endpoint": "https://updates.example.com/latest.json",
                "publicKey": valid_pub,
            }
        })
        .to_string(),
    )
    .unwrap();
    let cfg = ProjectConfig::load(dir.path(), dir.path(), None).unwrap();
    assert!(cfg.raw.updater.is_some());

    fs::write(
        dir.path().join("squark.config.json"),
        serde_json::json!({
            "name": "updater-demo",
            "updater": {
                "endpoint": "http://updates.example.com/latest.json",
                "publicKey": valid_pub,
            }
        })
        .to_string(),
    )
    .unwrap();
    assert!(ProjectConfig::load(dir.path(), dir.path(), None).is_err());
}
