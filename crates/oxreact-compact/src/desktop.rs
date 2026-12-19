// SPDX-License-Identifier: MIT

#[cfg(feature = "developer-tools")]
mod accessibility;
#[cfg(feature = "developer-tools")]
mod control;
#[path = "descriptor.rs"]
mod descriptor;
mod input;
mod scene;
mod services;
#[cfg(feature = "developer-tools")]
mod trace;
mod window;

pub(super) static EXIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

use std::{env, ffi::OsString, fs::File, path::PathBuf, sync::Arc};

use oxreact_assets::Pack;
use oxreact_gpu::AdapterPreference;
use oxreact_types::pack::{BUNDLE_PACK_NAME, MANIFEST_PATH, runtime_hooks::RuntimeHooks};
use serde::Deserialize;

type Result<T> = std::result::Result<T, String>;

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(feature = "developer-tools")]
const USAGE: &str = "oxreact-compact [--pack APP.oxpak] [--width CSS] [--height CSS]
    [--headless] [--scale DPR] [--trace steps.json] [--eval EXPR] [--screenshot FILE.png]
    [--exit-after-frames COUNT]
    [--test-control -]
    [--gpu-adapter auto|hardware|software]
oxreact-compact --aot-descriptor
oxreact-compact --third-party-notices";

#[derive(Debug, Default)]
struct Options {
    pack: Option<PathBuf>,
    width: Option<u32>,
    height: Option<u32>,
    scale: Option<f64>,
    headless: bool,
    #[cfg(feature = "developer-tools")]
    trace: Option<PathBuf>,
    #[cfg(feature = "developer-tools")]
    control: Option<PathBuf>,
    #[cfg(feature = "developer-tools")]
    screenshot: Option<PathBuf>,
    #[cfg(feature = "developer-tools")]
    eval: Option<String>,
    frames: Option<u32>,
    adapter: AdapterPreference,
}

#[derive(Debug)]
enum Command {
    #[cfg(feature = "developer-tools")]
    Descriptor,
    Notices,
    #[cfg(feature = "developer-tools")]
    Help,
    Run(Options),
}

fn parse(policy: RuntimeHooks, args: impl Iterator<Item = OsString>) -> Result<Command> {
    let args = args.collect::<Vec<_>>();
    if matches!(args.as_slice(), [arg] if arg == "--third-party-notices") {
        return Ok(Command::Notices);
    }
    #[cfg(not(feature = "developer-tools"))]
    if policy == RuntimeHooks::Enabled {
        return Err("developer hooks enabled on a runtime built without developer-tools".into());
    }
    if (policy == RuntimeHooks::Disabled || !cfg!(feature = "developer-tools")) && !args.is_empty()
    {
        return Err("this app was built with developer hooks disabled".into());
    }
    #[cfg(not(feature = "developer-tools"))]
    return Ok(Command::Run(Options::default()));
    #[cfg(feature = "developer-tools")]
    parse_developer(args)
}

#[cfg(feature = "developer-tools")]
fn parse_developer(args: Vec<OsString>) -> Result<Command> {
    if let [arg] = args.as_slice() {
        if arg == "--aot-descriptor" {
            return Ok(Command::Descriptor);
        }
        if arg == "--help" || arg == "-h" {
            return Ok(Command::Help);
        }
    }
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("missing value for {flag:?}"))
        };
        match flag.to_str() {
            Some("--pack") if options.pack.is_none() => options.pack = Some(value()?.into()),
            Some("--width") => options.width = Some(number(value()?)?),
            Some("--height") => options.height = Some(number(value()?)?),
            Some("--scale" | "--dpr") => options.scale = Some(number(value()?)?),
            Some("--gpu-adapter") => {
                options.adapter = value()?.to_str().ok_or("invalid GPU adapter")?.parse()?;
            }
            Some("--exit-after-first-frame") => options.frames = Some(1),
            Some("--exit-after-frames") => options.frames = Some(number(value()?)?),
            Some("--headless") => options.headless = true,
            Some("--test-control") if options.control.is_none() => {
                options.control = Some(value()?.into())
            }
            Some("--trace") => options.trace = Some(value()?.into()),
            Some("--eval") => {
                options.eval = Some(
                    value()?
                        .into_string()
                        .map_err(|_| "invalid UTF-8 expression")?,
                );
            }
            Some("--screenshot") => {
                let path = value()?;
                options.screenshot = Some(if path == "--out" { value()? } else { path }.into());
            }
            _ if !flag.to_string_lossy().starts_with('-') && options.pack.is_none() => {
                options.pack = Some(flag.into());
            }
            _ => return Err(format!("unexpected argument {flag:?}\n{USAGE}")),
        }
    }
    #[cfg(not(target_os = "linux"))]
    if options
        .control
        .as_deref()
        .is_some_and(|path| path != std::path::Path::new("-"))
    {
        return Err("use --test-control - on this platform".into());
    }
    if options.control.is_some()
        && (options.trace.is_some() || options.eval.is_some() || options.screenshot.is_some())
    {
        return Err("--test-control cannot be combined with batch commands".into());
    }
    options.headless |=
        options.trace.is_some() || options.eval.is_some() || options.screenshot.is_some();
    if options.frames == Some(0) || options.frames.is_some() && options.headless {
        return Err("--exit-after-frames requires a window and a positive frame count".into());
    }
    if options.scale.is_some() && !options.headless && options.control.is_none() {
        return Err("a window uses the native scale factor unless under test control".into());
    }
    Ok(Command::Run(options))
}

