// SPDX-License-Identifier: MIT
//! The native oxreact runtime and its offscreen screenshot entry point.

mod canvas;
mod clock;
mod control;
mod crash;
mod crash_monitor;
mod crash_signal;
mod document;
mod drop;
mod drop_cursor;
#[cfg(target_os = "linux")]
mod drop_wayland;
pub mod error_dialog;
mod fullscreen;
mod headless;
mod icon;
mod idle_trim;
mod ime;
mod input;
mod inspector;
mod journal_tap;
mod memory;
mod menu;
mod native;
mod overlay_control;
mod pipeline;
mod replay;
mod runtime;
mod scrollbar_input;
mod scrollbars;
mod services;
mod shell;
mod timeline;
mod updater;
mod wheel;
mod window;
mod window_state;

pub use headless::{run_headless_control, run_headless_control_recorded};
pub use replay::{
    ReplayFrameLine, ReplayFrames, ReplayOutput, ReplayRequest, ReplaySummary, replay_journal,
};
pub use runtime::{runtime_main, runtime_main_with};
pub use window::{WindowRequest, run_window};

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
    thread,
    time::Instant,
};

pub use oxreact_gpu::AdapterPreference as GpuAdapter;
use oxreact_gpu::StaticRenderer;
use oxreact_js::{
    DocumentShutdown,
    document::{DocumentTask, InitialViewport},
};
pub use oxreact_types::host::HostError;
use oxreact_types::{
    Size,
    render::{FrameTick, Viewport},
};
use services::{ClipboardMode, FileDialogMode, FileDialogQueue, MemoryClipboard};

pub type Png = Vec<u8>;

static EXIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// The exit code a page or module asked for with `exit(code)`.
pub fn requested_exit_code() -> i32 {
    EXIT_CODE.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn request_exit_code(code: i32) {
    EXIT_CODE.store(code, std::sync::atomic::Ordering::Release);
}

/// Start this executable again with the same arguments; the caller exits.
///
/// On Linux AppImage installs, launches `$APPIMAGE` with the AppImage runtime
/// environment cleared so an updated image mounts fresh. On macOS app bundles,
/// launches the bundle through `/usr/bin/open -n` (falling back to the binary).
pub(crate) fn relaunch() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(target_os = "linux")]
    if let Some(appimage) = std::env::var_os("APPIMAGE")
        && !appimage.is_empty()
    {
        let path = PathBuf::from(&appimage);
        if path.is_absolute() && path.is_file() {
            let mut cmd = std::process::Command::new(path);
            cmd.args(&args);
            for var in ["APPIMAGE", "APPDIR", "OWD", "ARGV0"] {
                cmd.env_remove(var);
            }
            return cmd.spawn().map(drop);
        }
    }
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    let exe = replaced_exe_path(exe);
    #[cfg(target_os = "macos")]
    if let Ok(bundle) = oxreact_updater::resolve_macos_bundle(&exe) {
        let mut cmd = std::process::Command::new("/usr/bin/open");
        cmd.arg("-n").arg(&bundle);
        if !args.is_empty() {
            cmd.arg("--args").args(&args);
        }
        if cmd.spawn().is_ok() {
            return Ok(());
        }
    }
    std::process::Command::new(exe)
        .args(&args)
        .spawn()
        .map(drop)
}

/// Linux reports the running executable of a process whose file was replaced
/// (as an update does) as `<path> (deleted)`, which no longer exists. The
/// replacement is at `<path>`, so relaunching starts the new version.
#[cfg(target_os = "linux")]
fn replaced_exe_path(exe: PathBuf) -> PathBuf {
    if !exe.exists()
        && let Some(original) = exe
            .to_str()
            .and_then(|path| path.strip_suffix(" (deleted)"))
    {
        let original = PathBuf::from(original);
        if original.exists() {
            return original;
        }
    }
    exe
}

/// Initialize the runtime's process-relative monotonic clock at entry.
pub fn process_start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

#[derive(Clone, Debug)]
pub struct ScreenshotRequest {
    /// A standalone .oxpak or an executable with a pack trailer.
    pub input: PathBuf,
    /// The CSS viewport size, in CSS pixels.
    pub width: u32,
    pub height: u32,
    pub dpr: f64,
    pub gpu_adapter: GpuAdapter,
    /// An app runtime's native modules. Headless test-control runs start
    /// them; a single-frame screenshot does not.
    pub native: Option<Arc<dyn oxreact_types::native::NativeDispatcher>>,
    /// The developer overlays to draw.
    pub debug_overlays: oxreact_types::render::DebugOverlays,
}

