// SPDX-License-Identifier: MIT
//! Project config loading shared by `oxreact build` and `oxreact dev`
//! (see `packages/oxreact`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod shell;

use serde::{Deserialize, Serialize};

use crate::error::CliError;

pub const CONFIG_FILENAMES: [&str; 4] = [
    "oxreact.config.ts",
    "oxreact.config.mjs",
    "oxreact.config.js",
    "oxreact.config.json",
];

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawAssetConfig {
    /// Absolute pack path the app requests, e.g. `/assets/Assistant-Bold.woff2`.
    pub path: String,
    /// File to read the bytes from.
    pub file: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawOxreactConfig {
    pub crash_reports: Option<bool>,
    #[serde(default)]
    pub distribution: crate::distribution::DistributionConfig,
    #[serde(default, deserialize_with = "shell::present")]
    pub shell: Option<shell::ShellConfig>,
    pub primary_window_label: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    #[serde(default)]
    pub assets: Vec<RawAssetConfig>,
    #[serde(default)]
    pub network: RawNetworkConfig,
    #[serde(default)]
    pub window: RawWindowConfig,
    #[serde(default)]
    pub build: RawBuildConfig,
    #[serde(default)]
    pub native: RawNativeConfig,
    #[serde(default)]
    pub updater: Option<RawUpdaterConfig>,
    #[serde(default)]
    pub preludes: Vec<RawPrelude>,
}

/// `updater`: application self-update endpoint and ML-DSA-65 public key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawUpdaterConfig {
    pub endpoint: String,
    /// One public key. Give this or `public_keys`, not both.
    #[serde(default)]
    pub public_key: Option<String>,
    /// One to four public keys; a signature from any one is accepted.
    #[serde(default)]
    pub public_keys: Option<Vec<String>>,
}

impl RawUpdaterConfig {
    /// Check the section as the runtime will read it.
    pub fn validate(&self) -> Result<oxreact_updater::UpdaterConfig, CliError> {
        oxreact_updater::UpdaterConfig::parse(
            &self.endpoint,
            self.public_key.as_deref(),
            self.public_keys.as_deref(),
        )
        .map_err(|err| CliError::Usage(format!("invalid updater config: {err}")))
    }
}

/// `native`: the app's native modules (architecture §13).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawNativeConfig {
    /// The app's Rust library crate, whose `modules()` returns its
    /// `oxreact_native::Module`s. `oxreact build` links it into an app runtime.
    #[serde(rename = "crate")]
    pub crate_dir: Option<String>,
    /// Modules the app may call. Others are refused at run time.
    #[serde(default)]
    pub modules: Vec<String>,
    /// An Oxreact source checkout to build the app runtime from
    /// (default: `OXREACT_SOURCE_DIR`).
    pub oxreact_source: Option<String>,
    /// Cargo features of the native crate to enable.
    #[serde(default)]
    pub features: Vec<String>,
    /// Whether the native crate's default features stay on (default: true).
    pub default_features: Option<bool>,
}

