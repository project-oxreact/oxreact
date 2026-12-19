// SPDX-License-Identifier: MIT
//! Run with an outer timeout, a private desktop and --ignored --test-threads=1.
//! These cases exercise the executable's inherited pipes without a JS driver.
#![cfg(feature = "developer-tools")]

use base64::{Engine, engine::general_purpose::STANDARD};
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_types::pack::DOCUMENT_PATH;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn runtime(dir: &Path, headless: bool, broken: bool) -> Command {
    let mut pack = PackBuilder::new();
    let html = "<!doctype html><style>body{margin:0}button{width:120px;height:80px}</style><button>Tap</button>";
    let document = compile_html_to_document_bin(html, "/index.html").unwrap();
    pack.add_entry(
        DOCUMENT_PATH,
        MimeSpec::from_mime("application/octet-stream"),
        if broken { vec![0] } else { document.bytes },
    )
    .unwrap();
    fs::write(dir.join("test.oxpak"), pack.build_v2().unwrap()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxreact-compact"));
    command
        .current_dir(dir)
        .env("XDG_DATA_HOME", dir)
        .env("OXREACT_FRAME_TIMELINE", dir.join("frames.json"))
        .env("OXREACT_FRAME_TIMELINE_HZ", "60")
        .args([
            "--pack",
            "test.oxpak",
            "--test-control",
            "-",
            "--width",
            "400",
            "--height",
            "300",
            "--dpr",
            "1.5",
        ]);
    if headless {
        command.arg("--headless");
    }
    if let Some(adapter) = std::env::var_os("OXREACT_GPU_ADAPTER") {
        command.arg("--gpu-adapter").arg(adapter);
    }
    command
}

fn launch(mut command: Command, input: &[u8], eof: bool) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    pipe.write_all(input).unwrap();
    // In the quit and fatal cases the runtime must exit even if the parent
    // still owns its write end. wait_with_output would close attached stdin.
    if eof {
        drop(pipe);
    }
    child.wait_with_output().unwrap()
}

fn exercise(headless: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut requests = Vec::new();
    for (id, (method, params)) in [
        ("frame.waitIdle", json!({"frames":1})),
        (
            "dom.eval",
            json!({"script": r#"(() => {
            window.inputs = [];
            const b = document.querySelector('button');
            b.addEventListener('click', e => inputs.push([e.type, e.isTrusted]));
            addEventListener('keydown', e => inputs.push([e.key, e.isTrusted]));
            addEventListener('wheel', e => inputs.push([e.deltaY, e.isTrusted]));
            return [innerWidth, innerHeight, devicePixelRatio];
        })()"#}),
        ),
        ("input.key", json!({"kind":"bad"})),
        (
            "input.pointer",
            json!({"kind":"down","x":20,"y":20,"button":0,"buttons":1}),
        ),
        (
            "input.pointer",
            json!({"kind":"up","x":20,"y":20,"button":0,"buttons":0}),
        ),
        (
            "input.key",
            json!({"kind":"down","key":"private-key","code":"KeyP"}),
        ),
        ("input.wheel", json!({"x":20,"y":20,"dx":0,"dy":38})),
        ("frame.nextPresented", Value::Null),
        ("dom.eval", json!({"script":"inputs"})),
        ("memory.sample", Value::Null),
        ("frame.screenshot", Value::Null),
        ("app.quit", Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        writeln!(
            requests,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    }
    let output = launch(runtime(dir.path(), headless, false), &requests, false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut replies = Vec::new();
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        let reply: Value = serde_json::from_str(line).unwrap();
        assert_eq!(reply["id"], replies.len());
        if replies.len() == 2 {
            assert_eq!(reply["error"]["code"], -32000);
        } else {
            assert!(reply.get("result").is_some(), "{reply}");
        }
        replies.push(reply["result"].clone());
    }
    assert_eq!(replies.len(), 12);
    let viewport = &replies[1]["value"];
    assert_eq!(viewport[2], 1.5);
    assert!(
        replies[7]["presentedAtMs"].as_f64().unwrap()
            > replies[0]["presentedAtMs"].as_f64().unwrap()
    );
    assert_eq!(
        replies[8]["value"],
        json!([["click", true], ["private-key", true], [38, true]])
    );
    assert_eq!(replies[9]["engine"]["kind"], "quickjs-ng");
    assert!(replies[9]["gpu"]["adapter"].is_string());
    let png = STANDARD
        .decode(replies[10]["pngBase64"].as_str().unwrap())
        .unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    for (i, offset) in [16, 20].into_iter().enumerate() {
        let pixels = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap());
        assert_eq!(pixels, (viewport[i].as_f64().unwrap() * 1.5).round() as u32);
    }
    assert_eq!(replies[11], Value::Null);
    let path = dir.path().join("frames.json");
    if headless {
        assert!(!path.exists());
        return;
    }
    let text = fs::read_to_string(path).unwrap();
    assert!(!text.contains("private-key"));
    let recording: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(recording["dropped"], 0);
    assert_eq!(recording["adapter"], replies[9]["gpu"]["adapter"]);
    let frames = recording["frames"].as_array().unwrap();
    let presented = frames
        .iter()
        .find(|f| f["frameId"] == replies[7]["frameId"] && f["submitNs"].is_number())
        .unwrap();
    assert_eq!(presented["commitSequence"], replies[7]["commitSequence"]);
    assert_eq!(
        presented["submitNs"].as_u64().unwrap(),
        (replies[7]["presentedAtMs"].as_f64().unwrap() * 1e6).round() as u64
    );
    let inputs = recording["inputs"].as_array().unwrap();
    for kind in ["pointerdown", "pointerup", "keydown", "wheel"] {
        let input = inputs.iter().find(|e| e["kind"] == kind).unwrap();
        let received = input["receivedNs"].as_u64().unwrap();
        let dispatched = input["dispatchedNs"].as_u64().unwrap();
        assert!(received <= dispatched);
        assert!(frames.iter().any(
            |f| f["commitSequence"].as_u64() > input["afterTick"].as_u64()
                && f["submitNs"].as_u64() >= Some(dispatched)
        ));
        if kind == "wheel" {
            assert_eq!(recording["wheelNs"], json!([received]));
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn inherited_headless_control() {
    exercise(true);
}

#[test]
#[ignore = "requires a private desktop and GPU adapter"]
fn inherited_window_control() {
    exercise(false);
}

#[test]
#[ignore = "requires a private desktop and GPU adapter"]
fn window_eof_and_errors_terminate_the_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let output = launch(runtime(dir.path(), false, false), b"", true);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let output = launch(runtime(dir.path(), false, false), b"{", true);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("truncated or oversized request"));

    let dir = tempfile::tempdir().unwrap();
    let output = launch(runtime(dir.path(), false, true), b"", false);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(dir.path().join("frames.json").exists());
}
