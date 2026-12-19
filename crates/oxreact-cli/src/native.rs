// SPDX-License-Identifier: MIT
//! App runtimes for apps with native modules (architecture §13), and the
//! preludes oxreact.config runs before the app.
//!
//! An app's native modules are an ordinary Rust library crate whose
//! `modules()` returns `Vec<oxreact_native::Module>`. `oxreact build` writes a
//! small binary crate under the app's `target/oxreact-runtime/` that passes
//! them to `oxreact_host::runtime_main`, builds it from an Oxreact source
//! checkout, and uses the result as the runtime the pack is appended to.
//! Apps without native modules keep the prebuilt runtime.

mod declarations;
mod resolution;
mod source;
pub use declarations::generate_types;

use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    process::Command,
};

use crate::{
    config::{RawNativeConfig, RawPrelude, resolve_path},
    error::CliError,
    pack::Prelude,
};

/// Which Cargo profile builds the app runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeProfile {
    /// `oxreact build`: stripped, as the stock dist runtime.
    Dist,
    /// `oxreact dev`: Oxreact's dev profile (its dependencies optimized).
    Dev,
}

impl RuntimeProfile {
    fn cargo_name(self) -> &'static str {
        match self {
            Self::Dist => "dist",
            Self::Dev => "dev",
        }
    }

    fn output_dir(self) -> &'static str {
        match self {
            Self::Dist => "dist",
            Self::Dev => "debug",
        }
    }
}

/// The Oxreact checkout app runtimes build from.
fn oxreact_source(project_dir: &Path, native: &RawNativeConfig) -> Result<PathBuf, CliError> {
    let source = match (
        &native.oxreact_source,
        std::env::var_os("OXREACT_SOURCE_DIR"),
    ) {
        (Some(path), _) => resolve_path(project_dir, Path::new(path)),
        (None, Some(path)) => PathBuf::from(path),
        (None, None) => return source::release_source(),
    };
    if !source.join("crates/oxreact-host/Cargo.toml").is_file() {
        return Err(CliError::Usage(format!(
            "{} is not an Oxreact source checkout (no crates/oxreact-host)",
            source.display()
        )));
    }
    cargo_path(&source)
}

/// The `[package] name` of a crate's Cargo.toml.
fn package_name(manifest: &Path) -> Result<String, CliError> {
    let text = fs::read_to_string(manifest).map_err(|source| CliError::Io {
        path: manifest.to_path_buf(),
        source,
    })?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package
            && let Some(rest) = line.strip_prefix("name")
            && let Some(value) = rest.trim_start().strip_prefix('=')
        {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Ok(value.to_owned());
            }
        }
    }
    Err(CliError::Usage(format!(
        "{} has no [package] name",
        manifest.display()
    )))
}

/// Cargo identifies path packages by their spelling in the generated manifest.
fn cargo_path(path: &Path) -> Result<PathBuf, CliError> {
    #[cfg(windows)]
    use dunce::canonicalize;
    #[cfg(not(windows))]
    use fs::canonicalize;

    canonicalize(path).map_err(|source| CliError::Io {
        path: path.to_owned(),
        source,
    })
}

fn toml_path(path: &Path) -> Result<String, CliError> {
    Ok(cargo_path(path)?
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\""))
}

/// Cargo reads patches from the workspace root that owns the final binary.
fn vendor_patches(source: &Path) -> Result<String, CliError> {
    let manifest = source.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).map_err(|source| CliError::Io {
        path: manifest.clone(),
        source,
    })?;
    let workspace: toml::Table = toml::from_str(&text)
        .map_err(|e| CliError::Usage(format!("invalid {}: {e}", manifest.display())))?;
    let patches = workspace
        .get("patch")
        .and_then(|p| p.get("crates-io"))
        .and_then(toml::Value::as_table);
    let mut lines = String::new();
    for (name, patch) in patches.into_iter().flatten() {
        let path = patch
            .get("path")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| {
                CliError::Usage(format!(
                    "runtime source patch {name} in {} needs a vendored path",
                    manifest.display()
                ))
            })?;
        let package = patch
            .get("package")
            .and_then(toml::Value::as_str)
            .map(|p| format!(", package = {}", serde_json::Value::String(p.into())))
            .unwrap_or_default();
        let name = serde_json::Value::String(name.clone());
        lines.push_str(&format!(
            "{name} = {{ path = \"{}\"{package} }}\n",
            toml_path(&source.join(path))?
        ));
    }
    Ok(lines)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Engine {
    Reference,
    Compact,
}