#[cfg(feature = "developer-tools")]
fn number<T: std::str::FromStr>(value: OsString) -> Result<T> {
    value
        .to_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid number {value:?}"))
}

fn pack_path(path: PathBuf) -> PathBuf {
    if path.is_dir() {
        return path.join("Contents/Resources").join(BUNDLE_PACK_NAME);
    }
    if cfg!(target_os = "macos")
        && let Some(parent) = path.parent()
        && parent.ends_with("Contents/MacOS")
        && let Some(contents) = parent.parent()
    {
        return contents.join("Resources").join(BUNDLE_PACK_NAME);
    }
    path
}

#[derive(Default, Deserialize)]
struct Manifest {
    app_name: Option<String>,
    window: Option<Window>,
}

#[derive(Default, Deserialize)]
struct Window {
    title: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    resizable: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    width: u32,
    height: u32,
    scale: f64,
}

impl Size {
    fn new(width: u32, height: u32, scale: f64) -> Result<Self> {
        let physical = [width, height].map(|n| (f64::from(n) * scale).round());
        if !scale.is_finite()
            || scale <= 0.0
            || physical.iter().any(|n| !(1.0..=16384.0).contains(n))
        {
            return Err("invalid viewport, expected 1–16384 device pixels per axis".into());
        }
        Ok(Self {
            width,
            height,
            scale,
        })
    }
}

