// SPDX-License-Identifier: MIT
//! `oxreact` CLI entry point.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use oxreact_cli::aot::BuildMode;
use oxreact_cli::build::{BuildOptions, build_with_mode};
use oxreact_cli::dev::{DevInspector, DevOptions, run_dev};
use oxreact_cli::error::CliError;
use oxreact_cli::inspect::{format_inspection, inspect_path};
use oxreact_cli::journal::{format_journal, inspect_journal};
use oxreact_cli::pack::{PackOptions, pack_directory};
use oxreact_cli::replay::{ReplayOptions, run_replay};
use oxreact_cli::screenshot::{ScreenshotOptions, run_screenshot};
use oxreact_cli::update::{
    ArchiveOptions, KeygenOptions, ManifestOptions, SignArtifactsOptions, SignOptions,
    parse_manifest_entry, run_archive, run_keygen, run_manifest, run_sign, run_sign_from_artifacts,
    write_artifact_records,
};

#[derive(Debug, Parser)]
#[command(
    name = "oxreact",
    version,
    about = "Build, pack, inspect, and screenshot Oxreact applications"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Compile index.html -> document.bin and pack a built web directory into an .oxpak or runtime binary
    Pack(PackArgs),
    /// Inspect an .oxpak archive, appended runtime binary, or document.bin
    Inspect(InspectArgs),
    /// Run a Vite dev server with @oxreact/vite-plugin and launch the native runtime
    Dev(DevArgs),
    /// Build an app and pack it into a standalone native binary
    Build(BuildArgs),
    /// Analyze an existing web build without executing it or writing a pack
    Analyze {
        web_dir: PathBuf,
        #[arg(long, default_value = "index.html")]
        html: String,
        /// Reject unresolved executable inputs (does not certify a parser-free runtime)
        #[arg(long)]
        strict_aot: bool,
    },
    /// Generate TypeScript declarations for the app's enabled native modules
    Types(TypesArgs),
    /// Render an HTML file, directory, .oxpak, or packed binary headlessly to PNG
    Screenshot(ScreenshotArgs),
    /// Replay a journal recording (from --record-journal) without JavaScript
    Replay(ReplayArgs),
    /// Generate keys, archive macOS bundles, sign release artifacts, and build update manifests
    Update(UpdateArgs),
}

#[derive(Debug, Args)]
struct PackArgs {
    /// Directory containing the built web assets (including index.html)
    web_dir: PathBuf,
    /// Write the .oxpak archive to this path
    #[arg(long)]
    out: Option<PathBuf>,
    /// Assemble a standalone executable by appending the .oxpak + trailer to --runtime
    #[arg(long)]
    binary: Option<PathBuf>,
    /// Prebuilt oxreact-runtime binary used with --binary
    #[arg(long)]
    runtime: Option<PathBuf>,
    /// Override the entry HTML file (defaults to <web-dir>/index.html)
    #[arg(long)]
    html: Option<PathBuf>,
    /// Include .map sourcemap files in the pack (omitted by default)
    #[arg(long)]
    include_sourcemaps: bool,
    /// Override the app name written to /__oxreact/manifest.json
    #[arg(long)]
    name: Option<String>,
    /// Enable a native module of the runtime the pack will run on (repeatable)
    #[arg(long = "native-module", value_name = "NAME")]
    native_modules: Vec<String>,
}