impl Engine {
    fn package(self) -> &'static str {
        match self {
            Self::Reference => "oxreact-host",
            Self::Compact => "oxreact-compact",
        }
    }
}

/// The generated runtime crate's manifest.
pub fn runtime_manifest(
    source: &Path,
    api_version: &str,
    app_crate: &Path,
    app_package: &str,
    features: &[String],
    default_features: bool,
) -> Result<String, CliError> {
    manifest_for(
        source,
        api_version,
        app_crate,
        app_package,
        features,
        default_features,
        Engine::Reference,
    )
}

fn manifest_for(
    source: &Path,
    api_version: &str,
    app_crate: &Path,
    app_package: &str,
    features: &[String],
    default_features: bool,
    engine: Engine,
) -> Result<String, CliError> {
    let host = engine.package();
    let runtime_features = if engine == Engine::Compact {
        r#", features = ["app-runtime"]"#
    } else {
        ""
    };
    let features = features
        .iter()
        .map(|feature| format!("\"{}\"", feature.replace(['"', '\\'], "")))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        r#"# Generated by `oxreact build`; do not edit.
[package]
name = "oxreact-app-runtime"
version = "0.0.0"
edition = "2024"
publish = false

[[bin]]
name = "oxreact-app-runtime"
path = "main.rs"

[dependencies]
{host} = {{ path = "{host_path}"{runtime_features} }}
oxreact-native.workspace = true
app.workspace = true

[workspace.dependencies]
oxreact-native = "={api_version}"
app = {{ path = "{app}", package = "{package}", features = [{features}], default-features = {default_features} }}

[patch.crates-io]
oxreact-native = {{ path = "{native}" }}
oxreact-native-macros = {{ path = "{macros}" }}
{vendor_patches}
[profile.release]
lto = "thin"
codegen-units = 1
debug = "line-tables-only"

[profile.dist]
inherits = "release"
debug = false
strip = "symbols"

[profile.dev.package."*"]
opt-level = 2

[workspace]
"#,
        host_path = toml_path(&source.join("crates").join(host))?,
        native = toml_path(&source.join("crates/oxreact-native"))?,
        macros = toml_path(&source.join("crates/oxreact-native-macros"))?,
        app = toml_path(app_crate)?,
        package = app_package.replace('"', ""),
        vendor_patches = vendor_patches(source)?,
    ))
}

pub const RUNTIME_MAIN: &str = r#"// Generated by `oxreact build`; do not edit.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    // The runtime re-execs this binary with the monitor flag first. Keep its
    // process free of app code, including when building with older host sources.
    // Build the dispatcher inside the call so `Some` coerces it to the host's
    // `Arc<dyn NativeDispatcher>`.
    let monitor = std::env::args_os().nth(1).is_some_and(|arg| arg == "--crash-monitor");
    oxreact_host::runtime_main(if monitor {
        None
    } else {
        Some(oxreact_native::dispatcher(app::modules()))
    })
}
"#;

const COMPACT_MAIN: &str = r#"// Generated by oxreact build.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    oxreact_compact::native_runtime::runtime_main(oxreact_native::dispatcher(app::modules()))
}
"#;

fn write_if_changed(path: &Path, contents: &[u8]) -> Result<(), CliError> {
    if fs::read(path).is_ok_and(|current| current == contents) {
        return Ok(());
    }
    let replace = || -> std::io::Result<()> {
        let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        staged.write_all(contents)?;
        staged.persist(path)?;
        Ok(())
    };
    replace().map_err(|source| CliError::Io {
        path: path.to_owned(),
        source,
    })
}

