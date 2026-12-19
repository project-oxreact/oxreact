// SPDX-License-Identifier: MIT
//! `oxreact build` orchestration. It packs the app's own build output:
//! 1. Resolve `oxreact.config.{ts,mjs,js,json}` (or infer defaults from `package.json`).
//! 2. Run the app's own build command unless `--skip-app-build`.
//! 3. Locate `dist/` or `build/` and compile `document.bin`,
//!    set the runtime hook policy, and append the pack and trailer to the runtime,
//!    or, for a macOS runtime, write an `.app` bundle around it (see `bundle`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::aot::{self, BuildMode};
use crate::config::{
    ProjectConfig, RawBuildConfig, RuntimePreference, resolve_path, resolve_runtime_binary,
};
use crate::error::CliError;
use crate::native::{RuntimeProfile, build_native_runtime, preludes};
use crate::pack::{PackOptions, PackSummary, pack_directory_with};

/// Options for `oxreact build`.
#[derive(Clone, Debug)]
pub struct BuildOptions {
    pub project_dir: PathBuf,
    pub config_path: Option<PathBuf>,
    pub out_binary: Option<PathBuf>,
    pub out_oxpak: Option<PathBuf>,
    pub runtime_binary: Option<PathBuf>,
    pub dist_dir: Option<PathBuf>,
    pub skip_app_build: bool,
    pub include_sourcemaps: bool,
    pub developer_hooks: bool,
    pub no_installer: bool,
}

/// Summary of a completed `oxreact build` run.
#[derive(Clone, Debug)]
pub struct BuildSummary {
    pub app_name: String,
    pub distribution: crate::distribution::Distribution,
    pub installer_output: crate::installer::InstallerOutput,
    pub artifacts: Vec<crate::installer::FinalArtifact>,
    pub config_path: Option<PathBuf>,
    pub web_dir: PathBuf,
    /// The app as shipped: a single binary, or a `.app` bundle on macOS.
    pub out_binary: PathBuf,
    /// The file to execute; inside the bundle on macOS.
    pub executable: PathBuf,
    pub out_bytes: u64,
    pub pack: PackSummary,
}

/// Runs the full `oxreact build` pipeline.
pub fn build_app(options: &BuildOptions) -> Result<BuildSummary, CliError> {
    build_with_mode(options, BuildMode::default())
}