/// Run the packed document's initial frame without a window system.
pub fn render_headless(request: ScreenshotRequest) -> Result<Png, HostError> {
    let viewport = screenshot_viewport(&request)?;
    let tick = static_tick(viewport);
    let pack = Arc::new(document::open_pack(&request.input)?);
    document::initialize_v8();
    let shutdown = DocumentShutdown::default();
    let (document, mut render, _) = pipeline::connect_with(
        pipeline::StartupReplay::Disabled,
        Arc::new(oxreact_types::render::DebugOverlayState::new(
            request.debug_overlays,
        )),
    );
    let (send, readbacks) = mpsc::channel();
    let document = document.with_canvas(move |request| send.send(request).is_ok());
    let mut renderer = pollster::block_on(StaticRenderer::headless_on(request.gpu_adapter))
        .map_err(|error| failure("GpuError", error))?;
    let media = document::desktop_media(None);
    thread::scope(|scope| {
        let document = thread::Builder::new()
            .name("oxreact-document".into())
            .spawn_scoped(scope, move || {
                let (host_tasks, _host_replies) = mpsc::channel();
                let (task_sender, _tasks) = mpsc::channel();
                let document_shutdown = shutdown.clone();
                let host_service = services::HostService::start(
                    host_tasks,
                    ClipboardMode::Memory(MemoryClipboard::default()),
                    FileDialogMode::Queued(FileDialogQueue::default()),
                    services::FullscreenMode::Recorded(Default::default()),
                    crate::native::RecordedWindow::default().sink(),
                )?;
                let result = (|| {
                    let mut runner = document::runner(
                        &pack,
                        document.painter,
                        document::DocumentChannels {
                            document: None,
                            resources: document.resources,
                            host_requests: host_service.sender(),
                            canvas: document.canvas,
                            native: None,
                            updater: false,
                            tap: None,
                            inspector: None,
                            forced_layout: false,
                        },
                        InitialViewport { tick, media },
                        false,
                        document::DocumentControl {
                            shutdown: document_shutdown.clone(),
                            frame_demand: Default::default(),
                        },
                        move || tick.vsync,
                    )?;
                    runner.set_network_wakeup(task_sender.clone());
                    runner
                        .frame(tick)
                        .map(|_| ())
                        .map_err(|error| failure("DocumentError", error))
                })();
                document_shutdown.close();
                let _ = task_sender.send(DocumentTask::Shutdown);
                result
            })
            .map_err(|error| failure("ThreadError", error))?;
        for request in readbacks {
            render.read_canvas(&mut renderer, request);
        }
        document::join_scoped_document_thread(document)?
    })?;

    let latched = render
        .adopt(&mut renderer, tick, false)?
        .ok_or_else(|| failure("PaintError", "the static document did not commit a frame"))?;
    let rgba = renderer
        .render_rgba(latched.frame)
        .map_err(|error| failure("GpuError", error))?;
    encode_png(viewport.device, &rgba)
}

fn static_tick(viewport: Viewport) -> FrameTick {
    let now = Instant::now();
    let present_at = now + std::time::Duration::from_millis(16);
    FrameTick {
        sequence: viewport.epoch,
        vsync: now,
        present_at,
        commit_deadline: present_at,
        viewport,
    }
}

fn screenshot_viewport(request: &ScreenshotRequest) -> Result<Viewport, HostError> {
    let css = Size {
        width: request.width as f32,
        height: request.height as f32,
    };
    let device =
        [request.width, request.height].map(|side| (f64::from(side) * request.dpr).round());
    if !request.dpr.is_finite()
        || request.dpr <= 0.0
        || device
            .iter()
            .any(|&side| side < 1.0 || side > f64::from(u32::MAX))
    {
        return Err(failure(
            "ViewportError",
            "width, height and DPR must produce a positive physical extent",
        ));
    }
    Ok(Viewport {
        css,
        device: device.map(|side| side as u32),
        scale: request.dpr,
        epoch: 1,
    })
}

fn encode_png([width, height]: [u32; 2], rgba: &[u8]) -> Result<Png, HostError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder
        .write_header()
        .map_err(|error| failure("PngError", error))?;
    writer
        .write_image_data(rgba)
        .map_err(|error| failure("PngError", error))?;
    writer
        .finish()
        .map_err(|error| failure("PngError", error))?;
    Ok(bytes)
}

fn failure(name: &str, detail: impl std::fmt::Display) -> HostError {
    HostError {
        name: name.into(),
        message: detail.to_string(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod relaunch_tests {
    use super::replaced_exe_path;

    #[test]
    fn a_replaced_executable_relaunches_from_its_original_path() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        let reported = dir.path().join("app (deleted)");
        // The update swapped a new file in at the original path.
        std::fs::write(&app, b"new").unwrap();
        assert_eq!(replaced_exe_path(reported.clone()), app);
        // An executable that still exists, even with that suffix in its name,
        // is used as it is.
        std::fs::write(&reported, b"odd name").unwrap();
        assert_eq!(replaced_exe_path(reported.clone()), reported);
        // With nothing at the original path either, the path is left alone
        // so the launch error names what is missing.
        let gone = dir.path().join("gone (deleted)");
        assert_eq!(replaced_exe_path(gone.clone()), gone);
    }
}
