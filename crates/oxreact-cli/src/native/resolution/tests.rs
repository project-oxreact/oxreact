// SPDX-License-Identifier: MIT
use super::*;
use crate::{
    config::RawNativeConfig,
    native::{RuntimeProfile, build_native_runtime},
};

fn write_crate(dir: &Path, name: &str, version: &str, manifest: &str, body: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname={name:?}\nversion={version:?}\nedition='2024'\n{manifest}\n"),
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), body).unwrap();
}

fn fixture(source: &Path, app: &Path) -> RawNativeConfig {
    let crates = source.join("crates");
    write_crate(
        &crates.join("oxreact-host"),
        "oxreact-host",
        "0.5.0",
        "",
        r#"pub fn runtime_main<T>(native: Option<T>) -> std::process::ExitCode {
            assert_eq!(native.is_none(), std::env::args().nth(1).as_deref() == Some("--crash-monitor"));
            std::process::ExitCode::SUCCESS
        }"#,
    );
    write_crate(
        &crates.join("oxreact-compact"),
        "oxreact-compact",
        "0.5.0",
        "[features]\napp-runtime=[]",
        r#"#[cfg(feature="app-runtime")] pub mod native_runtime {
            pub fn runtime_main(_: ()) -> std::process::ExitCode { std::process::ExitCode::SUCCESS }
        }"#,
    );
    write_crate(
        &crates.join("oxreact-native"),
        "oxreact-native",
        "0.5.0",
        "[dependencies]\noxreact-native-macros = {path='../oxreact-native-macros'}",
        "pub struct Module; pub fn dispatcher(_: Vec<Module>) {}",
    );
    write_crate(
        &crates.join("oxreact-native-macros"),
        "oxreact-native-macros",
        "0.5.0",
        "",
        "",
    );
    write_crate(&source.join("vendor/stylo"), "stylo", "0.1.0", "", "");
    fs::write(
        source.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/*']\nresolver='3'",
    )
    .unwrap();
    fs::create_dir(source.join(".cargo")).unwrap();
    fs::write(source.join(".cargo/config.toml"), "[net]\noffline=true\n").unwrap();
    fs::write(
        source.join("rust-toolchain.toml"),
        include_bytes!("../../../../../rust-toolchain.toml"),
    )
    .unwrap();
    let status = nested_cargo(
        toolchain_channel(include_str!("../../../../../rust-toolchain.toml")).as_deref(),
    )
    .current_dir(source)
    .args(["generate-lockfile", "--offline"])
    .status()
    .unwrap();
    assert!(status.success());

    write_crate(
        &app.join("facade"),
        "facade",
        "0.1.0",
        "[dependencies]\napi={package='oxreact-native',version='0.5'}",
        "pub use api::Module;",
    );
    write_crate(
        &app.join("module"),
        "example",
        "0.1.0",
        "[dependencies]\nfacade={path='../facade'}\n[features]\ndefault=['unwanted']\nunwanted=[]\ncustom=[]",
        "#[cfg(any(feature=\"unwanted\", not(feature=\"custom\")))] compile_error!(\"unexpected features\");\npub fn modules() -> Vec<facade::Module> { vec![] }",
    );
    RawNativeConfig {
        crate_dir: Some("module".into()),
        oxreact_source: Some(source.to_str().unwrap().into()),
        features: vec!["custom".into()],
        default_features: Some(false),
        ..Default::default()
    }
}

#[test]
fn registry_dependency_uses_the_selected_api_and_concurrent_builds_share_the_lock() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app with spaces");
    let source = temp.path().join("source");
    let native = fixture(&source, &app);
    let dir = super::super::runtime_build_dir(&app);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("Cargo.lock"), "legacy or interrupted lock").unwrap();
    let build = || {
        build_native_runtime(&app, &native, RuntimeProfile::Dev)
            .unwrap()
            .unwrap()
    };
    let binary = std::thread::scope(|s| {
        let a = s.spawn(build);
        let binary = build();
        assert_eq!(binary, a.join().unwrap());
        binary
    });
    for args in [&[][..], &["--crash-monitor", "fixture"]] {
        assert!(
            std::process::Command::new(&binary)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let saved_path = dir.join(".oxreact-resolved.json");
    let saved = read(&saved_path).unwrap();
    let merged = read(&dir.join("Cargo.lock")).unwrap();
    assert!(merged.contains("facade"));
    assert_eq!(merged.matches("name = \"oxreact-native\"").count(), 1);
    assert_eq!(
        merged.matches("name = \"oxreact-native-macros\"").count(),
        1
    );
    fs::write(dir.join("Cargo.lock"), "broken").unwrap();
    build();
    assert_eq!(read(&dir.join("Cargo.lock")).unwrap(), merged);
    assert_eq!(read(&saved_path).unwrap(), saved);

    // Direct path to the canonical API works too.
    let api = crate::native::cargo_path(&source.join("crates/oxreact-native")).unwrap();
    let path = serde_json::to_string(&api).unwrap();
    let facade = app.join("facade/Cargo.toml");
    fs::write(
        &facade,
        read(&facade)
            .unwrap()
            .replace("version='0.5'", &format!("path={path}")),
    )
    .unwrap();
    build();
    assert_eq!(read(&dir.join("Cargo.lock")).unwrap(), merged);

    // A new source lock invalidates the merged lock even at the same path.
    let source_lock = source.join("Cargo.lock");
    fs::write(&source_lock, read(&source_lock).unwrap() + "\n# updated\n").unwrap();
    build();
    let updated = read(&saved_path).unwrap();
    assert_ne!(saved, updated);

    write_crate(
        &app.join("other-api"),
        "oxreact-native",
        "0.5.1",
        "",
        "pub struct Module;",
    );
    fs::write(
        &facade,
        read(&facade)
            .unwrap()
            .replace(&format!("path={path}"), "path='../other-api'"),
    )
    .unwrap();
    let err = build_native_runtime(&app, &native, RuntimeProfile::Dev)
        .unwrap_err()
        .to_string();
    for detail in ["example", "facade", "oxreact-native", "other-api", "0.5.0"] {
        assert!(err.contains(detail), "{err}");
    }
    assert_eq!(read(&saved_path).unwrap(), updated);
    fs::write(
        &facade,
        read(&facade)
            .unwrap()
            .replace("path='../other-api'", "version='=9.0.0'"),
    )
    .unwrap();
    let err = build_native_runtime(&app, &native, RuntimeProfile::Dev)
        .unwrap_err()
        .to_string();
    for detail in ["facade", "9.0.0", "0.5.0", "native.oxreactSource"] {
        assert!(err.contains(detail), "{err}");
    }
    assert_eq!(read(&saved_path).unwrap(), updated);
    fs::write(
        &facade,
        read(&facade)
            .unwrap()
            .replace("version='=9.0.0'", "version='0.5'"),
    )
    .unwrap();
    build();
    assert_eq!(read(&saved_path).unwrap(), updated);
}

#[test]
fn runtime_edges_keep_versions_sources_and_checksums_but_app_only_versions_can_coexist() {
    let path = Path::new("Cargo.lock");
    let base = r#"
[[package]]
name = "oxreact-host"
version = "1"
dependencies = ["lib"]
[[package]]
name = "oxreact-native"
version = "1"
[[package]]
name = "lib"
version = "1"
source = "registry+original"
checksum = "good"
"#;
    let baseline = CargoLock::parse(base, path).unwrap();
    let both = base.replace("[\"lib\"]", "[\"lib 1\"]")
        + r#"
[[package]]
name = "lib"
version = "2"
source = "registry+original"
checksum = "another"
[[package]]
name = "app"
version = "1"
dependencies = ["lib 2"]
"#;
    verify_pins(
        &baseline,
        &CargoLock::parse(&both, path).unwrap(),
        Engine::Reference,
    )
    .unwrap();
    for changed in [
        both.replace("[\"lib 1\"]", "[\"lib 2\"]"),
        base.replace("original", "alternate"),
        base.replace("good", "wrong"),
    ] {
        let error = verify_pins(
            &baseline,
            &CargoLock::parse(&changed, path).unwrap(),
            Engine::Reference,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("oxreact-host 1 -> lib"), "{error}");
    }
}

#[test]
fn compact_native_runtime_links_its_own_host_and_rejects_transitive_v8() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let source = temp.path().join("source");
    let native = fixture(&source, &app);
    let build = || super::super::build_for(&app, &native, RuntimeProfile::Dev, Engine::Compact);
    let binary = build().unwrap().unwrap();
    assert!(
        std::process::Command::new(binary)
            .status()
            .unwrap()
            .success()
    );
    let manifest =
        fs::read_to_string(app.join("target/oxreact-compact-runtime/Cargo.toml")).unwrap();
    assert!(manifest.contains("oxreact-compact ="));
    assert!(!manifest.contains("oxreact-host"));
    assert!(!app.join("target/oxreact-runtime").exists());

    write_crate(&app.join("reference"), "v8", "1.0.0", "", "");
    let facade = app.join("facade/Cargo.toml");
    let mut manifest = fs::read_to_string(&facade).unwrap();
    manifest.push_str("other={package='v8',path='../reference'}\n");
    fs::write(&facade, manifest).unwrap();
    let err = build().unwrap_err().to_string();
    assert!(err.contains("forbidden reference package v8"), "{err}");
}