/// Select the engine explicitly. The existing library entry point stays on the reference path.
pub fn build_with_mode(options: &BuildOptions, mode: BuildMode) -> Result<BuildSummary, CliError> {
    let cwd = std::env::current_dir().map_err(|source| CliError::Io {
        path: PathBuf::from("."),
        source,
    })?;
    let project = ProjectConfig::load(&cwd, &options.project_dir, options.config_path.as_deref())?;
    let project_dir = project.dir.clone();
    let distribution = crate::distribution::Distribution::resolve(&project)?;
    let raw_cfg = &project.raw;
    let app_name = project.app_name.clone();

    mode.validate_project(raw_cfg)?;
    let decision = mode
        .compiled_roots
        .then(|| aot::roots::decide(&project, options))
        .transpose()?;
    let prepared = decision.as_ref().and_then(aot::roots::Decision::web_dir);
    let lowered = prepared.is_some();
    let mode = if lowered {
        eprintln!("experimental compiled root: local VM-free preview with test controls");
        mode.lowered()
    } else {
        if decision.is_some() {
            eprintln!("root stays on React in compact mode, use --explain for eligibility reasons");
        }
        mode
    };
    if !lowered && !options.skip_app_build {
        run_app_build(&project_dir, &raw_cfg.build)?;
    }

    let web_dir = if let Some(prepared) = prepared {
        prepared
    } else {
        resolve_web_dir(
            &cwd,
            &project_dir,
            options.dist_dir.as_deref(),
            raw_cfg.build.dist_dir.as_deref(),
        )?
    };

    // An app with native modules gets its own runtime, unless one is given.
    let developer_hooks = options.developer_hooks || raw_cfg.build.developer_hooks;
    let mut selection = None;
    let native_runtime = if lowered {
        Some(aot::roots::runtime()?)
    } else if mode.compact() {
        if raw_cfg.native.crate_dir.is_some() {
            if std::env::var_os("OXREACT_COMPACT_BIN").is_some()
                || std::env::var_os("OXREACT_COMPACT_CATALOG").is_some()
            {
                return Err(CliError::Usage("compact native builds link the app crate and cannot use a prebuilt template override".into()));
            }
            Some(
                crate::native::build_compact_runtime(&project_dir, &raw_cfg.native)?
                    .ok_or_else(|| CliError::Usage("missing compact app runtime".into()))?,
            )
        } else {
            let (path, variant) = aot::resolve_runtime(developer_hooks)?;
            selection = variant;
            Some(path)
        }
    } else if options.runtime_binary.is_none() && raw_cfg.build.runtime.is_none() {
        build_native_runtime(&project_dir, &raw_cfg.native, RuntimeProfile::Dist)?
    } else {
        None
    };
    let runtime_binary = match native_runtime {
        Some(runtime) => runtime,
        None => resolve_runtime_binary(
            &cwd,
            &project_dir,
            options.runtime_binary.as_deref(),
            raw_cfg.build.runtime.as_deref(),
            RuntimePreference::Dist,
        )?,
    };
    let prelude = preludes(&project_dir, &raw_cfg.preludes)?;
    let icons = project.load_icons()?;

    let out_binary = output_path(options, &project, &cwd);
    let out_oxpak = options.out_oxpak.as_deref().map(|p| resolve_path(&cwd, p));

    let entry_html = raw_cfg.build.entry_html.as_deref().unwrap_or("index.html");
    let html_path = web_dir.join(entry_html);
    let include_sourcemaps = developer_hooks
        && (options.include_sourcemaps || raw_cfg.build.include_sourcemaps.unwrap_or(false));

    let pack_options = PackOptions {
        web_dir: web_dir.clone(),
        html_path: Some(html_path),
        out_oxpak,
        out_binary: Some(out_binary.clone()),
        runtime_binary: Some(runtime_binary),
        include_sourcemaps,
        app_name: Some(app_name.clone()),
        skip_other_html: false,
        window: Some(project.pack_window()),
        network_allow: raw_cfg.network.allow.clone(),
        extra_assets: project.extra_assets(),
        native_modules: raw_cfg.native.modules.clone(),
        prelude,
        icons: (!icons.is_empty()).then_some(icons),
    };
    // Serialize builds sharing an output directory through final publication.
    // Locking the directory avoids leaving a lock file among the web assets.
    let _output_lock = {
        let dir = out_binary
            .parent()
            .ok_or_else(|| CliError::Usage("missing output directory".into()))?;
        let lock = || -> std::io::Result<std::fs::File> {
            std::fs::create_dir_all(dir)?;
            #[cfg(unix)]
            let file = std::fs::File::open(dir)?;
            #[cfg(windows)]
            let file = {
                // Windows cannot range-lock a directory handle. Keep the
                // per-directory lock outside the app's web and output trees.
                let canonical = std::fs::canonicalize(dir)?;
                let key = crc32fast::hash(canonical.to_string_lossy().to_lowercase().as_bytes());
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(std::env::temp_dir().join(format!("oxreact-build-{key:x}.lock")))?
            };
            file.lock()?;
            Ok(file)
        };
        lock().map_err(|source| CliError::Io {
            path: dir.to_owned(),
            source,
        })?
    };
    let mut plan = mode.prepare(
        &pack_options,
        entry_html,
        &project_dir,
        developer_hooks,
        selection,
    )?;
    if let (Some(decision), Some(plan)) = (decision.as_ref(), plan.as_mut()) {
        decision.record(plan);
    }
    let (pack, artifacts) = pack_directory_with(
        &pack_options,
        raw_cfg.shell.as_ref(),
        (!lowered).then_some(developer_hooks),
        Some(&distribution),
        !options.no_installer,
        raw_cfg.updater.as_ref(),
        raw_cfg.crash_reports,
        plan.as_mut(),
    )?;
    let output = pack
        .output
        .clone()
        .expect("pack_directory writes a runtime output when given out_binary and a runtime");

    if let Some(plan) = plan {
        plan.finish(pack.oxpak_bytes, output.bytes)?;
    }
    let installer_output = pack
        .installer_output
        .clone()
        .expect("a build has a distribution target");
    Ok(BuildSummary {
        installer_output,
        artifacts,
        distribution,
        app_name,
        config_path: project.config_path,
        web_dir: if lowered { project_dir } else { web_dir },
        out_binary: output.path,
        executable: output.executable,
        out_bytes: output.bytes,
        pack,
    })
}

fn output_path(options: &BuildOptions, project: &ProjectConfig, cwd: &Path) -> PathBuf {
    match (&options.out_binary, &project.raw.build.out) {
        (Some(path), _) => resolve_path(cwd, path),
        (None, Some(cfg_out)) => resolve_path(&project.dir, Path::new(cfg_out)),
        (None, None) => project.dir.join("dist").join(&project.app_name),
    }
}