pub(super) fn run(policy: RuntimeHooks, args: impl Iterator<Item = OsString>) -> Result<()> {
    // Retain the record under LTO and linker section GC in both entry points.
    std::hint::black_box(&descriptor::CAPABILITIES);
    let mut options = match parse(policy, args)? {
        Command::Notices => {
            print!("{}", include_str!("../../../THIRD_PARTY_NOTICES.txt"));
            return Ok(());
        }
        #[cfg(feature = "developer-tools")]
        Command::Descriptor => {
            println!("{}", descriptor::report());
            return Ok(());
        }
        #[cfg(feature = "developer-tools")]
        Command::Help => {
            println!("{USAGE}");
            #[cfg(target_os = "linux")]
            println!("    [--headless] --test-control SOCKET");
            return Ok(());
        }
        Command::Run(options) => options,
    };
    #[cfg(feature = "developer-tools")]
    let startup = (!options.headless && policy != RuntimeHooks::Disabled)
        .then(|| oxreact_gpu::StartupSpan::new("pack-compact-and-event-loop"));
    let path = pack_path(match options.pack.take() {
        Some(path) => path,
        None => env::current_exe().map_err(message)?,
    });
    let file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let pack = Arc::new(Pack::open_file(file).map_err(|e| format!("{}: {e}", path.display()))?);
    let manifest: Manifest = pack
        .read_entry(MANIFEST_PATH)
        .map_err(message)?
        .map(|asset| serde_json::from_slice(&asset.bytes))
        .transpose()
        .map_err(message)?
        .unwrap_or_default();
    // Headless validation has a fixed CSS viewport, independent of the
    // author's initial native window size (as in oxreact screenshot).
    let window = manifest
        .window
        .filter(|_| !options.headless)
        .unwrap_or_default();
    let size = Size::new(
        options.width.or(window.width).unwrap_or(800),
        options.height.or(window.height).unwrap_or(600),
        options.scale.unwrap_or(1.0),
    )?;
    oxreact_layout::configure_worker_pool(
        std::thread::available_parallelism().map_or(1, usize::from),
    );
    #[cfg(feature = "developer-tools")]
    if options.headless {
        return trace::run(pack, size, options);
    }
    window::run(
        pack,
        size,
        window
            .title
            .or(manifest.app_name)
            .unwrap_or_else(|| "Oxreact".into()),
        window.resizable.unwrap_or(true),
        #[cfg(feature = "developer-tools")]
        window::Automation::configure(policy, options.control.as_deref(), options.scale, startup)?,
        options.frames,
        options.adapter,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "developer-tools")]
    fn inherited_control_requires_developer_hooks_in_both_modes() {
        let args = ["--headless", "--test-control", "-"];
        assert!(command(RuntimeHooks::Enabled, &args).is_ok());
        assert!(command(RuntimeHooks::Disabled, &args).is_err());
        assert!(command(RuntimeHooks::Disabled, &args[1..]).is_err());
        for policy in [RuntimeHooks::Enabled, RuntimeHooks::Template] {
            for headless in [false, true] {
                let mut flags = vec!["--test-control", "-", "--dpr", "1.5"];
                if headless {
                    flags.push("--headless");
                }
                let Command::Run(options) = command(policy, &flags).unwrap() else {
                    panic!("expected a controlled app");
                };
                assert_eq!(options.headless, headless);
                assert_eq!(options.control, Some("-".into()));
                assert_eq!(options.scale, Some(1.5));
                flags.extend(["--eval", "1"]);
                assert!(command(policy, &flags).is_err());
            }
        }
        assert!(command(RuntimeHooks::Enabled, &["--scale", "1.5"]).is_err());
        assert_eq!(
            command(RuntimeHooks::Enabled, &["--test-control", "socket"]).is_ok(),
            cfg!(target_os = "linux")
        );
        assert!(
            command(
                RuntimeHooks::Enabled,
                &["--headless", "--test-control", "-", "--eval", "1"]
            )
            .is_err()
        );
    }

    fn command(policy: RuntimeHooks, args: &[&str]) -> Result<Command> {
        parse(policy, args.iter().map(OsString::from))
    }

    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    #[test]
    fn linux_socket_supports_windows_and_requires_developer_hooks() {
        let args = ["--headless", "--test-control", "path"];
        assert!(command(RuntimeHooks::Enabled, &args).is_ok());
        assert!(command(RuntimeHooks::Disabled, &args).is_err());
        assert!(command(RuntimeHooks::Template, &args[1..]).is_ok());
        assert!(
            command(
                RuntimeHooks::Template,
                &["--test-control", "path", "--dpr", "2"]
            )
            .is_ok()
        );
        assert!(command(RuntimeHooks::Template, &["--dpr", "2"]).is_err());
        assert!(command(RuntimeHooks::Disabled, &["--test-control", "path"]).is_err());
        assert!(
            command(
                RuntimeHooks::Enabled,
                &["--headless", "--test-control", "path", "--eval", "1"]
            )
            .is_err()
        );
    }

    #[test]
    fn personalized_policy_blocks_every_developer_entry_before_io() {
        assert!(command(RuntimeHooks::Disabled, &[]).is_ok());
        assert!(matches!(
            command(RuntimeHooks::Disabled, &["--third-party-notices"]),
            Ok(Command::Notices)
        ));
        assert!(
            command(
                RuntimeHooks::Disabled,
                &["--third-party-notices", "--eval", "1"]
            )
            .is_err()
        );
        for args in [
            &["--pack", "other"][..],
            &["other"],
            &["--eval", "1"],
            &["--trace", "missing"],
            &["--headless"],
            &["--test-control", "-"],
            &["--headless", "--test-control", "-"],
            #[cfg(target_os = "linux")]
            &["--test-control", "sock"],
            &["--screenshot", "out"],
            &["--exit-after-first-frame"],
            &["--aot-descriptor"],
            &["--gpu-adapter", "software"],
            &["--width", "200"],
        ] {
            assert!(
                command(RuntimeHooks::Disabled, args)
                    .unwrap_err()
                    .contains("disabled")
            );
            for policy in [RuntimeHooks::Enabled, RuntimeHooks::Template] {
                assert_eq!(
                    command(policy, args).is_ok(),
                    cfg!(feature = "developer-tools")
                );
            }
        }
    }

    #[test]
    #[cfg(feature = "developer-tools")]
    fn descriptor_is_exclusive_and_screenshot_supports_host_syntax() {
        let policy = RuntimeHooks::Template;
        assert!(matches!(
            command(policy, &["--aot-descriptor"]),
            Ok(Command::Descriptor)
        ));
        assert!(command(policy, &["--aot-descriptor", "--trace", "bad"]).is_err());
        let Command::Run(options) = command(
            policy,
            &["a.oxpak", "--screenshot", "--out", "file.png", "--dpr", "2"],
        )
        .unwrap() else {
            panic!()
        };
        assert!(options.headless);
        assert_eq!(options.scale, Some(2.0));
        assert_eq!(options.screenshot, Some("file.png".into()));
        assert!(command(policy, &["--headless", "--exit-after-first-frame"]).is_err());
        assert!(command(policy, &["--trace"]).is_err());
    }

    #[cfg(not(feature = "developer-tools"))]
    #[test]
    fn production_rejects_enabled_policy_even_without_arguments() {
        assert!(
            command(RuntimeHooks::Enabled, &[])
                .unwrap_err()
                .contains("developer-tools")
        );
        assert!(command(RuntimeHooks::Template, &[]).is_ok());
        for policy in [
            RuntimeHooks::Template,
            RuntimeHooks::Disabled,
            RuntimeHooks::Enabled,
        ] {
            assert!(matches!(
                command(policy, &["--third-party-notices"]),
                Ok(Command::Notices)
            ));
            assert!(command(policy, &["--third-party-notices", "--help"]).is_err());
        }
    }

    #[test]
    fn invalid_device_dimensions_fail_early() {
        for scale in [f64::NAN, f64::INFINITY, -1.0, 0.0, 100.] {
            assert!(Size::new(800, 600, scale).is_err());
        }
        assert!(Size::new(0, 1, 1.0).is_err());
        assert!(Size::new(800, 600, 1.25).is_ok());
    }
}
