// SPDX-License-Identifier: MIT
//! The runtime executable's entry point, shared by app runtimes.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use std::sync::Arc;

use clap::Parser;
use oxreact_gpu::{
    BackendAttempt, FailureStage, GpuSelectionConfig, GraphicsError, TargetPlatform,
};
use oxreact_types::native::NativeDispatcher;
use oxreact_types::pack::runtime_hooks::RuntimeHooks;

use crate::{
    GpuAdapter, ScreenshotRequest, WindowRequest, error_dialog,
    headless::run_headless_with_inspector,
    render_headless,
    window::{WindowRunError, run_window_detailed},
};

#[derive(Debug, Parser)]
#[command(name = "oxreact-runtime", version)]
struct Args {
    #[arg(long, hide = true, exclusive = true)]
    crash_monitor: Option<String>,
    /// Standalone pack or executable with a pack trailer. Defaults to this
    /// executable. An app bundle, or the executable inside one, runs the
    /// bundle's pack.
    input: Option<PathBuf>,
    /// File or URL operands supplied by the desktop after `--`.
    #[arg(last = true, value_name = "FILE_OR_URL")]
    activation: Vec<std::ffi::OsString>,
    /// Render the initial frame offscreen.
    #[arg(long, requires = "out")]
    screenshot: bool,
    /// Path to write the screenshot PNG.
    #[arg(long, requires = "screenshot")]
    out: Option<PathBuf>,
    /// Override the initial window width in CSS pixels.
    #[arg(long)]
    width: Option<u32>,
    /// Override the initial window height in CSS pixels.
    #[arg(long)]
    height: Option<u32>,
    /// Override the window title from the pack.
    #[arg(long, conflicts_with_all = ["screenshot", "headless"])]
    title: Option<String>,
    #[arg(long, default_value_t = 1.0)]
    dpr: f64,
    #[arg(long)]
    gpu_adapter: Option<GpuAdapter>,
    #[arg(long, hide = true, conflicts_with = "screenshot")]
    exit_after_first_frame: bool,
    /// Enable the local test-control socket.
    #[arg(long, conflicts_with = "screenshot")]
    test_control: Option<PathBuf>,
    /// Start a loopback Chrome DevTools endpoint (default 127.0.0.1:9229).
    #[arg(long, num_args=0..=1, require_equals=true, default_missing_value="9229", value_name="HOST:PORT", value_parser=crate::inspector::parse_address, conflicts_with_all=["inspect_brk", "screenshot", "replay", "exit_after_first_frame"])]
    inspect: Option<std::net::SocketAddr>,
    /// Start the debugger and wait before the first application statement.
    #[arg(long, num_args=0..=1, require_equals=true, default_missing_value="9229", value_name="HOST:PORT", value_parser=crate::inspector::parse_address, conflicts_with_all=["screenshot", "replay", "exit_after_first_frame"])]
    inspect_brk: Option<std::net::SocketAddr>,
    /// Run an interactive test session without a window.
    #[arg(long, requires = "test_control", conflicts_with_all = ["screenshot", "exit_after_first_frame"])]
    headless: bool,
    /// Record the session's journal and frames to this file, for
    /// `oxreact replay`. The file holds the app's text and assets. The
    /// OXREACT_RECORD_JOURNAL environment variable does the same.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["screenshot", "replay"])]
    record_journal: Option<PathBuf>,
    /// Warn, through the page's console, when a layout read forces the engine
    /// to lay out because the DOM just changed. OXREACT_FORCED_LAYOUT=1 does
    /// the same.
    #[arg(long, conflicts_with_all = ["screenshot", "replay"])]
    forced_layout: bool,
    /// Draw developer overlays: a comma list of layout, layout-all,
    /// paint-flash, layers, tiles, overdraw and atlas, or all or none.
    /// OXREACT_DEBUG_OVERLAYS does the same.
    #[arg(long, value_name = "LIST", conflicts_with = "replay")]
    debug_overlays: Option<oxreact_types::render::DebugOverlays>,
    /// Replay a recorded journal without JavaScript and print a summary.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = ["input", "screenshot", "headless", "test_control", "exit_after_first_frame", "title"]
    )]
    replay: Option<PathBuf>,
    /// With --replay, render the last frame to this PNG.
    #[arg(long, value_name = "PNG", requires = "replay")]
    replay_out: Option<PathBuf>,
    /// With --replay, render every frame into this directory.
    #[arg(long, value_name = "DIR", requires = "replay")]
    replay_frames: Option<PathBuf>,
    /// Print the licences of the third-party software in this runtime, and so
    /// in every app built from it, then exit.
    #[arg(long, exclusive = true)]
    third_party_notices: bool,
}