#[derive(Debug, Args)]
struct DevArgs {
    /// Application directory containing package.json / vite.config.ts
    #[arg(default_value = ".")]
    dir: PathBuf,
    /// Vite port; 0 picks a free port
    #[arg(long, default_value_t = 5173)]
    port: u16,
    /// Vite bind address (default: 127.0.0.1)
    #[arg(long)]
    host: Option<String>,
    /// Path to oxreact.config.{ts,mjs,js,json}
    #[arg(long)]
    config: Option<PathBuf>,
    /// Prebuilt oxreact-runtime binary path (or set OXREACT_RUNTIME_BIN)
    #[arg(long)]
    runtime: Option<PathBuf>,
    /// Window width in CSS pixels (default: oxreact.config window.width or 1280)
    #[arg(long)]
    width: Option<u32>,
    /// Window height in CSS pixels (default: oxreact.config window.height or 800)
    #[arg(long)]
    height: Option<u32>,
    /// Directory for index.html, oxreact-dev.json and the dev pack
    #[arg(long = "work-dir")]
    work_dir: Option<PathBuf>,
    /// Enable the runtime test-control socket at this path
    #[arg(long = "test-control")]
    test_control: Option<PathBuf>,
    /// Run the runtime without a window (requires --test-control)
    #[arg(long)]
    headless: bool,
    /// Enable the runtime debugger on loopback (default 127.0.0.1:9229).
    #[arg(long, num_args=0..=1, require_equals=true, default_missing_value="9229", value_name="HOST:PORT", conflicts_with_all=["inspect_brk", "prepare_only"])]
    inspect: Option<String>,
    /// Enable the debugger and stop before the first application statement.
    #[arg(long, num_args=0..=1, require_equals=true, default_missing_value="9229", value_name="HOST:PORT", conflicts_with="prepare_only")]
    inspect_brk: Option<String>,
    /// Write the dev pack and stop without launching the runtime
    #[arg(long = "prepare-only")]
    prepare_only: bool,
    /// Record the session's journal and frames to this file. The file holds the
    /// app's text and assets; replay it with `oxreact replay`
    #[arg(long = "record-journal", value_name = "FILE")]
    record_journal: Option<PathBuf>,
    /// Warn in the console when a layout read forces the engine to lay out
    /// because the DOM just changed, with both code sites
    #[arg(long = "forced-layout")]
    forced_layout: bool,
    /// Draw developer overlays: a comma list of layout, layout-all,
    /// paint-flash, layers, tiles, overdraw and atlas, or all. In a window,
    /// Ctrl+Alt+Shift with 1 to 7 toggles them and 0 clears them
    #[arg(long = "debug-overlays", value_name = "LIST")]
    debug_overlays: Option<String>,
    /// Connect React DevTools: run `npx react-devtools` (the same version as
    /// react-devtools-core, installed in the app) and give HOST:PORT only if
    /// it is not 127.0.0.1:8097. `OXREACT_REACT_DEVTOOLS` does the same
    #[arg(
        long = "react-devtools",
        value_name = "HOST:PORT",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = ""
    )]
    react_devtools: Option<String>,
}