/// The `channel` a rust-toolchain.toml pins, if any.
fn toolchain_channel(text: &str) -> Option<String> {
    let mut in_toolchain = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_toolchain = line == "[toolchain]";
            continue;
        }
        if let Some(value) = line.strip_prefix("channel")
            && in_toolchain
            && let Some(value) = value.trim_start().strip_prefix('=')
        {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            return (!value.is_empty()).then(|| value.to_owned());
        }
    }
    None
}

fn nested_cargo(toolchain: Option<&str>) -> Command {
    // Cargo exports its own binary and compiler settings to commands it
    // runs. Start Cargo from PATH so rustup can use the source checkout's
    // toolchain, and build the app runtime with its own settings.
    let mut command = Command::new("cargo");
    for name in [
        "CARGO",
        "CARGO_TARGET_DIR",
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTUP_TOOLCHAIN",
    ] {
        command.env_remove(name);
    }
    if let Some(channel) = toolchain {
        command.env("RUSTUP_TOOLCHAIN", channel);
    }
    command
}

fn runtime_build_dir(project_dir: &Path) -> PathBuf {
    let dir = project_dir.join("target").join("oxreact-runtime");
    // Cargo passes this directory through to build scripts as part of OUT_DIR.
    // The Windows verbatim form makes a following ".." a literal component.
    #[cfg(windows)]
    let dir = dunce::simplified(&dir).to_owned();
    dir
}

/// The project lock is held while the generated workspace is in use.
struct PreparedWorkspace {
    dir: PathBuf,
    channel: Option<String>,
    package: String,
    _guard: fs::File,
}

fn prepare_workspace(
    project_dir: &Path,
    native: &RawNativeConfig,
    crate_dir: &str,
    with_types: bool,
    engine: Engine,
) -> Result<PreparedWorkspace, CliError> {
    let app_crate = resolve_path(project_dir, Path::new(crate_dir));
    let app_manifest = app_crate.join("Cargo.toml");
    if !app_manifest.is_file() {
        return Err(CliError::Usage(format!(
            "native.crate {} has no Cargo.toml",
            app_crate.display()
        )));
    }
    let package = package_name(&app_manifest)?;
    let source = oxreact_source(project_dir, native)?;

    let mut dir = runtime_build_dir(project_dir);
    if engine == Engine::Compact {
        if !source.join("crates/oxreact-compact/Cargo.toml").is_file() {
            return Err(CliError::Usage(
                "compact native builds require an Oxreact source checkout with oxreact-compact"
                    .into(),
            ));
        }
        dir.set_file_name("oxreact-compact-runtime");
    }
    fs::create_dir_all(&dir).map_err(|error| CliError::Io {
        path: dir.clone(),
        source: error,
    })?;
    let dir = cargo_path(&dir)?;
    let _guard = resolution::project_lock(&dir)?;
    let settings = resolution::Settings::load(&source)?;
    let mut manifest = manifest_for(
        &source,
        settings.api_version()?,
        &app_crate,
        &package,
        &native.features,
        native.default_features.unwrap_or(true),
        engine,
    )?;
    if with_types {
        declarations::prepare_helper(&dir)?;
        manifest.push_str("members = [\"type-helper\"]\ndefault-members = [\".\"]\n");
    }
    write_if_changed(&dir.join("Cargo.toml"), manifest.as_bytes())?;
    let entry = match engine {
        Engine::Reference => RUNTIME_MAIN,
        Engine::Compact => COMPACT_MAIN,
    };
    write_if_changed(&dir.join("main.rs"), entry.as_bytes())?;
    settings.resolve(&source, &dir, &package, engine)?;

    Ok(PreparedWorkspace {
        dir,
        channel: settings.channel(),
        package,
        _guard,
    })
}

pub fn build_native_runtime(
    project_dir: &Path,
    native: &RawNativeConfig,
    profile: RuntimeProfile,
) -> Result<Option<PathBuf>, CliError> {
    build_for(project_dir, native, profile, Engine::Reference)
}

pub(crate) fn build_compact_runtime(
    project_dir: &Path,
    native: &RawNativeConfig,
) -> Result<Option<PathBuf>, CliError> {
    build_for(project_dir, native, RuntimeProfile::Dist, Engine::Compact)
}