impl Args {
    fn validate_hooks(&self, policy: RuntimeHooks) -> Result<(), &'static str> {
        if policy == RuntimeHooks::Disabled {
            if self.inspect.is_some() || self.inspect_brk.is_some() {
                return Err("this app was built with the inspector disabled");
            }
            if self.input.is_some() {
                return Err("this app was built with the runtime pack argument disabled");
            }
            if self.test_control.is_some() {
                return Err("this app was built with --test-control disabled");
            }
            if self.record_journal.is_some() || self.replay.is_some() {
                return Err("this app was built with journal recording and replay disabled");
            }
            if self.forced_layout {
                return Err("this app was built with forced-layout detection disabled");
            }
            if self.debug_overlays.is_some() {
                return Err("this app was built with developer overlays disabled");
            }
        }
        Ok(())
    }
}

/// THIRD_PARTY_NOTICES.txt, which scripts/notices/generate.mjs writes. It
/// travels inside every app `oxreact build` makes from this runtime.
const THIRD_PARTY_NOTICES: &str = include_str!("../../../THIRD_PARTY_NOTICES.txt");

/// The `oxreact-runtime` command line: run a pack in a window, headless under
/// test control, or as a screenshot. An app runtime (one whose app has native
/// modules) calls this from its own `main` with its modules; the stock
/// runtime passes `None`.
pub fn runtime_main(native: Option<Arc<dyn NativeDispatcher>>) -> ExitCode {
    runtime_main_with(|| native)
}

