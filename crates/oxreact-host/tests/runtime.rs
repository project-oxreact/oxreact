// SPDX-License-Identifier: MIT

#[path = "support/timeout.rs"]
mod timeout;

use std::{io::Cursor, path::PathBuf, process::Command, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use oxreact_host::{GpuAdapter, ScreenshotRequest, render_headless};

fn pack() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime.oxpak")
}

fn request() -> ScreenshotRequest {
    ScreenshotRequest {
        input: pack(),
        width: 40,
        height: 30,
        dpr: 1.5,
        gpu_adapter: GpuAdapter::Auto,
        native: None,
        debug_overlays: Default::default(),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_drawn_menu_composes_and_hit_tests_each_window() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let backend = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "wayland"
    } else {
        "x11"
    };
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/linux-drawn-menu")
        .join(backend);
    let run = timeout::output(
        Command::new("node")
            .arg(pack().with_file_name("linux-drawn-menu-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack().with_file_name("runtime-menu.oxpak"))
            .arg(output),
        Duration::from_secs(60),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_menu_document_runs_from_the_host_build_pack() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let output = timeout::output(
        Command::new("node")
            .arg(pack().with_file_name("linux-menu-document-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(concat!(env!("OUT_DIR"), "/linux-menu.oxpak")),
        Duration::from_secs(55),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn rejects_an_invalid_viewport_before_initializing_vulkan() {
    let error = render_headless(ScreenshotRequest {
        dpr: f64::NAN,
        ..request()
    })
    .unwrap_err();
    assert_eq!(error.name, "ViewportError");
}

#[test]
fn rejects_a_non_pack_before_initializing_vulkan() {
    let error = render_headless(ScreenshotRequest {
        input: pack().with_file_name("runtime-pack").join("index.html"),
        ..request()
    })
    .unwrap_err();
    assert_eq!(error.name, "PackError");
}

fn png_pixels(png: &[u8], dimensions: [u32; 2]) -> Vec<[u8; 4]> {
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!([info.width, info.height], dimensions);
    assert_eq!(info.color_type, png::ColorType::Rgba);
    pixels[..info.buffer_size()].as_chunks::<4>().0.to_vec()
}

#[test]
fn screenshot_uses_the_packed_cascade_and_css_viewport_at_dpr() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let actual = render_headless(request()).unwrap();
    let pixels = png_pixels(&actual, [60, 45]);
    assert_eq!(pixels[22 * 60 + 30], [0x12, 0x34, 0x56, 255]);
    assert_eq!(pixels[3 * 60 + 5], [0xff, 0xc8, 0x00, 255]);
    assert_eq!(pixels[5 * 60 + 5], [0xa0, 0x00, 0x20, 255]);
    assert_eq!(pixels[33 * 60 + 6], [0x48, 0xc0, 0x20, 255]);
    assert!(pixels.as_chunks::<60>().0[5..24].iter().any(|row| {
        row[19..50]
            .iter()
            .any(|&[r, g, b, _]| r > 200 && g > 200 && b > 200)
    }));
    let actual = render_headless(ScreenshotRequest {
        width: 80,
        ..request()
    })
    .unwrap();
    assert_eq!(
        png_pixels(&actual, [120, 45])[22 * 120 + 60],
        [0x21, 0x52, 0x2a, 255]
    );
    let retina = render_headless(ScreenshotRequest {
        dpr: 2.0,
        ..request()
    })
    .unwrap();
    let retina_pixels = png_pixels(&retina, [80, 60]);
    assert_eq!(retina_pixels[30 * 80 + 40], [0x12, 0x34, 0x56, 255]);
    assert_eq!(retina_pixels[4 * 80 + 7], [0xff, 0xc8, 0x00, 255]);
}

#[test]
fn runtime_cli_validates_its_screenshot_flags() {
    let output = Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"))
        .args(["--screenshot"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--out"));
}

#[test]
fn packed_window_presents_a_frame_and_can_exit_cleanly() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let output = timeout::output(
        Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .env("OXREACT_STARTUP_PROFILE", "1")
            .arg(pack())
            .args([
                "--width",
                "100",
                "--height",
                "75",
                "--exit-after-first-frame",
            ]),
        Duration::from_secs(25),
    )
    .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("oxreact-runtime presented its first frame"),
        "{stderr}"
    );
    let initial_tick = stderr
        .find("oxreact-startup initial-frame-tick ")
        .expect(&stderr);
    let registration = stderr
        .find("oxreact-startup accessibility-adapter ")
        .expect(&stderr);
    assert!(registration < initial_tick, "{stderr}");
    let gpu_setup = stderr.find("oxreact-startup adapter ").expect(&stderr);
    assert!(initial_tick < gpu_setup, "{stderr}");
    if cfg!(target_os = "linux") {
        let surface = stderr
            .find("oxreact-startup instance-and-surface ")
            .expect(&stderr);
        assert!(initial_tick < surface, "{stderr}");
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn window_startup_failure_reports_the_gpu_error() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"));
    #[cfg(target_os = "linux")]
    command
        .env(
            "VK_ICD_FILENAMES",
            pack().with_file_name("missing-icd.json"),
        )
        .env_remove("VK_DRIVER_FILES");
    #[cfg(target_os = "macos")]
    command.args(["--gpu-adapter", "software"]);
    let output = timeout::output(
        command
            .arg(pack().with_file_name("runtime-canvas.oxpak"))
            .arg("--exit-after-first-frame"),
        Duration::from_secs(10),
    )
    .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("oxreact-runtime: GpuError:"), "{stderr}");
}

#[test]
fn wayland_presents_through_fifty_native_resizes() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1")
        || std::env::var("OXREACT_WAYLAND_RESIZE_TESTS").as_deref() != Ok("1")
    {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = timeout::output(
        Command::new("node")
            .arg(fixtures.join("resize-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack()),
        Duration::from_secs(45),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn labeled_commands_address_live_native_windows() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let pack = pack();
    let run = timeout::output(
        Command::new("node")
            .arg(pack.with_file_name("labeled-windows-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack),
        Duration::from_secs(35),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn windows_present_on_one_device_and_outlive_the_primary() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let pack = pack();
    let run = timeout::output(
        Command::new("node")
            .env("OXREACT_STARTUP_PROFILE", "1")
            .arg(pack.with_file_name("several-windows-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack),
        Duration::from_secs(40),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn a_large_visible_document_reaches_idle_after_late_commits() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let pack = pack();
    let output = timeout::output(
        Command::new("node")
            .arg(pack.with_file_name("window-idle-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack),
        Duration::from_secs(30),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[cfg(windows)]
fn windows_event_loop_wakes_the_renderer_during_an_unchanged_animation() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-idle-raf-{}.json",
        std::process::id()
    ));
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("idle-raf-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-control.oxpak"))
            .arg(&output),
        Duration::from_secs(35),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn the_frame_timeline_attributes_each_typed_key_to_a_presented_frame() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-typing-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("typing-timeline-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-control.oxpak"))
            .arg(&output),
        Duration::from_secs(45),
    )
    .unwrap();
    std::fs::remove_dir_all(output).unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn screenshot_commits_the_packed_scripts_and_first_animation_frame() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let actual = render_headless(ScreenshotRequest {
        input: pack().with_file_name("runtime-js.oxpak"),
        ..request()
    })
    .unwrap();
    assert_eq!(
        png_pixels(&actual, [60, 45])[22 * 60 + 30],
        [0x24, 0x68, 0xac, 255]
    );
}

#[test]
fn screenshot_reads_and_encodes_canvas_before_the_first_commit() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let actual = render_headless(ScreenshotRequest {
        input: pack().with_file_name("runtime-canvas.oxpak"),
        ..request()
    })
    .unwrap();
    assert_eq!(
        png_pixels(&actual, [60, 45])[22 * 60 + 30],
        [0x24, 0x68, 0xac, 255]
    );
}

fn canvas_readback_driver(mode: &str) {
    let pack = pack().with_file_name("runtime-canvas.oxpak");
    let output = timeout::output(
        Command::new("node")
            .arg(pack.with_file_name("canvas-readback-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack)
            .arg(mode),
        Duration::from_secs(35),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn headless_canvas_readback_runs_between_commits() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() == Ok("1") {
        canvas_readback_driver("headless");
    }
}

#[test]
fn headless_avif_create_image_bitmap_draws() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let pack = pack().with_file_name("runtime-avif.oxpak");
    let output = timeout::output(
        Command::new("node")
            .arg(pack.with_file_name("avif-canvas-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack),
        Duration::from_secs(35),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn windowed_canvas_readback_runs_between_commits() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() == Ok("1") {
        canvas_readback_driver("windowed");
    }
}

fn scrollbar_driver(script: &str) {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixture = pack().with_file_name("runtime-control.oxpak");
    let run = timeout::output(
        Command::new("node")
            .arg(fixture.with_file_name(script))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixture),
        Duration::from_secs(45),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn scrollbar_visibility_switch_selects_the_client_area() {
    scrollbar_driver("scrollbar-mode.mjs");
}

#[test]
fn frame_scrollbar_capture_and_wheel_chaining_use_the_presented_owner() {
    scrollbar_driver("frame-scroll-input.mjs");
}

#[test]
fn oxreact_driver_controls_the_real_runtime() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-control-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("control-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-control.oxpak"))
            .arg(&output),
        Duration::from_secs(55),
    )
    .unwrap();
    // On Windows the socket is a named pipe, not a file in the output dir.
    assert!(
        cfg!(windows) || !output.join("oxreact.sock").exists(),
        "test-control socket was not removed"
    );
    std::fs::remove_dir_all(output).unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn debugger_startup_wait_accepts_quit_before_the_first_frame() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixture = pack();
    let output = timeout::output(
        Command::new("node")
            .arg(fixture.with_file_name("inspector-shutdown-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixture),
        Duration::from_secs(25),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn developer_overlays_switch_through_test_control_and_leave_no_trace() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-overlays-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("overlays-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-control.oxpak"))
            .arg(&output),
        Duration::from_secs(55),
    )
    .unwrap();
    std::fs::remove_dir_all(output).unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

/// Needs a window system and the inspector: the overlays are cleared while
/// the document is paused, and the capture must not show them.
#[test]
fn clearing_the_overlays_while_paused_clears_them_from_a_capture() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("overlays-paused-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-control.oxpak")),
        Duration::from_secs(55),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn app_quit_stops_a_busy_document_before_render_teardown() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixture = pack();
    let fixtures = fixture.parent().unwrap();
    let output = timeout::output(
        Command::new("node")
            .arg(fixtures.join("shutdown-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-shutdown.oxpak")),
        Duration::from_secs(12),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn headless_ime_control_dispatches_composition_and_end_events() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-ime-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("ime-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-ime.oxpak"))
            .arg(&output),
        Duration::from_secs(55),
    )
    .unwrap();
    // On Windows the socket is a named pipe, not a file in the output dir.
    assert!(
        cfg!(windows) || !output.join("oxreact.sock").exists(),
        "test-control socket was not removed"
    );
    std::fs::remove_dir_all(output).unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn headless_fullscreen_requests_record_state_and_fire_change_events() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-fullscreen-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("fullscreen-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-fullscreen.oxpak"))
            .arg(&output),
        Duration::from_secs(55),
    )
    .unwrap();
    // On Windows the socket is a named pipe, not a file in the output dir.
    let socket_left_behind = cfg!(unix) && output.join("oxreact.sock").exists();
    std::fs::remove_dir_all(output).unwrap();
    assert!(!socket_left_behind, "test-control socket was not removed");
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn headless_menu_accelerators_run_unless_the_page_cancels_the_key() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-menu-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("menu-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-menu.oxpak"))
            .arg(&output),
        Duration::from_secs(55),
    )
    .unwrap();
    let socket_left_behind = cfg!(unix) && output.join("oxreact.sock").exists();
    std::fs::remove_dir_all(output).unwrap();
    assert!(!socket_left_behind, "test-control socket was not removed");
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(target_os = "macos")]
fn macos_window_shortcuts_respect_the_page_and_custom_menu() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("macos-shortcut-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-menu.oxpak")),
        Duration::from_secs(35),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
#[cfg(windows)]
fn minimizing_and_restoring_a_window_updates_document_visibility() {
    if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
        return;
    }
    let pack = pack();
    let run = timeout::output(
        Command::new("node")
            .arg(pack.with_file_name("windows-visibility-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack),
        Duration::from_secs(45),
    )
    .unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

fn run_blob_driver(mode: &str) {
    let fixtures = pack().parent().unwrap().to_owned();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-blob-{mode}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("blob-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-blob-test.oxpak"))
            .arg(&output)
            .arg(mode),
        Duration::from_secs(55),
    )
    .unwrap();
    // On Windows the socket is a named pipe, not a file in the output dir.
    assert!(
        cfg!(windows) || !output.join("oxreact.sock").exists(),
        "test-control socket was not removed"
    );
    std::fs::remove_dir_all(output).unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

fn run_host_service_driver() {
    let fixtures = pack().parent().unwrap().to_owned();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-host-service-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("host-service-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-host-service.oxpak"))
            .arg(&output),
        Duration::from_secs(55),
    )
    .unwrap();
    // On Windows the socket is a named pipe, not a file in the output dir.
    assert!(
        cfg!(windows) || !output.join("oxreact.sock").exists(),
        "test-control socket was not removed"
    );
    std::fs::remove_dir_all(output).unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn blob_images_load_with_their_intrinsic_size() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    run_blob_driver("load");
}

#[test]
fn host_requests_open_only_external_links() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    run_host_service_driver();
}

#[test]
fn test_control_clipboard_round_trips_text_and_pastes_png() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let png = clipboard_png();
    let output = timeout::output(
        Command::new("node")
            .arg(fixtures.join("clipboard-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-clipboard.oxpak"))
            .arg(STANDARD.encode(png)),
        Duration::from_secs(55),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn test_control_file_dialogs_open_save_and_cancel() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let output_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/oxreact-host-file-dialog-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&output_dir).unwrap();
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("file-dialog-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-file-dialog.oxpak"))
            .arg(fixtures.join("file-dialog/open-me.txt"))
            .arg(&output_dir),
        Duration::from_secs(55),
    )
    .unwrap();
    // On Windows the socket is a named pipe, not a file in the output dir.
    let socket_left_behind = cfg!(unix) && output_dir.join("oxreact.sock").exists();
    std::fs::remove_dir_all(&output_dir).unwrap();
    assert!(!socket_left_behind, "test-control socket was not removed");
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

fn clipboard_png() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&[0x12, 0x34, 0x56, 0xff, 0x65, 0x43, 0x21, 0xff])
        .unwrap();
    drop(writer);
    bytes
}

// Chromium 159 fires `error` for a new <img> whose src is a revoked blob URL,
// even when the same URL loaded earlier in the document.
#[test]
fn revoked_blob_urls_fail_to_load() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    run_blob_driver("revoke");
}

#[test]
fn gpu_backend_none_fails_with_diagnostic_report_without_hanging() {
    let out = std::env::temp_dir().join(format!("oxreact-gpu-none-{}.png", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let run = timeout::output(
        Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack())
            .arg("--screenshot")
            .arg("--out")
            .arg(&out)
            .env("OXREACT_GPU_BACKEND", "none"),
        Duration::from_secs(15),
    )
    .unwrap();
    assert!(!run.status.success(), "none backend must fail cleanly");
    assert!(
        !out.exists(),
        "no screenshot should be written on GPU failure"
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("all graphics backends disabled"),
        "expected structured GPU failure on stderr, got:\n{stderr}"
    );
    assert!(
        stderr.contains("Attempts:"),
        "expected attempts list on stderr, got:\n{stderr}"
    );
}

#[test]
fn invalid_gpu_backend_env_reports_configuration_error() {
    let out = std::env::temp_dir().join(format!("oxreact-gpu-bogus-{}.png", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let run = timeout::output(
        Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(pack())
            .arg("--screenshot")
            .arg("--out")
            .arg(&out)
            .env("OXREACT_GPU_BACKEND", "bogus"),
        Duration::from_secs(15),
    )
    .unwrap();
    assert!(!run.status.success(), "bogus backend override must fail");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("invalid GPU backend override"),
        "expected configuration error on stderr, got:\n{stderr}"
    );
    assert!(
        stderr.contains("Attempts:"),
        "expected full diagnostic report on stderr, got:\n{stderr}"
    );
}

/// Record a real headless session, then replay the file with the same binary.
/// The session is killed, as a crashed app would be, so the file has no End
/// event: replay must still play what was written and then say it was cut.
/// (A clean quit is the next test.)
#[test]
fn a_recorded_headless_session_replays_without_javascript() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("oxreact-host-record-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tap = dir.join("session.oxjtap");
    let socket = dir.join("control.sock");
    let mut session = Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"))
        .arg(pack().with_file_name("runtime-control.oxpak"))
        .arg("--headless")
        .arg("--test-control")
        .arg(&socket)
        .arg("--record-journal")
        .arg(&tap)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut replayed = None;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(200));
        if !tap.is_file() {
            continue;
        }
        let output = timeout::output(
            Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"))
                .arg("--replay")
                .arg(&tap),
            Duration::from_secs(30),
        )
        .unwrap();
        if String::from_utf8_lossy(&output.stdout).contains("frame 1:") {
            replayed = Some(output);
            break;
        }
    }
    let _ = session.kill();
    let stderr = {
        use std::io::Read;
        let mut text = String::new();
        let _ = session.stderr.take().unwrap().read_to_string(&mut text);
        text
    };
    let _ = session.wait();
    let output = replayed.unwrap_or_else(|| panic!("no frame was recorded\n{stderr}"));
    assert!(
        stderr.contains("recording the journal to") && stderr.contains("the app's text and assets"),
        "{stderr}"
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.starts_with("journal "), "{text}");
    assert!(text.contains("frame 1: "), "{text}");
    // The live file had no End event yet, so replay reports the cut.
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cut short"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session that ends in `app.quit` leaves a complete file: the writer is
/// finished before the process exits, so replay reaches the End event.
#[test]
fn a_recording_that_ends_in_a_clean_quit_is_complete() {
    if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let fixtures = pack().parent().unwrap().to_owned();
    let dir = std::env::temp_dir().join(format!("oxreact-host-quit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tap = dir.join("session.oxjtap");
    let run = timeout::output(
        Command::new("node")
            .arg(fixtures.join("record-quit-driver.mjs"))
            .arg(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg(fixtures.join("runtime-control.oxpak"))
            .arg(&tap),
        Duration::from_secs(90),
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn replay_refuses_a_file_that_is_not_a_recording() {
    let file = std::env::temp_dir().join(format!("oxreact-host-notatap-{}", std::process::id()));
    std::fs::write(&file, b"not a recording at all").unwrap();
    let output = timeout::output(
        Command::new(env!("CARGO_BIN_EXE_oxreact-runtime"))
            .arg("--replay")
            .arg(&file),
        Duration::from_secs(30),
    )
    .unwrap();
    let _ = std::fs::remove_file(&file);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a journal tap file"));
}
