// SPDX-License-Identifier: MIT
//! Integration tests for `oxreact update` subcommands and `updater` config packing.

use std::{fs, process::Command};

use oxreact_cli::config::ProjectConfig;
use oxreact_updater::{ReleaseManifest, SecretKey};

fn oxreact_bin() -> &'static str {
    env!("CARGO_BIN_EXE_oxreact")
}

#[test]
fn cli_update_keygen_archive_sign_and_manifest_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("keys/release.key");
    let pub_path = dir.path().join("keys/release.pub");

    // 1. Keygen
    let keygen = Command::new(oxreact_bin())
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
    let arch = Command::new(oxreact_bin())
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

    // 3. Sign via OXREACT_UPDATER_PRIVATE_KEY env var
    let secret_env = fs::read_to_string(&key_path).unwrap();
    let sig_path = dir.path().join("demo-arm64.sig.json");
    let sign = Command::new(oxreact_bin())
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
        .env("OXREACT_UPDATER_PRIVATE_KEY", secret_env.trim())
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
    let manifest = Command::new(oxreact_bin())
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
        dir.path().join("oxreact.config.json"),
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
        dir.path().join("oxreact.config.json"),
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

#[test]
fn project_config_accepts_a_key_list_and_rejects_bad_ones_before_building() {
    let dir = tempfile::tempdir().unwrap();
    let keys: Vec<String> = (1u8..=5)
        .map(|seed| SecretKey::from_seed([seed; 32]).public_key().encode())
        .collect();
    let endpoint = "https://updates.example.com/latest.json";
    let load = |updater: serde_json::Value| {
        fs::write(
            dir.path().join("oxreact.config.json"),
            serde_json::json!({ "name": "updater-demo", "updater": updater }).to_string(),
        )
        .unwrap();
        ProjectConfig::load(dir.path(), dir.path(), None)
    };

    // One to four keys.
    for count in 1..=4 {
        let cfg = load(serde_json::json!({ "endpoint": endpoint, "publicKeys": &keys[..count] }))
            .unwrap();
        assert_eq!(cfg.raw.updater.unwrap().public_keys.unwrap().len(), count);
    }
    // The single-key form still works.
    assert!(load(serde_json::json!({ "endpoint": endpoint, "publicKey": &keys[0] })).is_ok());

    for (case, updater, message) in [
        (
            "both spellings",
            serde_json::json!({ "endpoint": endpoint, "publicKey": &keys[0], "publicKeys": [&keys[1]] }),
            "not both",
        ),
        (
            "neither",
            serde_json::json!({ "endpoint": endpoint }),
            "needs publicKey or publicKeys",
        ),
        (
            "empty list",
            serde_json::json!({ "endpoint": endpoint, "publicKeys": [] }),
            "at least one",
        ),
        (
            "duplicate",
            serde_json::json!({ "endpoint": endpoint, "publicKeys": [&keys[0], &keys[1], &keys[0]] }),
            "repeats",
        ),
        (
            "five keys",
            serde_json::json!({ "endpoint": endpoint, "publicKeys": &keys[..5] }),
            "at most 4",
        ),
        (
            "malformed key",
            serde_json::json!({ "endpoint": endpoint, "publicKeys": [&keys[0], "ml-dsa-65:AAAA"] }),
            "public key 2",
        ),
        (
            "other scheme",
            serde_json::json!({ "endpoint": endpoint, "publicKeys": ["ed25519:AAAA"] }),
            "public key 1",
        ),
    ] {
        let error = load(updater).expect_err(case).to_string();
        assert!(error.contains(message), "{case}: {error}");
    }
}