fn build_for(
    project_dir: &Path,
    native: &RawNativeConfig,
    profile: RuntimeProfile,
    engine: Engine,
) -> Result<Option<PathBuf>, CliError> {
    let Some(crate_dir) = &native.crate_dir else {
        return Ok(None);
    };
    let workspace = prepare_workspace(project_dir, native, crate_dir, false, engine)?;
    let dir = &workspace.dir;
    let target_dir = dir.join("target");
    eprintln!(
        "oxreact: building the app runtime with native crate {} ({} profile)",
        workspace.package,
        profile.cargo_name()
    );
    let status = nested_cargo(workspace.channel.as_deref())
        .current_dir(dir)
        .args([
            "build",
            "--locked",
            "--profile",
            profile.cargo_name(),
            "--manifest-path",
        ])
        .arg(dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .status()
        .map_err(|error| CliError::CommandFailed {
            command: "cargo build (app runtime)".to_owned(),
            detail: error.to_string(),
        })?;
    if !status.success() {
        return Err(CliError::CommandFailed {
            command: "cargo build (app runtime)".to_owned(),
            detail: format!("exit status {:?}", status.code()),
        });
    }
    let exe = target_dir.join(profile.output_dir()).join(format!(
        "oxreact-app-runtime{}",
        std::env::consts::EXE_SUFFIX
    ));
    if !exe.is_file() {
        return Err(CliError::Usage(format!(
            "the app runtime build did not produce {}",
            exe.display()
        )));
    }
    Ok(Some(exe))
}

/// A prelude's script file: relative to the project, or inside a package
/// installed in the project's (or an ancestor's) node_modules.
fn prelude_file(project_dir: &Path, file: &str) -> Result<PathBuf, CliError> {
    let path = Path::new(file);
    if path.is_absolute()
        || matches!(
            path.components().next(),
            Some(Component::CurDir | Component::ParentDir)
        )
    {
        return Ok(resolve_path(project_dir, path));
    }
    project_dir
        .ancestors()
        .map(|dir| dir.join("node_modules").join(path))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            CliError::Usage(format!(
                "prelude {file} was not found in node_modules; install the package that provides it"
            ))
        })
}

