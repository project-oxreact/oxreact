// SPDX-License-Identifier: MIT
//! Integration tests for `oxreact replay` and `oxreact inspect --journal`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use oxreact_journal::{Asset, TapEvent, TapFrame, TapHeader, TapMedia, TapWriter, tap_flags};

fn oxreact_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_oxreact"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oxreact-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn frame(sequence: u64) -> TapFrame {
    TapFrame {
        document: 0,
        sequence,
        vsync_ns: sequence * 16_000_000,
        present_ns: sequence * 16_000_000 + 16_000_000,
        deadline_ns: sequence * 16_000_000 + 11_000_000,
        css: [640.0, 480.0],
        device: [1280, 960],
        scale: 2.0,
        epoch: 1,
        media: TapMedia::default(),
        scroll_frame: 0,
        scroll_tick: 0,
        scroll: Vec::new(),
        active_document: 0,
        window_active: true,
    }
}

/// A small complete recording: two assets, a batch of 3 records, two frames.
fn recording(path: &Path, end: bool) {
    let header = TapHeader::new(
        "0.6.0",
        "linux-x86_64",
        1_800_000_000,
        tap_flags::REMOTE_ASSETS,
    );
    let file = fs::File::create(path).unwrap();
    let mut writer = TapWriter::new(file, &header).unwrap();
    for (name, mime, bytes) in [
        (
            "/__oxreact/document.bin",
            "application/octet-stream",
            vec![1; 10],
        ),
        ("/app.css", "text/css; charset=utf-8", b"b{}".to_vec()),
    ] {
        writer
            .write(&TapEvent::Asset(Asset {
                path: name.into(),
                mime: mime.into(),
                bytes,
            }))
            .unwrap();
    }
    // A batch header: 3 records of 16 bytes, no strings, version 1.
    let mut batch = Vec::new();
    for word in [48_u32, 0, 0, 1] {
        batch.extend_from_slice(&word.to_le_bytes());
    }
    batch.extend_from_slice(&[0; 48]);
    writer
        .write(&TapEvent::Batch(oxreact_journal::TapBatch {
            document: 0,
            bytes: batch,
            staged: vec![(1, vec![0; 4])],
        }))
        .unwrap();
    writer.write(&TapEvent::Frame(frame(1))).unwrap();
    writer.write(&TapEvent::Frame(frame(2))).unwrap();
    if end {
        writer.finish(tap_flags::OTHER_WINDOWS).unwrap();
    } else {
        writer.flush().unwrap();
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(oxreact_bin()).args(args).output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn inspect_journal_summarizes_a_complete_recording() {
    let dir = scratch("inspect-journal");
    let tap = dir.join("session.oxjtap");
    recording(&tap, true);
    let output = run(&["inspect", "--journal", tap.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = stdout(&output);
    assert!(text.contains("oxreact 0.6.0 on linux-x86_64"), "{text}");
    assert!(text.contains("assets: 2 (13 bytes)"), "{text}");
    assert!(
        text.contains("batches: 1 (3 records, 64 bytes, 1 canvas blobs)"),
        "{text}"
    );
    assert!(
        text.contains("frames: 2 (first 640x480 CSS pixels at 2x, 1280x960 device pixels)"),
        "{text}"
    );
    assert!(
        text.contains("note: only the first window was recorded"),
        "{text}"
    );
    assert!(
        text.contains("note: assets loaded from the dev server are missing"),
        "{text}"
    );
    assert!(
        !text.contains("cut short") && !text.contains("no end marker"),
        "{text}"
    );

    let json = run(&["inspect", "--journal", tap.to_str().unwrap(), "--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(value["frames"], 2);
    assert_eq!(value["complete"], true);
    assert_eq!(value["assets"][1]["path"], "/app.css");
}

#[test]
fn inspect_journal_reports_a_recording_cut_short_with_what_came_before() {
    let dir = scratch("inspect-cut");
    let tap = dir.join("session.oxjtap");
    recording(&tap, true);
    let bytes = fs::read(&tap).unwrap();
    fs::write(&tap, &bytes[..bytes.len() - 30]).unwrap();
    let output = run(&["inspect", "--journal", tap.to_str().unwrap()]);
    assert!(output.status.success());
    let text = stdout(&output);
    assert!(text.contains("assets: 2"), "{text}");
    assert!(text.contains("cut short: journal tap ends early"), "{text}");
}

#[test]
fn inspect_journal_refuses_files_that_are_not_recordings() {
    let dir = scratch("inspect-bad");
    let other = dir.join("other.bin");
    fs::write(&other, b"definitely not a recording").unwrap();
    let output = run(&["inspect", "--journal", other.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not a journal tap file"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let newer = dir.join("newer.oxjtap");
    recording(&newer, true);
    let mut bytes = fs::read(&newer).unwrap();
    bytes[8..12].copy_from_slice(&99_u32.to_le_bytes());
    fs::write(&newer, bytes).unwrap();
    let output = run(&["inspect", "--journal", newer.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("format version 99 is not supported (this build reads version 1)"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A mock runtime that logs its arguments, prints a summary and, when asked,
/// writes `MOCKPNG` to `--replay-out`. It exits 1 when `fail` is set.
fn mock_runtime(dir: &Path, log: &Path, fail: bool) -> PathBuf {
    let script = dir.join("mock-runtime.mjs");
    fs::write(
        &script,
        format!(
            "import fs from \"node:fs\";\n\
             const args = process.argv.slice(2);\n\
             fs.writeFileSync({:?}, args.map((arg) => `${{arg}}\\n`).join(\"\"));\n\
             const out = args.indexOf(\"--replay-out\");\n\
             if (out >= 0) fs.writeFileSync(args[out + 1], \"MOCKPNG\");\n\
             console.log(\"journal 0.6.0 on test: 1 batches, 3 records, 2 frames\");\n\
             if ({fail}) {{ console.error(\"the recording is cut short\"); process.exit(1); }}\n",
            log.to_str().unwrap(),
        ),
    )
    .unwrap();
    if cfg!(windows) {
        let launcher = dir.join("mock-runtime.cmd");
        fs::write(&launcher, format!("@node \"{}\" %*\r\n", script.display())).unwrap();
        launcher
    } else {
        let launcher = dir.join("mock-runtime.sh");
        fs::write(
            &launcher,
            format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
        }
        launcher
    }
}

#[test]
fn replay_hands_the_recording_to_the_runtime_and_prints_its_summary() {
    let dir = scratch("replay-args");
    let tap = dir.join("session.oxjtap");
    recording(&tap, true);
    let log = dir.join("args.txt");
    let runtime = mock_runtime(&dir, &log, false);
    let png = dir.join("nested/last.png");
    let output = run(&[
        "replay",
        tap.to_str().unwrap(),
        "--out",
        png.to_str().unwrap(),
        "--gpu-adapter",
        "software",
        "--runtime",
        runtime.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = stdout(&output);
    assert!(
        text.contains("journal 0.6.0 on test: 1 batches, 3 records, 2 frames"),
        "{text}"
    );
    assert!(text.contains("wrote last frame"), "{text}");
    assert_eq!(fs::read(&png).unwrap(), b"MOCKPNG");
    let args: Vec<String> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(args[0], "--replay");
    assert!(args[1].ends_with("session.oxjtap"), "{args:?}");
    assert_eq!(args[2], "--replay-out");
    assert_eq!(&args[4..], ["--gpu-adapter", "software"]);
}

#[test]
fn replay_without_pixels_asks_the_runtime_for_no_gpu_work() {
    let dir = scratch("replay-nogpu");
    let tap = dir.join("session.oxjtap");
    recording(&tap, true);
    let log = dir.join("args.txt");
    let runtime = mock_runtime(&dir, &log, false);
    let output = run(&[
        "replay",
        tap.to_str().unwrap(),
        "--runtime",
        runtime.to_str().unwrap(),
    ]);
    assert!(output.status.success());
    let args = fs::read_to_string(&log).unwrap();
    assert!(
        !args.contains("--replay-out") && !args.contains("--replay-frames"),
        "{args}"
    );
}

#[test]
fn replay_prints_what_a_cut_recording_replayed_then_fails() {
    let dir = scratch("replay-cut");
    let tap = dir.join("session.oxjtap");
    recording(&tap, false);
    let runtime = mock_runtime(&dir, &dir.join("args.txt"), true);
    let output = run(&[
        "replay",
        tap.to_str().unwrap(),
        "--runtime",
        runtime.to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(stdout(&output).contains("2 frames"), "{}", stdout(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("the recording is cut short"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn replay_rejects_an_unknown_gpu_adapter_before_starting_the_runtime() {
    let dir = scratch("replay-adapter");
    let tap = dir.join("session.oxjtap");
    recording(&tap, true);
    let output = run(&["replay", tap.to_str().unwrap(), "--gpu-adapter", "quantum"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid --gpu-adapter"));
}

#[test]
fn dev_offers_record_journal_and_forced_layout() {
    let output = run(&["dev", "--help"]);
    assert!(stdout(&output).contains("--record-journal"));
    assert!(stdout(&output).contains("--forced-layout"));
    assert!(stdout(&output).contains("--debug-overlays"));
}