/// Runs `oxreact` and returns its output, failing the test with stderr on error.
fn run_ok(args: &[&std::ffi::OsStr], key: Option<&str>) -> std::process::Output {
    let mut command = Command::new(oxreact_bin());
    command.args(args);
    if let Some(key) = key {
        command.env("OXREACT_UPDATER_PRIVATE_KEY", key);
    }
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "oxreact {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
fn sign_from_artifacts_signs_every_build_record_and_verifies_like_an_installed_app() {
    use oxreact_updater::{
        MAX_ARTIFACT_BYTES, PublicKey, PublicKeys, Target, evaluate_manifest, verify_reader,
    };
    use semver::Version;

    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("dist");
    fs::create_dir_all(&out).unwrap();
    let key_path = dir.path().join("keys/release.key");
    let pub_path = dir.path().join("keys/release.pub");
    run_ok(
        &[
            "update".as_ref(),
            "keygen".as_ref(),
            "--out".as_ref(),
            key_path.as_os_str(),
            "--pub-out".as_ref(),
            pub_path.as_os_str(),
        ],
        None,
    );
    let public = PublicKey::parse(fs::read_to_string(&pub_path).unwrap().trim()).unwrap();

    // The records a build writes: an AppImage, an NSIS setup program and a
    // universal macOS disk image whose signed .app both targets update from.
    let appimage = out.join("Notes-1.1.0-x86_64.AppImage");
    let setup = out.join("Notes-1.1.0-x64-setup.exe");
    let dmg = out.join("Notes-1.1.0.dmg");
    let bundle = out.join("Notes.app");
    fs::write(&appimage, b"appimage-1.1.0").unwrap();
    fs::write(&setup, b"nsis-1.1.0").unwrap();
    fs::write(&dmg, b"dmg-not-an-update-file").unwrap();
    fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    fs::write(bundle.join("Contents/Info.plist"), "<plist/>").unwrap();
    fs::write(bundle.join("Contents/MacOS/notes"), b"macho-1.1.0").unwrap();
    let record = |os: &str,
                  arch: &str,
                  kind: &str,
                  path: &std::path::Path,
                  bundle: Option<&std::path::Path>| {
        serde_json::json!({
            "identifier": "org.example.notes", "version": "1.1.0", "os": os, "arch": arch,
            "kind": kind, "path": path, "bytes": 1, "signed": true, "bundle_path": bundle,
        })
    };
    let records = out.join("artifacts.json");
    fs::write(
        &records,
        serde_json::to_vec(&serde_json::json!([
            record("linux", "x86_64", "AppImage", &appimage, None),
            record("windows", "x86_64", "Nsis", &setup, None),
            record("darwin", "aarch64", "Dmg", &dmg, Some(&bundle)),
            record("darwin", "x86_64", "Dmg", &dmg, Some(&bundle)),
        ]))
        .unwrap(),
    )
    .unwrap();

    let signed = run_ok(
        &[
            "update".as_ref(),
            "sign".as_ref(),
            "--from-artifacts".as_ref(),
            records.as_os_str(),
            "--key".as_ref(),
            key_path.as_os_str(),
        ],
        None,
    );
    assert_eq!(
        String::from_utf8_lossy(&signed.stdout)
            .matches("signed ")
            .count(),
        4
    );

    // One archive serves both macOS targets, with a signature per target; the
    // disk image itself is never an update file.
    let archive = out.join("Notes-1.1.0.app.tar.gz");
    assert!(archive.is_file());
    assert!(!out.join("Notes-1.1.0.dmg.sig.json").exists());
    let fragment = |name: &str| -> oxreact_updater::SignedFragment {
        serde_json::from_slice(&fs::read(out.join(name)).unwrap()).unwrap()
    };
    let arm = fragment("Notes-1.1.0.app.tar.gz.darwin-aarch64.sig.json");
    let intel = fragment("Notes-1.1.0.app.tar.gz.darwin-x86_64.sig.json");
    assert_eq!(arm.sha256, intel.sha256);
    assert_ne!(
        arm.signature, intel.signature,
        "each target signs its own payload"
    );

    let manifest_path = out.join("latest.json");
    let entry = |url: &str, sig: &str| format!("{url}={}", out.join(sig).display());
    let entries = [
        entry(
            "https://example.org/Notes-1.1.0-x86_64.AppImage",
            "Notes-1.1.0-x86_64.AppImage.sig.json",
        ),
        entry(
            "https://example.org/Notes-1.1.0-x64-setup.exe",
            "Notes-1.1.0-x64-setup.exe.sig.json",
        ),
        entry(
            "https://example.org/Notes-1.1.0.app.tar.gz",
            "Notes-1.1.0.app.tar.gz.darwin-aarch64.sig.json",
        ),
        entry(
            "https://example.org/Notes-1.1.0.app.tar.gz",
            "Notes-1.1.0.app.tar.gz.darwin-x86_64.sig.json",
        ),
    ];
    let mut args: Vec<&std::ffi::OsStr> = vec![
        "update".as_ref(),
        "manifest".as_ref(),
        "--version".as_ref(),
        "1.1.0".as_ref(),
    ];
    for entry in &entries {
        args.push("--entry".as_ref());
        args.push(std::ffi::OsStr::new(entry));
    }
    args.extend(["--out".as_ref(), manifest_path.as_os_str()]);
    run_ok(&args, None);

    // An installed 1.0.0 app accepts each target's file and nothing else.
    let manifest = ReleaseManifest::parse_json(&fs::read(&manifest_path).unwrap()).unwrap();
    let files = [
        (Target::LinuxX86_64, &appimage),
        (Target::WindowsX86_64, &setup),
        (Target::DarwinAarch64, &archive),
        (Target::DarwinX86_64, &archive),
    ];
    for (target, file) in files {
        let update = evaluate_manifest(
            &manifest,
            "org.example.notes",
            &Version::parse("1.0.0").unwrap(),
            target,
            &PublicKeys::single(public.clone()),
        )
        .unwrap()
        .unwrap_or_else(|| panic!("{target} should have an update"));
        verify_reader(
            fs::File::open(file).unwrap(),
            &PublicKeys::single(public.clone()),
            &update.payload(),
            &update.signature,
            MAX_ARTIFACT_BYTES,
        )
        .unwrap_or_else(|err| panic!("{target}: {err}"));
        // Another app's identifier is refused; an app already on 1.1.0 is up to date.
        assert!(
            evaluate_manifest(
                &manifest,
                "org.example.other",
                &Version::parse("1.0.0").unwrap(),
                target,
                &PublicKeys::single(public.clone())
            )
            .is_err()
        );
        assert!(
            evaluate_manifest(
                &manifest,
                "org.example.notes",
                &Version::parse("1.1.0").unwrap(),
                target,
                &PublicKeys::single(public.clone())
            )
            .unwrap()
            .is_none(),
            "an app already on 1.1.0 is not offered 1.1.0"
        );
        // The bytes of a different target's file never verify.
        let other = if file == &appimage { &setup } else { &appimage };
        assert!(
            verify_reader(
                fs::File::open(other).unwrap(),
                &PublicKeys::single(public.clone()),
                &update.payload(),
                &update.signature,
                MAX_ARTIFACT_BYTES
            )
            .is_err()
        );
    }
}

#[test]
fn sign_from_artifacts_rejects_empty_mismatched_and_conflicting_input() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("keys/release.key");
    run_ok(
        &[
            "update".as_ref(),
            "keygen".as_ref(),
            "--out".as_ref(),
            key_path.as_os_str(),
        ],
        None,
    );
    let sign = |records: &str| {
        let path = dir.path().join("records.json");
        fs::write(&path, records).unwrap();
        Command::new(oxreact_bin())
            .args(["update", "sign", "--from-artifacts"])
            .arg(&path)
            .arg("--key")
            .arg(&key_path)
            .output()
            .unwrap()
    };
    let stderr = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).into_owned();

    let empty = sign("[]");
    assert!(!empty.status.success());
    assert!(
        stderr(&empty).contains("no installers to sign"),
        "{}",
        stderr(&empty)
    );

    let file = dir.path().join("a.AppImage");
    fs::write(&file, b"x").unwrap();
    let mismatched = sign(&format!(
        r#"[{{"identifier":"a.b","version":"1.0.0","os":"windows","arch":"x86_64","kind":"AppImage","path":{:?},"bundle_path":null}}]"#,
        file
    ));
    assert!(!mismatched.status.success());
    assert!(
        stderr(&mismatched).contains("recorded for os"),
        "{}",
        stderr(&mismatched)
    );

    let missing_bundle = sign(&format!(
        r#"[{{"identifier":"a.b","version":"1.0.0","os":"darwin","arch":"aarch64","kind":"Dmg","path":{:?},"bundle_path":null}}]"#,
        file
    ));
    assert!(!missing_bundle.status.success());
    assert!(
        stderr(&missing_bundle).contains("no signed .app"),
        "{}",
        stderr(&missing_bundle)
    );

    // The identity comes from the records, so it cannot also be typed in.
    let conflict = Command::new(oxreact_bin())
        .args([
            "update",
            "sign",
            "--from-artifacts",
            "r.json",
            "--app",
            "a.b",
        ])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(
        stderr(&conflict).contains("cannot be used with"),
        "{}",
        stderr(&conflict)
    );
}