/// Resolve the target from the runtime override, or the host for a native
/// module build, without starting the app build or writing anything.
pub fn plan_output(options: &BuildOptions) -> Result<crate::installer::InstallerOutput, CliError> {
    let cwd = std::env::current_dir().map_err(|source| CliError::Io {
        path: ".".into(),
        source,
    })?;
    let project = ProjectConfig::load(&cwd, &options.project_dir, options.config_path.as_deref())?;
    let distribution = crate::distribution::Distribution::resolve(&project)?;
    let out = output_path(options, &project, &cwd);
    let mut plan = if project.raw.native.crate_dir.is_some()
        && options.runtime_binary.is_none()
        && project.raw.build.runtime.is_none()
    {
        crate::installer::InstallerOutput::for_host(
            &out,
            &project.app_name,
            &distribution.identity,
        )?
    } else {
        let path = resolve_runtime_binary(
            &cwd,
            &project.dir,
            options.runtime_binary.as_deref(),
            project.raw.build.runtime.as_deref(),
            RuntimePreference::Dist,
        )?;
        let bytes = std::fs::read(&path).map_err(|source| CliError::Io { path, source })?;
        crate::installer::InstallerOutput::for_runtime(
            &bytes,
            &out,
            &project.app_name,
            &distribution.identity,
        )?
    };
    if let Some(bundle) = &plan.bundle_path {
        let settings = distribution.macos_signing.resolved()?;
        if options.no_installer && !cfg!(target_os = "macos") {
            if settings.identity.is_some() {
                return Err(CliError::Usage(
                    "Developer ID signing requires macOS".into(),
                ));
            }
            plan.commands = vec![vec![
                "rcodesign".into(),
                "sign".into(),
                bundle.display().to_string(),
            ]];
        } else {
            let work = Path::new("<staging>");
            let staged_bundle = work.join("image").join(bundle.file_name().unwrap());
            plan.commands = crate::dmg::describe(crate::dmg::commands(
                &settings,
                &plan.identifier,
                &staged_bundle,
                (!options.no_installer).then_some(plan.path.as_path()),
                work,
            ));
        }
    }
    if plan.kind == crate::installer::InstallerKind::Nsis {
        plan.commands = crate::nsis::commands(
            &distribution.windows_signing.resolved()?,
            !options.no_installer,
        );
    }
    Ok(plan)
}

fn resolve_web_dir(
    cwd: &Path,
    project_dir: &Path,
    cli_dist: Option<&Path>,
    cfg_dist: Option<&str>,
) -> Result<PathBuf, CliError> {
    if let Some(dir) = cli_dist {
        let resolved = resolve_path(cwd, dir);
        if resolved.is_dir() {
            return Ok(resolved);
        }
        return Err(CliError::Usage(format!(
            "specified --dist directory does not exist: {}",
            resolved.display()
        )));
    }
    if let Some(dir) = cfg_dist {
        let resolved = resolve_path(project_dir, Path::new(dir));
        if resolved.is_dir() {
            return Ok(resolved);
        }
        return Err(CliError::Usage(format!(
            "configured build.distDir does not exist: {}",
            resolved.display()
        )));
    }
    for candidate in ["dist", "build"] {
        let p = project_dir.join(candidate);
        if p.join("index.html").is_file() {
            return Ok(p);
        }
    }
    Err(CliError::Usage(format!(
        "could not locate built web directory with index.html in {}/dist or {}/build (pass --dist)",
        project_dir.display(),
        project_dir.display()
    )))
}

/// A configured build command, run by the platform's shell: `sh -c` on Unix
/// and cmd on Windows, the shell npm also runs package scripts with there.
///
/// On Windows the line goes to `cmd /D /S /C "<line>"`, as npm does: `/S`
/// makes cmd strip exactly the one outer pair of quotes, so a line that
/// itself starts and ends with quotes (a quoted program path and a quoted
/// argument) survives, and `/D` skips AutoRun commands from the registry.
fn shell(command_line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{command_line}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.args(["-c", command_line]);
        c
    }
}

/// npm and yarn are `.cmd` shims on Windows, which `Command` does not find
/// under the bare name.
fn package_manager(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.cmd")
    } else {
        name.to_owned()
    }
}

fn run_app_build(project_dir: &Path, build_cfg: &RawBuildConfig) -> Result<(), CliError> {
    let mut cmd = if let Some(custom) = &build_cfg.command {
        shell(custom)
    } else if project_dir.join("yarn.lock").is_file() {
        let mut c = Command::new(package_manager("yarn"));
        c.arg("build");
        c
    } else {
        let mut c = Command::new(package_manager("npm"));
        c.args(["run", "build"]);
        c
    };

    cmd.current_dir(project_dir);
    for (k, v) in &build_cfg.env {
        cmd.env(k, v);
    }

    let desc = build_cfg
        .command
        .clone()
        .unwrap_or_else(|| "app build".to_owned());
    let status = cmd
        .stdin(Stdio::null())
        .status()
        .map_err(|source| CliError::CommandFailed {
            command: desc.clone(),
            detail: source.to_string(),
        })?;
    if !status.success() {
        return Err(CliError::CommandFailed {
            command: desc,
            detail: status.to_string(),
        });
    }
    Ok(())
}