/// The `preludes` of oxreact.config as one classic script, run before the
/// app: each entry's globals, then its file, in order.
pub fn preludes(project_dir: &Path, preludes: &[RawPrelude]) -> Result<Option<Prelude>, CliError> {
    if preludes.is_empty() {
        return Ok(None);
    }
    let mut source = b"// Preludes from oxreact.config, run before the app's scripts.\n".to_vec();
    for prelude in preludes {
        for (name, value) in &prelude.globals {
            source.extend(
                format!(
                    "globalThis[{}] = {};\n",
                    serde_json::Value::String(name.clone()),
                    value
                )
                .into_bytes(),
            );
        }
        let path = prelude_file(project_dir, &prelude.file)?;
        source.extend(fs::read(&path).map_err(|error| CliError::Io {
            path: path.clone(),
            source: error,
        })?);
        source.push(b'\n');
    }
    Ok(Some(Prelude {
        path: "/__oxreact/prelude.js".to_owned(),
        source,
    }))
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn nested_runtime_build_dir_uses_win32_paths_when_equivalent() {
        assert_eq!(
            runtime_build_dir(Path::new(r"\\?\C:\apps\demo")),
            Path::new(r"C:\apps\demo\target\oxreact-runtime")
        );
        assert_eq!(
            runtime_build_dir(Path::new(r"\\?\C:\apps\demo.")),
            Path::new(r"\\?\C:\apps\demo.\target\oxreact-runtime")
        );
    }

    #[test]
    fn nested_cargo_uses_path_and_discards_parent_compiler_settings() {
        use std::{collections::HashMap, ffi::OsStr};

        let command = nested_cargo(Some("1.98.1"));
        assert_eq!(command.get_program(), "cargo");
        let env: HashMap<_, _> = command.get_envs().collect();
        for name in [
            "CARGO",
            "CARGO_TARGET_DIR",
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTC",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
        ] {
            assert_eq!(env.get(OsStr::new(name)), Some(&None), "{name}");
        }
        assert_eq!(
            env[OsStr::new("RUSTUP_TOOLCHAIN")],
            Some(OsStr::new("1.98.1"))
        );
        assert!(
            nested_cargo(None)
                .get_envs()
                .any(|(name, value)| { name == "RUSTUP_TOOLCHAIN" && value.is_none() })
        );
    }

    #[test]
    fn the_nested_build_uses_the_checkouts_toolchain_channel() {
        assert_eq!(
            super::toolchain_channel(
                "# pinned\n[toolchain]\nchannel = \"1.98.1\" # see CI\ncomponents = [\"clippy\"]\n"
            )
            .as_deref(),
            Some("1.98.1")
        );
        assert_eq!(super::toolchain_channel("[other]\nchannel = \"x\"\n"), None);
        assert_eq!(super::toolchain_channel(""), None);
        assert!(super::toolchain_channel(include_str!("../../../rust-toolchain.toml")).is_some());
    }

    use super::*;

    #[test]
    fn package_name_reads_only_the_package_table() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("Cargo.toml");
        fs::write(
            &manifest,
            "[workspace]\nname = \"no\"\n\n[package]\nversion = \"1.0.0\"\nname = \"demo-native\"\n\n[dependencies]\nname = \"no\"\n",
        )
        .unwrap();
        assert_eq!(package_name(&manifest).unwrap(), "demo-native");
    }

    #[test]
    fn cargo_paths_resolve_existing_aliases_and_report_missing_paths() {
        let temp = tempfile::tempdir().unwrap();
        let child = temp.path().join("crate with spaces");
        fs::create_dir(&child).unwrap();
        assert_eq!(
            cargo_path(&child.join("..")).unwrap(),
            cargo_path(temp.path()).unwrap()
        );
        assert!(cargo_path(&child.join("missing")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn cargo_paths_match_for_short_and_long_windows_names() {
        use std::os::windows::process::CommandExt;

        let temp = tempfile::tempdir().unwrap();
        let long = temp.path().join("native module sources");
        fs::create_dir(&long).unwrap();
        // cmd's %~s modifier asks Windows for the actual 8.3 spelling.
        let output = Command::new("cmd.exe")
            .args(["/d", "/u", "/c"])
            .raw_arg("for %I in (.) do @echo %~fsI")
            .current_dir(&long)
            .output()
            .unwrap();
        assert!(output.status.success());
        let units: Vec<_> = output
            .stdout
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let short = String::from_utf16(&units).unwrap();
        let short = Path::new(short.trim());
        assert!(short.is_dir(), "expected an existing directory: {short:?}");
        let canonical = cargo_path(&long).unwrap();
        if short == canonical {
            // Volumes with 8.3 name creation disabled can return the long path.
            return;
        }
        assert_eq!(cargo_path(short).unwrap(), canonical);
        assert_eq!(toml_path(short).unwrap(), toml_path(&long).unwrap());
    }

    #[test]
    fn runtime_manifest_links_the_app_crate_against_the_source_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source with spaces");
        let app = temp.path().join(if cfg!(windows) {
            "app with spaces"
        } else {
            r#"app with "quotes""#
        });
        for dir in [
            "crates/oxreact-host",
            "crates/oxreact-native",
            "crates/oxreact-native-macros",
            "vendor/stylo",
        ] {
            fs::create_dir_all(source.join(dir)).unwrap();
        }
        fs::create_dir_all(&app).unwrap();
        let patches = "[patch.crates-io]\nstylo = { path = 'vendor/stylo' }\n";
        fs::write(source.join("Cargo.toml"), patches).unwrap();
        let manifest =
            runtime_manifest(&source, "0.5.0", &app, "demo", &["oxreact".into()], false).unwrap();
        for (dependency, path) in [
            ("oxreact-host", source.join("crates/oxreact-host")),
            ("oxreact-native", source.join("crates/oxreact-native")),
            ("\"stylo\"", source.join("vendor/stylo")),
        ] {
            let path = serde_json::to_string(&cargo_path(&path).unwrap()).unwrap();
            assert!(manifest.contains(&format!("{dependency} = {{ path = {path} }}")));
        }
        let app_path = serde_json::to_string(&cargo_path(&app).unwrap()).unwrap();
        assert!(manifest.contains(&format!(
            r#"app = {{ path = {app_path}, package = "demo", features = ["oxreact"], default-features = false }}"#
        )));
        assert!(manifest.contains("[workspace]"));
        assert!(!manifest.contains("parley_engine"));

        let parley_engine = source.join("vendor/parley_engine");
        fs::create_dir_all(&parley_engine).unwrap();
        fs::write(parley_engine.join("Cargo.toml"), "").unwrap();
        fs::write(
            source.join("Cargo.toml"),
            format!("{patches}parley_engine = {{ path = 'vendor/parley_engine' }}\n"),
        )
        .unwrap();
        let updated = runtime_manifest(&source, "0.5.0", &app, "demo", &[], true).unwrap();
        let path = serde_json::to_string(&cargo_path(&parley_engine).unwrap()).unwrap();
        assert!(updated.contains(&format!("\"parley_engine\" = {{ path = {path} }}")));
    }

    #[test]
    fn preludes_assign_globals_then_run_files_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("node_modules/@acme/shim/dist");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("shim.js"), "/*shim*/").unwrap();
        fs::write(dir.path().join("fixture.js"), "/*fixture*/").unwrap();
        let project = dir.path().join("app");
        fs::create_dir_all(&project).unwrap();
        let entries = vec![
            RawPrelude {
                file: "../fixture.js".into(),
                globals: serde_json::Map::new(),
            },
            RawPrelude {
                file: "@acme/shim/dist/shim.js".into(),
                globals: serde_json::json!({ "__ACME__": { "module": "demo" } })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
        ];
        let prelude = preludes(&project, &entries).unwrap().unwrap();
        let text = String::from_utf8(prelude.source).unwrap();
        let fixture = text.find("/*fixture*/").unwrap();
        let global = text
            .find(r#"globalThis["__ACME__"] = {"module":"demo"};"#)
            .unwrap();
        let shim = text.find("/*shim*/").unwrap();
        assert!(fixture < global && global < shim, "{text}");
        assert_eq!(prelude.path, "/__oxreact/prelude.js");
        assert!(preludes(&project, &[]).unwrap().is_none());
        let missing = RawPrelude {
            file: "@acme/missing.js".into(),
            globals: serde_json::Map::new(),
        };
        assert!(preludes(&project, &[missing]).is_err());
    }

    #[test]
    fn preludes_accept_explicit_relative_paths_with_native_separators() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("app");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("local.js"), "/*local*/").unwrap();
        fs::write(dir.path().join("shared.js"), "/*shared*/").unwrap();
        let files = if cfg!(windows) {
            [r".\local.js", r"..\shared.js"]
        } else {
            ["./local.js", "../shared.js"]
        };
        let entries = files.map(|file| RawPrelude {
            file: file.into(),
            globals: serde_json::Map::new(),
        });
        let prelude = preludes(&project, &entries).unwrap().unwrap();
        let text = String::from_utf8(prelude.source).unwrap();
        assert!(text.contains("/*local*/"));
        assert!(text.contains("/*shared*/"));
    }
}

#[cfg(test)]
mod prelude_tests {
    use crate::pack::inject_prelude;

    #[test]
    fn the_prelude_runs_before_every_script() {
        assert_eq!(
            inject_prelude(
                "<!doctype html><html><HEAD lang=en><script type=module src=/a.js></script></head></html>",
                "/__oxreact/prelude.js"
            ),
            "<!doctype html><html><HEAD lang=en><script src=\"/__oxreact/prelude.js\"></script><script type=module src=/a.js></script></head></html>"
        );
        // <header> is not <head>.
        assert_eq!(
            inject_prelude(
                "<body><header></header><script src=/a.js></script>",
                "/p.js"
            ),
            "<body><header></header><script src=\"/p.js\"></script><script src=/a.js></script>"
        );
        assert_eq!(
            inject_prelude("<p>hi</p>", "/p.js"),
            "<p>hi</p><script src=\"/p.js\"></script>"
        );
    }
}