#[test]
fn build_writes_artifact_records_and_signing_an_installer_less_build_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("build.mjs"),
        "import fs from 'node:fs';\nfs.mkdirSync('build', {recursive: true});\nfs.writeFileSync('build/index.html', '<!DOCTYPE html><html><body>hi</body></html>');\n",
    )
    .unwrap();
    fs::write(
        app.join("oxreact.config.ts"),
        r#"export default {
  name: "records",
  distribution: { identifier: "org.example.Records", version: "1.0.0" },
  build: { command: "node build.mjs", distDir: "build" },
};
"#,
    )
    .unwrap();
    // Any ELF file passes for the runtime of a build that makes no installer.
    let runtime = dir.path().join("runtime");
    let mut elf = vec![0u8; 320];
    elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    elf[16] = 2;
    elf[18] = 62;
    elf[20] = 1;
    elf[40] = 64;
    elf[52] = 64;
    elf[58] = 64;
    elf[60] = 3;
    elf[62] = 2;
    let (rodata, strings, names) = (128, 192, b"\0.rodata\0.shstrtab\0");
    elf[rodata] = 1;
    elf[rodata + 4] = 1;
    elf[rodata + 8] = 2;
    elf[rodata + 24..rodata + 32].copy_from_slice(&256u64.to_le_bytes());
    elf[rodata + 32] = 32;
    elf[strings] = 9;
    elf[strings + 4] = 3;
    elf[strings + 24..strings + 32].copy_from_slice(&288u64.to_le_bytes());
    elf[strings + 32] = names.len() as u8;
    elf[256..288].copy_from_slice(&oxreact_types::pack::runtime_hooks::RUNTIME_HOOK_TEMPLATE);
    elf[288..288 + names.len()].copy_from_slice(names);
    fs::write(&runtime, elf).unwrap();

    let records = dir.path().join("out/artifacts.json");
    run_ok(
        &[
            "build".as_ref(),
            "--no-installer".as_ref(),
            app.as_os_str(),
            "--runtime".as_ref(),
            runtime.as_os_str(),
            "--artifacts-json".as_ref(),
            records.as_os_str(),
        ],
        None,
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&records).unwrap()).unwrap(),
        serde_json::json!([])
    );

    let key = dir.path().join("keys/release.key");
    run_ok(
        &[
            "update".as_ref(),
            "keygen".as_ref(),
            "--out".as_ref(),
            key.as_os_str(),
        ],
        None,
    );
    let sign = Command::new(oxreact_bin())
        .args(["update", "sign", "--from-artifacts"])
        .arg(&records)
        .arg("--key")
        .arg(&key)
        .output()
        .unwrap();
    assert!(!sign.status.success());
    assert!(String::from_utf8_lossy(&sign.stderr).contains("--no-installer"));
}