#[derive(Debug, Args)]
struct BuildArgs {
    /// Build the runnable app only, skipping installer generation
    #[arg(long)]
    no_installer: bool,
    /// Print the planned installer location and target as JSON without building or writing files
    #[arg(long)]
    dry_run: bool,
    /// Application directory containing package.json / oxreact.config.ts
    #[arg(default_value = ".")]
    dir: PathBuf,
    /// Path to oxreact.config.{ts,mjs,js,json}
    #[arg(long)]
    config: Option<PathBuf>,
    /// Output native binary path (default: <dir>/dist/<name>)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Also write the standalone .oxpak archive to this path
    #[arg(long = "oxpak-out")]
    oxpak_out: Option<PathBuf>,
    /// Prebuilt runtime path or "compact" for the experimental QuickJS-ng runtime
    #[arg(long)]
    runtime: Option<PathBuf>,
    /// Use source execution in the compact runtime for comparison with bytecode
    #[arg(long, conflicts_with = "strict_aot")]
    compact_source: bool,
    /// Require closed executable inputs and a verified parser-free compact runtime
    #[arg(long)]
    strict_aot: bool,
    /// Write the build report to target/oxreact/build-report.json under the project
    #[arg(long)]
    explain: bool,
    /// Disable partial evaluation and dependent UIIR passes (currently off by default)
    #[arg(long)]
    no_precalculation: bool,
    /// Fold proven constants in packaged compact modules (experimental, changes source text)
    #[arg(long, conflicts_with_all = ["no_precalculation", "compact_source", "strict_aot"])]
    experimental_precalculation: bool,
    /// Try a declared VM-free local root, retaining compact React for ineligible apps
    #[arg(long, requires_all = ["no_installer", "developer_hooks"], conflicts_with_all = ["dry_run", "strict_aot", "compact_source", "experimental_precalculation", "no_precalculation"])]
    experimental_compiled_roots: bool,
    /// Override the built web output directory (auto-detects dist/ then build/)
    #[arg(long)]
    dist: Option<PathBuf>,
    /// Skip running the app's own build command
    #[arg(long)]
    skip_app_build: bool,
    /// Allow test control, an alternate pack and an external opener override in this build
    #[arg(long)]
    developer_hooks: bool,
    /// Include .map sourcemap files in the pack (omitted by default)
    #[arg(long)]
    include_sourcemaps: bool,
    /// Write the final installer records as JSON, for `oxreact update sign --from-artifacts`
    #[arg(long = "artifacts-json")]
    artifacts_json: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct TypesArgs {
    /// App directory containing oxreact.config
    #[arg(default_value = ".")]
    dir: PathBuf,
    /// Path to oxreact.config.{ts,mjs,js,json}
    #[arg(long)]
    config: Option<PathBuf>,
    /// Declaration path (default: <dir>/oxreact-native.d.ts)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Check that the declaration is present and up to date
    #[arg(long)]
    check: bool,
}

#[derive(Debug, Args)]
struct ScreenshotArgs {
    /// Input HTML file, web directory, .oxpak archive, or packed runtime binary
    input: PathBuf,
    /// Output PNG path
    #[arg(long)]
    out: PathBuf,
    /// Viewport width in CSS pixels
    #[arg(long, default_value_t = 800)]
    width: u32,
    /// Viewport height in CSS pixels
    #[arg(long, default_value_t = 600)]
    height: u32,
    /// Device pixel ratio
    #[arg(long, default_value_t = 1.0)]
    dpr: f64,
    /// Timeout in seconds before aborting headless render
    #[arg(long, default_value_t = 30)]
    timeout: u64,
    /// GPU adapter preference: auto, software, or hardware
    #[arg(long = "gpu-adapter", default_value = "auto")]
    gpu_adapter: String,
    /// Path to oxreact-runtime binary (or set OXREACT_RUNTIME_BIN)
    #[arg(long)]
    runtime: Option<PathBuf>,
    /// Draw developer overlays: a comma list of layout, layout-all,
    /// paint-flash, layers, tiles, overdraw and atlas, or all
    #[arg(long, value_name = "LIST")]
    overlays: Option<String>,
}

#[derive(Debug, Args)]
struct ReplayArgs {
    /// Journal recording written by --record-journal
    input: PathBuf,
    /// Render the last frame to this PNG (needs a GPU adapter)
    #[arg(long)]
    out: Option<PathBuf>,
    /// Render every frame into this directory as frame-<n>.png (needs a GPU adapter)
    #[arg(long = "frames-dir")]
    frames_dir: Option<PathBuf>,
    /// Timeout in seconds before aborting the replay
    #[arg(long, default_value_t = 120)]
    timeout: u64,
    /// GPU adapter preference: auto, software, or hardware
    #[arg(long = "gpu-adapter", default_value = "auto")]
    gpu_adapter: String,
    /// Path to oxreact-runtime binary (or set OXREACT_RUNTIME_BIN)
    #[arg(long)]
    runtime: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct InspectArgs {
    /// Dump and validate an .oxpak archive, appended runtime binary, or document.bin
    #[arg(long = "dump-pack")]
    dump_pack: Option<PathBuf>,
    /// Summarize a journal recording: header, assets, batches and frames
    #[arg(long, conflicts_with = "dump_pack")]
    journal: Option<PathBuf>,
    /// Emit JSON instead of human-readable text
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct UpdateArgs {
    #[command(subcommand)]
    command: UpdateCommand,
}

#[derive(Debug, Subcommand)]
enum UpdateCommand {
    /// Generate an ML-DSA-65 signing keypair (refuses git worktrees/project dirs unless --force)
    Keygen {
        /// Output path for the private signing seed file (0600 on Unix)
        #[arg(long)]
        out: PathBuf,
        /// Optional path to also write the public key string
        #[arg(long = "pub-out")]
        pub_out: Option<PathBuf>,
        /// Allow overwriting an existing file or writing inside a git worktree / project directory
        #[arg(long)]
        force: bool,
    },
    /// Package a signed macOS .app bundle into a deterministic .app.tar.gz update archive
    Archive {
        /// Path to the signed .app bundle directory
        bundle: PathBuf,
        /// Output .app.tar.gz path
        #[arg(long)]
        out: PathBuf,
    },
    /// Sign a release artifact (AppImage, .app.tar.gz, or NSIS setup EXE) with ML-DSA-65
    Sign {
        /// Release artifact file to sign
        #[arg(required_unless_present = "from_artifacts")]
        artifact: Option<PathBuf>,
        /// Sign every installer an `oxreact build --artifacts-json` run recorded, taking the
        /// identifier, version and target from the records (archives macOS apps first)
        #[arg(long = "from-artifacts", conflicts_with_all = ["artifact", "app", "version", "targets", "out"])]
        from_artifacts: Option<PathBuf>,
        /// Application identifier (distribution.identifier)
        #[arg(long, required_unless_present = "from_artifacts")]
        app: Option<String>,
        /// Full SemVer release version (distribution.version)
        #[arg(long, required_unless_present = "from_artifacts")]
        version: Option<String>,
        /// Target triple(s) to sign (repeatable for universal macOS archives)
        #[arg(long = "target", required_unless_present = "from_artifacts")]
        targets: Vec<oxreact_updater::Target>,
        /// Path to the private signing key file (or set OXREACT_UPDATER_PRIVATE_KEY)
        #[arg(long)]
        key: Option<PathBuf>,
        /// Output .sig.json path (single-target invocations only)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Merge signed target fragments into a validated latest.json update manifest
    Manifest {
        /// Full SemVer release version shared by all entries
        #[arg(long)]
        version: String,
        /// Optional plain-text release notes (unsigned)
        #[arg(long, conflicts_with = "notes_file")]
        notes: Option<String>,
        /// Optional file containing plain-text release notes (unsigned)
        #[arg(long = "notes-file", conflicts_with = "notes")]
        notes_file: Option<PathBuf>,
        /// Optional ISO-8601 publication timestamp (unsigned)
        #[arg(long = "pub-date")]
        pub_date: Option<String>,
        /// Platform entry as <https-url>=<path-to-sig.json> (repeatable)
        #[arg(long = "entry", required = true)]
        entries: Vec<String>,
        /// Output manifest JSON path (e.g. latest.json)
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), CliError> {
    match cli.command {
        Command::Pack(args) => {
            if args.out.is_none() && args.binary.is_none() {
                return Err(CliError::Usage(
                    "specify at least one of --out <file.oxpak> or --binary <out-exe>".to_owned(),
                ));
            }
            let summary = pack_directory(&PackOptions {
                web_dir: args.web_dir,
                html_path: args.html,
                out_oxpak: args.out.clone(),
                out_binary: args.binary.clone(),
                runtime_binary: args.runtime,
                include_sourcemaps: args.include_sourcemaps,
                app_name: args.name,
                skip_other_html: false,
                window: None,
                network_allow: Vec::new(),
                extra_assets: Vec::new(),
                native_modules: args.native_modules,
                prelude: None,
                icons: None,
            })?;
            println!(
                "packed {} entries ({} bytes, crc32={:#010x}) from {} (nodes={}, batches={}, scripts={})",
                summary.entry_count,
                summary.oxpak_bytes,
                summary.oxpak_crc32,
                summary.entry_html,
                summary.document.node_count,
                summary.document.batch_count,
                summary.document.script_count
            );
            Ok(())
        }
        Command::Inspect(args) => {
            if let Some(path) = args.journal {
                let info = inspect_journal(&path)?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&info)?);
                } else {
                    print!("{}", format_journal(&info));
                }
                return Ok(());
            }
            let Some(path) = args.dump_pack else {
                return Err(CliError::Usage(
                    "pass --dump-pack <file> or --journal <file>".to_owned(),
                ));
            };
            let info = inspect_path(&path)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                print!("{}", format_inspection(&info));
            }
            Ok(())
        }
        Command::Dev(args) => {
            let summary = run_dev(&DevOptions {
                project_dir: args.dir,
                config_path: args.config,
                port: args.port,
                host: args.host,
                runtime_binary: args.runtime,
                width: args.width,
                height: args.height,
                work_dir: args.work_dir,
                test_control: args.test_control,
                headless: args.headless,
                prepare_only: args.prepare_only,
                record_journal: args.record_journal,
                forced_layout: args.forced_layout,
                inspector: args
                    .inspect
                    .map(DevInspector::Listen)
                    .or_else(|| args.inspect_brk.map(DevInspector::Break)),
                debug_overlays: args.debug_overlays,
                react_devtools: args.react_devtools.or_else(|| {
                    std::env::var("OXREACT_REACT_DEVTOOLS")
                        .ok()
                        .filter(|value| !value.trim().is_empty())
                }),
            })?;
            if args.prepare_only {
                println!(
                    "wrote dev pack for {} at {} (origin {})",
                    summary.app_name,
                    summary.pack.display(),
                    summary.origin
                );
            }
            Ok(())
        }
        Command::Analyze {
            web_dir,
            html,
            strict_aot,
        } => {
            let report = oxreact_cli::aot::analyze(&web_dir, &html, strict_aot)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        Command::Build(args) => {
            let mode = BuildMode::new(
                args.runtime.as_deref(),
                args.compact_source,
                args.strict_aot,
                args.explain,
                args.no_precalculation,
            )?
            .with_precalculation(args.experimental_precalculation)?
            .with_compiled_roots(args.experimental_compiled_roots)?;
            let mut options = BuildOptions {
                no_installer: args.no_installer,
                project_dir: args.dir,
                config_path: args.config,
                out_binary: args.out,
                out_oxpak: args.oxpak_out,
                runtime_binary: args.runtime,
                dist_dir: args.dist,
                skip_app_build: args.skip_app_build,
                developer_hooks: args.developer_hooks,
                include_sourcemaps: args.include_sourcemaps,
            };
            if args.dry_run {
                if mode.compact() {
                    options.runtime_binary =
                        Some(oxreact_cli::aot::compact_runtime(options.developer_hooks)?);
                }
                let planned = oxreact_cli::build::plan_output(&options)?;
                println!("{}", serde_json::to_string_pretty(&planned)?);
                return Ok(());
            }
            let summary = build_with_mode(&options, mode)?;
            if let Some(out) = &args.artifacts_json {
                write_artifact_records(out, &summary.artifacts)?;
            }
            println!(
                "built {} -> {} ({:.1} MiB; {} entries, {} bytes pack, crc32={:#010x})",
                summary.app_name,
                summary.out_binary.display(),
                summary.out_bytes as f64 / (1024.0 * 1024.0),
                summary.pack.entry_count,
                summary.pack.oxpak_bytes,
                summary.pack.oxpak_crc32
            );
            for artifact in &summary.artifacts {
                println!(
                    "installer {} ({} bytes, {}-{})",
                    artifact.path.display(),
                    artifact.bytes,
                    artifact.os,
                    artifact.arch
                );
                if artifact.kind == oxreact_cli::installer::InstallerKind::Nsis {
                    println!(
                        "Windows Authenticode: {}",
                        if artifact.signed {
                            "verified"
                        } else {
                            "unsigned"
                        }
                    );
                }
            }
            Ok(())
        }
        Command::Types(args) => {
            let path = oxreact_cli::native::generate_types(
                &args.dir,
                args.config.as_deref(),
                args.out.as_deref(),
                args.check,
            )?;
            println!(
                "{} {}",
                if args.check { "checked" } else { "generated" },
                path.display()
            );
            Ok(())
        }
        Command::Screenshot(args) => {
            run_screenshot(&ScreenshotOptions {
                input: args.input,
                out: args.out.clone(),
                width: args.width,
                height: args.height,
                dpr: args.dpr,
                gpu_adapter: args.gpu_adapter,
                runtime_binary: args.runtime,
                timeout_secs: args.timeout,
                overlays: args.overlays,
            })?;
            println!("wrote screenshot {}", args.out.display());
            Ok(())
        }
        Command::Replay(args) => {
            let summary = run_replay(&ReplayOptions {
                input: args.input,
                out: args.out.clone(),
                frames_dir: args.frames_dir,
                gpu_adapter: args.gpu_adapter,
                runtime_binary: args.runtime,
                timeout_secs: args.timeout,
            })?;
            print!("{summary}");
            if let Some(out) = args.out {
                println!("wrote last frame {}", out.display());
            }
            Ok(())
        }
        Command::Update(args) => match args.command {
            UpdateCommand::Keygen {
                out,
                pub_out,
                force,
            } => {
                let summary = run_keygen(&KeygenOptions {
                    out,
                    pub_out,
                    force,
                })?;
                println!(
                    "wrote private signing key to {}",
                    summary.private_key_path.display()
                );
                if let Some(pub_path) = &summary.public_key_path {
                    println!("wrote public key to {}", pub_path.display());
                }
                println!(
                    "public key (list it in oxreact.config updater.publicKeys, with a backup key):"
                );
                println!("{}", summary.public_key);
                eprintln!("Keep the private key file out of version control and out of app packs.");
                Ok(())
            }
            UpdateCommand::Archive { bundle, out } => {
                let bytes = run_archive(&ArchiveOptions {
                    bundle,
                    out: out.clone(),
                })?;
                println!("wrote verified archive {} ({bytes} bytes)", out.display());
                Ok(())
            }
            UpdateCommand::Sign {
                artifact,
                from_artifacts,
                app,
                version,
                targets,
                key,
                out,
            } => {
                let outputs = if let Some(records) = from_artifacts {
                    run_sign_from_artifacts(&SignArtifactsOptions {
                        records,
                        key_file: key,
                    })?
                } else {
                    run_sign(&SignOptions {
                        artifact: artifact.expect("clap requires an artifact"),
                        app: app.expect("clap requires --app"),
                        version: version.expect("clap requires --version"),
                        targets,
                        key_file: key,
                        out,
                    })?
                };
                for item in outputs {
                    println!(
                        "signed {} ({} bytes, sha256={}) -> {}",
                        item.target,
                        item.fragment.size,
                        item.fragment.sha256,
                        item.fragment_path.display()
                    );
                }
                Ok(())
            }
            UpdateCommand::Manifest {
                version,
                notes,
                notes_file,
                pub_date,
                entries,
                out,
            } => {
                let parsed_entries = entries
                    .iter()
                    .map(|raw| parse_manifest_entry(raw))
                    .collect::<Result<Vec<_>, _>>()?;
                let manifest = run_manifest(&ManifestOptions {
                    version,
                    notes,
                    notes_file,
                    pub_date,
                    entries: parsed_entries,
                    out: out.clone(),
                })?;
                println!(
                    "wrote update manifest {} (version {}, {} target(s))",
                    out.display(),
                    manifest.version,
                    manifest.platforms.len()
                );
                Ok(())
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debugger_flags_preserve_the_project_and_require_a_runtime() {
        let Command::Dev(dev) = Cli::try_parse_from(["oxreact", "dev", "--inspect", "./project"])
            .unwrap()
            .command
        else {
            panic!("expected dev command");
        };
        assert_eq!(dev.dir, PathBuf::from("./project"));
        assert_eq!(dev.inspect.as_deref(), Some("9229"));
        assert!(
            Cli::try_parse_from(["oxreact", "dev", "--inspect-brk=0", "--prepare-only"]).is_err()
        );
        assert!(Cli::try_parse_from(["oxreact", "dev", "--inspect", "--inspect-brk"]).is_err());
    }
}