/// Construct app modules only in the app process. Re-executing the binary
/// as its crash monitor must not start app code.
pub fn runtime_main_with(native: impl FnOnce() -> Option<Arc<dyn NativeDispatcher>>) -> ExitCode {
    crate::process_start();
    crate::crash::start();

    crate::memory::configure_arenas();
    let args = Args::parse();
    if let Some(token) = &args.crash_monitor {
        return match crate::crash_monitor::serve(token) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("oxreact crash monitor: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let _monitor = crate::crash_monitor::Lifetime;
    if args.third_party_notices {
        // A closed pipe or, for a Windows GUI app run without a redirect, a
        // missing stdout is not an error worth reporting.
        let _ = std::io::Write::write_all(
            &mut std::io::stdout().lock(),
            THIRD_PARTY_NOTICES.as_bytes(),
        );
        return ExitCode::SUCCESS;
    }
    let automated = args.screenshot
        || args.test_control.is_some()
        || args.exit_after_first_frame
        || args.replay.is_some();
    match run(args, native(), automated) {
        Ok(()) => match crate::requested_exit_code() {
            0 => ExitCode::SUCCESS,
            code => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        },
        Err(RunError::Graphics {
            app_name,
            error,
            dialog_shown,
        }) => {
            if !dialog_shown {
                eprintln!("{}", error.diagnostic_report(&app_name));
                let _ = error_dialog::present_graphics_error(&app_name, &error, automated);
            }
            ExitCode::FAILURE
        }
        Err(RunError::Other(error)) => {
            let message = format!("oxreact-runtime: {error}");
            eprintln!("{message}");
            if !automated && !has_stderr() {
                show_error(&message);
            }
            ExitCode::FAILURE
        }
    }
}

enum RunError {
    Graphics {
        app_name: String,
        error: GraphicsError,
        dialog_shown: bool,
    },
    Other(Box<dyn std::error::Error>),
}

impl<E: std::error::Error + 'static> From<E> for RunError {
    fn from(error: E) -> Self {
        Self::Other(Box::new(error))
    }
}

fn resolve_gpu_config(cli: Option<GpuAdapter>) -> Result<GpuSelectionConfig, GraphicsError> {
    GpuSelectionConfig::from_env(cli).map_err(|reason| GraphicsError {
        platform: TargetPlatform::current(),
        config: GpuSelectionConfig::new(cli.unwrap_or(GpuAdapter::Auto)),
        attempts: vec![BackendAttempt {
            backend: None,
            tier: None,
            adapter_name: None,
            device_type: None,
            driver: None,
            stage: FailureStage::Config,
            reason,
        }],
    })
}

/// Whether stderr reaches anything. A GUI-subsystem process started from
/// Explorer has no standard handles, so its errors would go nowhere; one
/// started by a harness or a console redirect still has a pipe or file.
#[cfg(windows)]
fn has_stderr() -> bool {
    use std::os::windows::io::AsRawHandle;
    !std::io::stderr().as_raw_handle().is_null()
}

#[cfg(not(windows))]
fn has_stderr() -> bool {
    true
}

/// Shows a startup failure to someone who has no console to read it in.
/// Never shown in automation, where a modal dialog would hang the run.
fn show_error(message: &str) {
    let _ = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("oxreact-runtime")
        .set_description(message)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// The pack inside a macOS app bundle, for an input that is the bundle
/// itself or the executable in its `Contents/MacOS`. The pack is
/// `Contents/Resources/app.oxpak`; `oxreact build` writes bundles on macOS.
fn bundle_pack(input: &Path) -> Option<PathBuf> {
    let contents = if input.is_dir() {
        input.join("Contents")
    } else if cfg!(target_os = "macos") {
        input
            .parent()
            .filter(|dir| dir.file_name().is_some_and(|name| name == "MacOS"))?
            .parent()?
            .to_path_buf()
    } else {
        return None;
    };
    let pack = contents
        .join("Resources")
        .join(oxreact_types::pack::BUNDLE_PACK_NAME);
    pack.is_file().then_some(pack)
}

fn run(
    mut args: Args,
    native: Option<Arc<dyn NativeDispatcher>>,
    automated: bool,
) -> Result<(), RunError> {
    let policy = RuntimeHooks::current();
    args.validate_hooks(policy)
        .map_err(|reason| RunError::Other(reason.into()))?;
    if let Some(path) = args.replay.take() {
        return replay(
            &path,
            args.replay_out,
            args.replay_frames,
            args.gpu_adapter.unwrap_or(GpuAdapter::Auto),
        );
    }
    // The environment variable is a developer hook like the flag, so a
    // runtime built with hooks disabled ignores it.
    let forced_layout =
        args.forced_layout || switch_on(policy, env::var_os("OXREACT_FORCED_LAYOUT"));
    let debug_overlays = overlay_mask(
        args.debug_overlays,
        policy,
        env::var_os("OXREACT_DEBUG_OVERLAYS"),
    );
    let record_journal = record_target(
        args.record_journal.take(),
        policy,
        env::var_os("OXREACT_RECORD_JOURNAL"),
    );
    if !args.activation.is_empty() && (args.headless || args.screenshot) {
        return Err(RunError::Other(
            "desktop activation requires a window".into(),
        ));
    }
    let inspector = args
        .inspect
        .or(args.inspect_brk)
        .map(|address| crate::inspector::Inspector::bind(address, args.inspect_brk.is_some()))
        .transpose()?;
    let input = match args.input {
        Some(path) => path,
        None => env::current_exe()?,
    };
    let input = bundle_pack(&input).unwrap_or(input);
    let gpu_config = match resolve_gpu_config(args.gpu_adapter) {
        Ok(config) => config,
        Err(error) => {
            let app_name = args.title.unwrap_or_else(|| "oxreact-runtime".to_owned());
            return Err(RunError::Graphics {
                app_name,
                error,
                dialog_shown: false,
            });
        }
    };
    let gpu_adapter = gpu_config.preference;
    if let Some(out) = args.out {
        let png = render_headless(ScreenshotRequest {
            input,
            width: args.width.unwrap_or(800),
            height: args.height.unwrap_or(600),
            dpr: args.dpr,
            gpu_adapter,
            native: None,
            debug_overlays,
        })?;
        fs::write(out, png)?;
    } else if args.headless {
        run_headless_with_inspector(
            ScreenshotRequest {
                input,
                width: args.width.unwrap_or(800),
                height: args.height.unwrap_or(600),
                dpr: args.dpr,
                gpu_adapter,
                native,
                debug_overlays,
            },
            args.test_control
                .as_deref()
                .expect("clap requires --test-control"),
            record_journal.as_deref(),
            forced_layout,
            inspector.as_ref(),
        )?;
    } else {
        run_window_detailed(
            WindowRequest {
                input,
                width: args.width,
                height: args.height,
                title: args.title,
                gpu_adapter,
                exit_after_first_frame: args.exit_after_first_frame,
                test_control: args.test_control,
                record_journal,
                forced_layout,
                debug_overlays,
                overlay_chord: policy != RuntimeHooks::Disabled,
                native,
            },
            args.activation,
            Some(gpu_config),
            !automated,
            inspector,
        )
        .map_err(|error| match error {
            WindowRunError::Host(host) => RunError::Other(Box::new(host)),
            WindowRunError::Graphics {
                app_name,
                error,
                dialog_shown,
            } => RunError::Graphics {
                app_name,
                error,
                dialog_shown,
            },
        })?;
    }
    Ok(())
}

/// Whether an environment switch is on. A runtime built with hooks disabled
/// ignores it.
fn switch_on(policy: RuntimeHooks, variable: Option<std::ffi::OsString>) -> bool {
    policy != RuntimeHooks::Disabled
        && variable.is_some_and(|value| !value.is_empty() && value != "0")
}

/// The overlays to start with: the flag, else the environment variable. A
/// runtime built with hooks disabled ignores the variable (the flag is already
/// rejected). A variable that is not a valid list is reported and ignored, so
/// a typo in a shell profile cannot stop an app from starting.
fn overlay_mask(
    flag: Option<oxreact_types::render::DebugOverlays>,
    policy: RuntimeHooks,
    variable: Option<std::ffi::OsString>,
) -> oxreact_types::render::DebugOverlays {
    use oxreact_types::render::DebugOverlays;
    if let Some(flag) = flag {
        return flag;
    }
    let Some(value) = variable.filter(|_| policy != RuntimeHooks::Disabled) else {
        return DebugOverlays::NONE;
    };
    match value.to_str().map(str::parse::<DebugOverlays>) {
        Some(Ok(mask)) => mask,
        Some(Err(error)) => {
            eprintln!("oxreact: ignoring OXREACT_DEBUG_OVERLAYS: {error}");
            DebugOverlays::NONE
        }
        None => DebugOverlays::NONE,
    }
}

/// Where to record: the flag, else the environment variable. A runtime built
/// with hooks disabled ignores the variable; the flag is already rejected.
fn record_target(
    flag: Option<PathBuf>,
    policy: RuntimeHooks,
    variable: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    flag.or_else(|| {
        variable
            .filter(|value| !value.is_empty() && policy != RuntimeHooks::Disabled)
            .map(PathBuf::from)
    })
}

/// Replay a recording and print what it holds. A recording that was cut
/// short is replayed up to the cut and then fails the command.
fn replay(
    path: &Path,
    last: Option<PathBuf>,
    all: Option<PathBuf>,
    gpu_adapter: GpuAdapter,
) -> Result<(), RunError> {
    use crate::{ReplayFrames, ReplayRequest, replay_journal};
    let frames = match (&last, &all) {
        (_, Some(_)) => ReplayFrames::All,
        (Some(_), None) => ReplayFrames::Last,
        (None, None) => ReplayFrames::None,
    };
    if let Some(dir) = &all {
        fs::create_dir_all(dir)?;
    }
    let output = replay_journal(ReplayRequest {
        input: path.to_owned(),
        frames,
        gpu_adapter,
        frames_dir: all,
    })
    .map_err(|error| RunError::Other(Box::new(error)))?;
    if let (Some(png), Some(path)) = (&output.last_png, &last) {
        fs::write(path, png)?;
    }
    let mut text = String::new();
    let summary = &output.summary;
    text.push_str(&format!(
        "journal {} on {}: {} batches, {} records, {} frames\n",
        summary.header.runtime_version,
        summary.header.platform,
        summary.batches,
        summary.records,
        summary.frames
    ));
    for line in &output.frames {
        text.push_str(&format!(
            "frame {}: {} fragments, {}x{} device pixels\n",
            line.sequence, line.fragments, line.device[0], line.device[1]
        ));
    }
    for gap in summary.gaps() {
        text.push_str(&format!("note: {gap}\n"));
    }
    let _ = std::io::Write::write_all(&mut std::io::stdout().lock(), text.as_bytes());
    match &summary.cut {
        Some(error) => Err(RunError::Other(
            format!("the recording is cut short: {error}").into(),
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_policy_is_checked_before_selecting_input_or_starting_control() {
        for argv in [
            vec!["app", "another.oxpak"],
            vec!["app", "--test-control", "endpoint"],
            vec!["app", "--headless", "--test-control", "endpoint"],
            vec!["app", "--record-journal", "session.oxjtap"],
            vec!["app", "--replay", "session.oxjtap"],
            vec!["app", "--forced-layout"],
            vec!["app", "--inspect"],
            vec!["app", "--inspect-brk=0"],
        ] {
            let args = Args::try_parse_from(argv).unwrap();
            assert!(args.validate_hooks(RuntimeHooks::Disabled).is_err());
            for policy in [RuntimeHooks::Template, RuntimeHooks::Enabled] {
                assert!(args.validate_hooks(policy).is_ok());
            }
        }
        let normal = Args::try_parse_from(["app"]).unwrap();
        assert!(normal.validate_hooks(RuntimeHooks::Disabled).is_ok());
    }

    #[test]
    fn inspection_preserves_positional_input_and_excludes_batch_modes() {
        let args = Args::try_parse_from(["runtime", "--inspect", "app.oxpak"]).unwrap();
        assert_eq!(args.inspect.unwrap().port(), 9229);
        assert_eq!(args.input.unwrap(), Path::new("app.oxpak"));
        for other in [
            vec!["--inspect-brk"],
            vec!["--replay", "a"],
            vec!["--screenshot", "--out", "a"],
            vec!["--exit-after-first-frame"],
        ] {
            assert!(
                Args::try_parse_from(["runtime", "--inspect"].into_iter().chain(other)).is_err()
            );
        }
    }

    #[test]
    fn the_recording_variable_is_a_hook_like_the_flag() {
        let variable = || Some("env.oxjtap".into());
        for policy in [RuntimeHooks::Template, RuntimeHooks::Enabled] {
            assert_eq!(
                record_target(None, policy, variable()),
                Some(PathBuf::from("env.oxjtap"))
            );
            assert_eq!(
                record_target(Some("flag.oxjtap".into()), policy, variable()),
                Some(PathBuf::from("flag.oxjtap")),
                "the flag wins"
            );
            assert_eq!(record_target(None, policy, Some("".into())), None);
        }
        assert_eq!(
            record_target(None, RuntimeHooks::Disabled, variable()),
            None
        );
    }

    #[test]
    fn the_overlay_variable_is_a_hook_like_the_flag() {
        use oxreact_types::render::DebugOverlays;
        let variable = || Some("layout,tiles".into());
        let both = DebugOverlays::LAYOUT.union(DebugOverlays::TILES);
        for policy in [RuntimeHooks::Template, RuntimeHooks::Enabled] {
            assert_eq!(overlay_mask(None, policy, variable()), both);
            assert_eq!(
                overlay_mask(Some(DebugOverlays::ATLAS), policy, variable()),
                DebugOverlays::ATLAS,
                "the flag wins"
            );
            assert_eq!(
                overlay_mask(None, policy, Some("all".into())),
                DebugOverlays::ALL
            );
            assert_eq!(
                overlay_mask(None, policy, Some("nope".into())),
                DebugOverlays::NONE
            );
            assert_eq!(
                overlay_mask(None, policy, Some("".into())),
                DebugOverlays::NONE
            );
            assert_eq!(overlay_mask(None, policy, None), DebugOverlays::NONE);
        }
        assert_eq!(
            overlay_mask(None, RuntimeHooks::Disabled, variable()),
            DebugOverlays::NONE
        );
    }

    #[test]
    fn the_overlay_flag_is_rejected_when_hooks_are_disabled_and_parsed_otherwise() {
        use oxreact_types::render::DebugOverlays;
        let args = Args::try_parse_from(["app", "--debug-overlays", "layout,atlas"]).unwrap();
        assert_eq!(
            args.debug_overlays,
            Some(DebugOverlays::LAYOUT.union(DebugOverlays::ATLAS))
        );
        assert!(args.validate_hooks(RuntimeHooks::Disabled).is_err());
        assert!(args.validate_hooks(RuntimeHooks::Template).is_ok());
        assert!(Args::try_parse_from(["app", "--debug-overlays", "layuot"]).is_err());
        assert!(Args::try_parse_from(["app", "--replay", "x", "--debug-overlays", "all"]).is_err());
    }

    #[test]
    fn the_forced_layout_variable_is_ignored_when_hooks_are_disabled() {
        for policy in [RuntimeHooks::Template, RuntimeHooks::Enabled] {
            assert!(switch_on(policy, Some("1".into())));
            assert!(!switch_on(policy, Some("0".into())));
            assert!(!switch_on(policy, Some("".into())));
            assert!(!switch_on(policy, None));
        }
        assert!(!switch_on(RuntimeHooks::Disabled, Some("1".into())));
    }

    #[test]
    fn replay_stands_alone_and_recording_cannot_join_a_screenshot() {
        assert!(Args::try_parse_from(["app", "--replay", "a", "--replay-out", "o.png"]).is_ok());
        assert!(
            Args::try_parse_from(["app", "--replay", "a", "--screenshot", "--out", "o"]).is_err()
        );
        assert!(Args::try_parse_from(["app", "--replay-out", "o.png"]).is_err());
        assert!(
            Args::try_parse_from(["app", "--record-journal", "a", "--screenshot", "--out", "o"])
                .is_err()
        );
    }

    #[test]
    fn desktop_operands_cannot_select_a_pack_or_enable_control() {
        let args =
            Args::try_parse_from(["app", "--", "foo.oxpak", "--test-control", "file"]).unwrap();
        assert_eq!(args.activation, ["foo.oxpak", "--test-control", "file"]);
        assert!(args.input.is_none() && args.test_control.is_none());
    }
    #[test]
    fn desktop_operands_in_automated_modes_are_rejected_before_opening_a_pack() {
        for flags in [
            ["--screenshot", "--out", "shot.png"],
            ["--headless", "--test-control", "control"],
        ] {
            let args = Args::try_parse_from(
                ["runtime", "absent.oxpak"]
                    .into_iter()
                    .chain(flags)
                    .chain(["--", "notes://open"]),
            )
            .unwrap();
            let Err(RunError::Other(error)) = run(args, None, true) else {
                panic!("desktop activation in an automated mode must fail before opening a pack");
            };
            assert_eq!(error.to_string(), "desktop activation requires a window");
        }
    }
}