/// `preludes[]`: a classic script run before every script of the entry HTML,
/// such as a compatibility shim an optional package provides.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawPrelude {
    /// The script: a path relative to the project (`./`, `../` or absolute),
    /// or a path inside an installed package (`@scope/pkg/dist/file.js`).
    pub file: String,
    /// Globals assigned before the script runs, as `globalThis[name] = value`.
    #[serde(default)]
    pub globals: serde_json::Map<String, serde_json::Value>,
}
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawNetworkConfig {
    #[serde(default)]
    pub allow: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawWindowConfig {
    pub title: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub resizable: Option<bool>,
    pub icon: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawBuildConfig {
    pub command: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub dist_dir: Option<String>,
    pub entry_html: Option<String>,
    pub include_sourcemaps: Option<bool>,
    #[serde(default)]
    pub developer_hooks: bool,
    pub runtime: Option<String>,
    pub out: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PackageJson {
    name: Option<String>,
}

/// A loaded project: its directory, config file (if any), and resolved app name.
#[derive(Debug)]
pub struct ProjectConfig {
    pub dir: PathBuf,
    pub config_path: Option<PathBuf>,
    pub raw: RawOxreactConfig,
    pub app_name: String,
}

impl ProjectConfig {
    /// Loads `oxreact.config.{ts,mjs,js,json}` for `project_dir`.
    ///
    /// An explicit `--config` path resolves against `cwd`, like every other
    /// `oxreact` path flag; config-file values stay relative to `project_dir`.
    pub fn load(cwd: &Path, project_dir: &Path, explicit: Option<&Path>) -> Result<Self, CliError> {
        let project_dir = fs::canonicalize(project_dir).map_err(|source| CliError::Io {
            path: project_dir.to_path_buf(),
            source,
        })?;
        let config_path = find_config_file(cwd, &project_dir, explicit)?;
        let raw = match &config_path {
            Some(path) => load_config_file(path)?,
            None => RawOxreactConfig::default(),
        };
        if let Some(updater) = &raw.updater {
            updater.validate()?;
        }
        let app_name = raw
            .name
            .as_deref()
            .map(sanitize_binary_name)
            .unwrap_or_else(|| infer_project_name(&project_dir));
        Ok(Self {
            dir: project_dir,
            config_path,
            raw,
            app_name,
        })
    }

    /// Window size: the config's, else the same 1280x800 default as
    /// `packages/oxreact`.
    pub fn window_size(&self) -> (u32, u32) {
        (
            self.raw.window.width.unwrap_or(1280),
            self.raw.window.height.unwrap_or(800),
        )
    }

    /// `build.entryHtml`, defaulting to `index.html`.
    pub fn entry_html(&self) -> &str {
        self.raw.build.entry_html.as_deref().unwrap_or("index.html")
    }

    /// The window title: `window.title`, else the app name.
    pub fn window_title(&self) -> String {
        self.raw
            .window
            .title
            .clone()
            .unwrap_or_else(|| self.app_name.clone())
    }

    pub(crate) fn config_base_dir(&self) -> &Path {
        self.config_path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(&self.dir)
    }

    /// Resolved path of `oxreact.config`'s top-level `icon`, if configured.
    pub fn app_icon_path(&self) -> Option<PathBuf> {
        self.raw
            .icon
            .as_deref()
            .map(|p| resolve_path(self.config_base_dir(), Path::new(p)))
    }

    /// Resolved path of `oxreact.config`'s `window.icon`, if configured.
    pub fn window_icon_path(&self) -> Option<PathBuf> {
        self.raw
            .window
            .icon
            .as_deref()
            .map(|p| resolve_path(self.config_base_dir(), Path::new(p)))
    }

    /// Loads and validates `icon` and `window.icon` from the project config.
    pub fn load_icons(&self) -> Result<crate::icon::ResolvedIcons, CliError> {
        let app_icon = self.app_icon_path();
        let window_icon = self.window_icon_path();
        crate::icon::load_icons(app_icon.as_deref(), window_icon.as_deref())
    }

    /// Files the config declares for exact pack paths. `assets[].file` resolves
    /// against the config file's directory, so a repo-owned config can point
    /// into a vendored app without writing files inside it.
    pub fn extra_assets(&self) -> Vec<crate::pack::ExtraAsset> {
        let base = self.config_base_dir();
        self.raw
            .assets
            .iter()
            .map(|asset| crate::pack::ExtraAsset {
                path: asset.path.clone(),
                source: resolve_path(base, Path::new(&asset.file)),
            })
            .collect()
    }

    /// The window block written to `/__oxreact/manifest.json`.
    pub fn pack_window(&self) -> crate::pack::PackWindow {
        let (width, height) = self.window_size();
        crate::pack::PackWindow {
            label: self.raw.primary_window_label.clone(),
            title: self.window_title(),
            width,
            height,
            resizable: self.raw.window.resizable.unwrap_or(true),
        }
    }
}

pub fn find_config_file(
    cwd: &Path,
    project_dir: &Path,
    explicit: Option<&Path>,
) -> Result<Option<PathBuf>, CliError> {
    if let Some(path) = explicit {
        let resolved = resolve_path(cwd, path);
        if !resolved.is_file() {
            return Err(CliError::Usage(format!(
                "config file not found: {}",
                resolved.display()
            )));
        }
        return Ok(Some(resolved));
    }
    for name in CONFIG_FILENAMES {
        let candidate = project_dir.join(name);
        if candidate.is_file() {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

pub fn load_config_file(config_path: &Path) -> Result<RawOxreactConfig, CliError> {
    if config_path.extension().and_then(|e| e.to_str()) == Some("json") {
        let text = fs::read_to_string(config_path).map_err(|source| CliError::Io {
            path: config_path.to_path_buf(),
            source,
        })?;
        return Ok(serde_json::from_str(&text)?);
    }

    // Node 26 supports ESM and native TypeScript type stripping out of the box.
    let loader_script = r#"
import { pathToFileURL } from "node:url";
const mod = await import(pathToFileURL(process.argv[1]).href);
const exported = mod.default ?? mod;
const value = typeof exported === "function" ? await exported() : exported;
process.stdout.write(JSON.stringify(value ?? {}));
"#;
    let output = Command::new("node")
        .args(["--input-type=module", "-e", loader_script])
        .arg(config_path)
        .output()
        .map_err(|source| CliError::CommandFailed {
            command: format!("node (loading {})", config_path.display()),
            detail: source.to_string(),
        })?;
    if !output.status.success() {
        return Err(CliError::CommandFailed {
            command: format!("node (loading {})", config_path.display()),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Which prebuilt runtime to prefer when the user did not pass one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimePreference {
    /// `oxreact build`: the stripped `target/dist/oxreact-runtime` that ships.
    Dist,
    /// `oxreact dev`: the runtime built beside the CLI, which matches its sources.
    Sibling,
}

/// Locates the prebuilt `oxreact-runtime` binary: `--runtime`, then
/// `build.runtime`, then `OXREACT_RUNTIME_BIN`, then the profile-dependent default.
pub fn resolve_runtime_binary(
    cwd: &Path,
    project_dir: &Path,
    cli_runtime: Option<&Path>,
    cfg_runtime: Option<&str>,
    preference: RuntimePreference,
) -> Result<PathBuf, CliError> {
    if let Some(path) = cli_runtime {
        let resolved = resolve_path(cwd, path);
        if resolved.is_file() {
            return Ok(resolved);
        }
        return Err(CliError::Usage(format!(
            "runtime binary not found at --runtime {}",
            resolved.display()
        )));
    }
    if let Some(path) = cfg_runtime {
        let resolved = resolve_path(project_dir, Path::new(path));
        if resolved.is_file() {
            return Ok(resolved);
        }
        return Err(CliError::Usage(format!(
            "runtime binary not found at config build.runtime {}",
            resolved.display()
        )));
    }
    if let Ok(env_path) = std::env::var("OXREACT_RUNTIME_BIN") {
        let p = PathBuf::from(&env_path);
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(choice) = choose_runtime(&exe, preference)
    {
        if choice.debug_fallback {
            eprintln!(
                "warning: using {} (a debug build); shipped binaries keep debug info and are much \
                 larger. Build a stripped runtime with `cargo build --profile dist -p oxreact-host \
                 --bin oxreact-runtime` so it lands in target/dist/oxreact-runtime, or pass --runtime.",
                choice.path.display()
            );
        }
        return Ok(choice.path);
    }
    Err(CliError::Usage(
        "could not locate prebuilt oxreact-runtime binary (pass --runtime <path> or set OXREACT_RUNTIME_BIN; \
         ship the stripped target/dist/oxreact-runtime from `cargo build --profile dist`)"
            .to_owned(),
    ))
}

struct RuntimeChoice {
    path: PathBuf,
    /// The chosen file is a same-profile build, not the stripped dist one.
    debug_fallback: bool,
}

/// Picks the default runtime for an `oxreact` executable.
///
/// `oxreact build` prefers the stripped `[profile.dist]` runtime, because it is
/// what ships. `oxreact dev` prefers the runtime built beside the CLI: it matches
/// these sources, while target/dist can be stale.
///
/// When `oxreact` runs from an installed platform package (for example
/// `node_modules/@oxreact/cli-darwin-arm64/bin/oxreact` or `...\bin\oxreact.exe`),
/// the shipped `oxreact-runtime` sits right beside it and is used directly without
/// a debug-build warning. If `exe` is a symlink (such as a shim or `/usr/local/bin/oxreact`),
/// its canonical target directory is also checked.
fn choose_runtime(exe: &Path, preference: RuntimePreference) -> Option<RuntimeChoice> {
    if let Some(choice) = choose_runtime_at(exe, preference) {
        return Some(choice);
    }
    let canonical = fs::canonicalize(exe).ok()?;
    if canonical == exe {
        return None;
    }
    choose_runtime_at(&canonical, preference)
}

fn choose_runtime_at(exe: &Path, preference: RuntimePreference) -> Option<RuntimeChoice> {
    let sibling = exe.parent().and_then(|dir| find_runtime_in_dir(dir, exe));
    let stripped = dist_runtime_for(exe);
    let sibling_is_debug = is_debug_profile_dir(exe);
    match preference {
        RuntimePreference::Sibling => sibling
            .map(|path| RuntimeChoice {
                path,
                debug_fallback: false,
            })
            .or(stripped.map(|path| RuntimeChoice {
                path,
                debug_fallback: false,
            })),
        RuntimePreference::Dist => {
            if is_cargo_non_dist_profile_dir(exe) {
                stripped
                    .map(|path| RuntimeChoice {
                        path,
                        debug_fallback: false,
                    })
                    .or(sibling.map(|path| RuntimeChoice {
                        path,
                        debug_fallback: sibling_is_debug,
                    }))
            } else {
                sibling
                    .map(|path| RuntimeChoice {
                        path,
                        debug_fallback: false,
                    })
                    .or(stripped.map(|path| RuntimeChoice {
                        path,
                        debug_fallback: false,
                    }))
            }
        }
    }
}

/// Candidate `oxreact-runtime` filenames matching `exe`'s platform convention.
///
/// Checking `exe`'s `.exe` extension lets cross-platform tests exercise Windows
/// paths on Unix, while `EXE_SUFFIX` covers bare paths on Windows.
fn runtime_candidates(exe: &Path) -> &'static [&'static str] {
    let has_exe_ext = exe
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    if has_exe_ext {
        &["oxreact-runtime.exe"]
    } else if std::env::consts::EXE_SUFFIX == ".exe" {
        &["oxreact-runtime.exe", "oxreact-runtime"]
    } else {
        &["oxreact-runtime"]
    }
}

fn find_runtime_in_dir(dir: &Path, exe: &Path) -> Option<PathBuf> {
    runtime_candidates(exe)
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

fn is_debug_profile_dir(exe: &Path) -> bool {
    exe.parent()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        == Some("debug")
}

fn is_cargo_non_dist_profile_dir(exe: &Path) -> bool {
    matches!(
        exe.parent()
            .and_then(|dir| dir.file_name())
            .and_then(|name| name.to_str()),
        Some("debug" | "release")
    )
}

/// `target/dist/oxreact-runtime` next to a `target/<profile>/oxreact` executable.
fn dist_runtime_for(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let target_dir = dir.parent()?;
    let dist_dir = target_dir.join("dist");
    find_runtime_in_dir(&dist_dir, exe)
}

pub fn resolve_path(base: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

pub fn infer_project_name(project_dir: &Path) -> String {
    let pkg_path = project_dir.join("package.json");
    if let Ok(text) = fs::read_to_string(&pkg_path)
        && let Ok(pkg) = serde_json::from_str::<PackageJson>(&text)
        && let Some(name) = pkg.name
        && !name.trim().is_empty()
    {
        return sanitize_binary_name(name.trim());
    }
    let dir_name = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("oxreact-app");
    sanitize_binary_name(dir_name)
}

pub fn sanitize_binary_name(raw: &str) -> String {
    let unscoped = raw.rsplit('/').next().unwrap_or(raw);
    let cleaned: String = unscoped
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "oxreact-app".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_binary_name_keeps_scope_and_strips_bad_characters() {
        assert_eq!(sanitize_binary_name("@acme/My App"), "My-App");
        assert_eq!(sanitize_binary_name("--"), "oxreact-app");
    }

    #[test]
    fn runtime_preference_picks_dist_for_build_and_sibling_for_dev() {
        let tmp =
            std::env::temp_dir().join(format!("oxreact-runtime-choice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("target/debug")).unwrap();
        fs::create_dir_all(tmp.join("target/dist")).unwrap();
        let exe = tmp.join("target/debug/oxreact");

        assert!(choose_runtime(&exe, RuntimePreference::Dist).is_none());

        fs::write(tmp.join("target/debug/oxreact-runtime"), b"debug").unwrap();
        let only_debug = choose_runtime(&exe, RuntimePreference::Dist).unwrap();
        assert_eq!(only_debug.path, tmp.join("target/debug/oxreact-runtime"));
        assert!(only_debug.debug_fallback);

        fs::write(tmp.join("target/dist/oxreact-runtime"), b"stripped").unwrap();
        let built = choose_runtime(&exe, RuntimePreference::Dist).unwrap();
        assert_eq!(built.path, tmp.join("target/dist/oxreact-runtime"));
        assert!(!built.debug_fallback);
        let dev = choose_runtime(&exe, RuntimePreference::Sibling).unwrap();
        assert_eq!(dev.path, tmp.join("target/debug/oxreact-runtime"));
        assert!(!dev.debug_fallback);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dist_profile_runtime_wins_over_the_debug_sibling() {
        let tmp = std::env::temp_dir().join(format!("oxreact-dist-runtime-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("target/debug")).unwrap();
        fs::create_dir_all(tmp.join("target/dist")).unwrap();
        fs::write(tmp.join("target/debug/oxreact-runtime"), b"debug").unwrap();
        assert_eq!(dist_runtime_for(&tmp.join("target/debug/oxreact")), None);

        fs::write(tmp.join("target/dist/oxreact-runtime"), b"stripped").unwrap();
        assert_eq!(
            dist_runtime_for(&tmp.join("target/debug/oxreact")),
            Some(tmp.join("target/dist/oxreact-runtime"))
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn platform_package_sibling_runtime_is_used_without_debug_warning() {
        let tmp =
            std::env::temp_dir().join(format!("oxreact-pkg-runtime-unix-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let bin_dir = tmp.join("node_modules/@oxreact/cli-darwin-arm64/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("oxreact");
        let runtime = bin_dir.join("oxreact-runtime");
        fs::write(&exe, b"oxreact").unwrap();
        fs::write(&runtime, b"runtime").unwrap();

        let for_build = choose_runtime(&exe, RuntimePreference::Dist).unwrap();
        assert_eq!(for_build.path, runtime);
        assert!(!for_build.debug_fallback);

        let for_dev = choose_runtime(&exe, RuntimePreference::Sibling).unwrap();
        assert_eq!(for_dev.path, runtime);
        assert!(!for_dev.debug_fallback);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn windows_exe_locates_oxreact_runtime_exe_beside_it_and_in_dist() {
        let tmp =
            std::env::temp_dir().join(format!("oxreact-pkg-runtime-win32-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        let bin_dir = tmp.join("node_modules/@oxreact/cli-win32-x64/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let pkg_exe = bin_dir.join("oxreact.exe");
        let pkg_runtime = bin_dir.join("oxreact-runtime.exe");
        fs::write(&pkg_exe, b"oxreact").unwrap();
        // A non-.exe file should not match oxreact.exe.
        fs::write(bin_dir.join("oxreact-runtime"), b"wrong").unwrap();
        assert!(choose_runtime(&pkg_exe, RuntimePreference::Dist).is_none());

        fs::write(&pkg_runtime, b"runtime").unwrap();
        let built = choose_runtime(&pkg_exe, RuntimePreference::Dist).unwrap();
        assert_eq!(built.path, pkg_runtime);
        assert!(!built.debug_fallback);
        let dev = choose_runtime(&pkg_exe, RuntimePreference::Sibling).unwrap();
        assert_eq!(dev.path, pkg_runtime);
        assert!(!dev.debug_fallback);

        // Cargo target/debug/oxreact.exe -> target/dist/oxreact-runtime.exe
        let debug_dir = tmp.join("target/debug");
        let dist_dir = tmp.join("target/dist");
        fs::create_dir_all(&debug_dir).unwrap();
        fs::create_dir_all(&dist_dir).unwrap();
        let debug_exe = debug_dir.join("oxreact.exe");
        let debug_rt = debug_dir.join("oxreact-runtime.exe");
        let dist_rt = dist_dir.join("oxreact-runtime.exe");
        fs::write(&debug_rt, b"debug").unwrap();
        let fallback = choose_runtime(&debug_exe, RuntimePreference::Dist).unwrap();
        assert_eq!(fallback.path, debug_rt);
        assert!(fallback.debug_fallback);

        fs::write(&dist_rt, b"dist").unwrap();
        let dist = choose_runtime(&debug_exe, RuntimePreference::Dist).unwrap();
        assert_eq!(dist.path, dist_rt);
        assert!(!dist.debug_fallback);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_oxreact_locates_runtime_beside_canonical_target() {
        let tmp = std::env::temp_dir().join(format!(
            "oxreact-pkg-runtime-symlink-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let bin_dir = tmp.join("pkg/bin");
        let link_dir = tmp.join("links");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&link_dir).unwrap();
        let target_exe = bin_dir.join("oxreact");
        let target_rt = bin_dir.join("oxreact-runtime");
        fs::write(&target_exe, b"oxreact").unwrap();
        fs::write(&target_rt, b"runtime").unwrap();
        let link = link_dir.join("oxreact");
        std::os::unix::fs::symlink(&target_exe, &link).unwrap();

        let choice = choose_runtime(&link, RuntimePreference::Dist).unwrap();
        assert_eq!(choice.path, fs::canonicalize(&target_rt).unwrap());
        assert!(!choice.debug_fallback);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn raw_config_reads_network_window_and_build() {
        let raw: RawOxreactConfig = serde_json::from_str(
            r#"{
              "name": "demo",
              "icon": "./assets/app.png",
              "network": {"allow": ["https://api.example.test"]},
              "primaryWindowLabel": "notebook",
              "window": {"width": 1024, "height": 768, "resizable": false, "icon": "./assets/win.png"},
              "build": {"distDir": "build", "entryHtml": "app.html"}
            }"#,
        )
        .unwrap();
        assert_eq!(raw.icon.as_deref(), Some("./assets/app.png"));
        assert_eq!(raw.network.allow, ["https://api.example.test"]);
        assert_eq!(raw.primary_window_label.as_deref(), Some("notebook"));
        assert_eq!(raw.window.width, Some(1024));
        assert_eq!(raw.window.resizable, Some(false));
        assert_eq!(raw.window.icon.as_deref(), Some("./assets/win.png"));
        assert_eq!(raw.build.entry_html.as_deref(), Some("app.html"));
    }
}
