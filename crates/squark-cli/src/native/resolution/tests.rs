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
        &crates.join("squark-host"),
        "squark-host",
        "0.5.0",
        "",
        "pub fn runtime_main<T>(_: Option<T>) -> std::process::ExitCode { std::process::ExitCode::SUCCESS }",
    );
    write_crate(
        &crates.join("squark-native"),
        "squark-native",
        "0.5.0",
        "[dependencies]\nsquark-native-macros = {path='../squark-native-macros'}",
        "pub struct Module; pub fn dispatcher(_: Vec<Module>) {}",
    );
    write_crate(
        &crates.join("squark-native-macros"),
        "squark-native-macros",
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
        "[dependencies]\napi={package='squark-native',version='0.5'}",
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
        squark_source: Some(source.to_str().unwrap().into()),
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
    std::thread::scope(|s| {
        let a = s.spawn(build);
        assert_eq!(build(), a.join().unwrap());
    });
    let saved_path = dir.join(".squark-resolved.json");
    let saved = read(&saved_path).unwrap();
    let merged = read(&dir.join("Cargo.lock")).unwrap();
    assert!(merged.contains("facade"));
    assert_eq!(merged.matches("name = \"squark-native\"").count(), 1);
    assert_eq!(merged.matches("name = \"squark-native-macros\"").count(), 1);
    fs::write(dir.join("Cargo.lock"), "broken").unwrap();
    build();
    assert_eq!(read(&dir.join("Cargo.lock")).unwrap(), merged);
    assert_eq!(read(&saved_path).unwrap(), saved);

    // Direct path to the canonical API works too.
    let api = crate::native::cargo_path(&source.join("crates/squark-native")).unwrap();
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
        "squark-native",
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
    for detail in ["example", "facade", "squark-native", "other-api", "0.5.0"] {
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
    for detail in ["facade", "9.0.0", "0.5.0", "native.squarkSource"] {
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
name = "squark-host"
version = "1"
dependencies = ["lib"]
[[package]]
name = "squark-native"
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
    verify_pins(&baseline, &CargoLock::parse(&both, path).unwrap()).unwrap();
    for changed in [
        both.replace("[\"lib 1\"]", "[\"lib 2\"]"),
        base.replace("original", "alternate"),
        base.replace("good", "wrong"),
    ] {
        let error = verify_pins(&baseline, &CargoLock::parse(&changed, path).unwrap())
            .unwrap_err()
            .to_string();
        assert!(error.contains("squark-host 1 -> lib"), "{error}");
    }
}
