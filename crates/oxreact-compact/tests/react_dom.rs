// SPDX-License-Identifier: MIT
//! Run the unchanged upstream Jest recording in one fresh compact document
//! per suite. The host services the same native input requests as the V8 lane.

use oxreact_assets::Pack;
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_compact::CompactDocument;
use oxreact_types::{NodeId, Point, pack::DOCUMENT_PATH};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

fn state(doc: &CompactDocument, expr: &str) -> Result<Value, String> {
    let text = doc.eval(&format!("JSON.stringify({expr})"))?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn interact(doc: &CompactDocument, request: &Value) -> Result<(), String> {
    let coordinate = |k: &str| {
        request[k]
            .as_f64()
            .map(|n| n as f32)
            .ok_or("missing coordinate")
    };
    let hit = |point: Point| {
        doc.frame()?;
        doc.bridge()
            .hit_test(point)
            .map(|id| id.unwrap_or(NodeId::NONE))
    };
    let pointer = |target: NodeId, kind: &str, point: Point| {
        let down = kind == "pointerdown";
        let message = json!({
        "id":request["id"], "target":target.raw(), "related":0, "type":kind,
        "cancelable":true, "fields":{
            "x":point.x,"y":point.y, "button":if kind=="pointermove" {-1}else{0},
            "buttons":u8::from(down),"pressure":if down {0.5}else{0.},
            "pointerId":1,"pointerType":"mouse","isPrimary":true,"samples":[],
            "boundaryUpdate":false
        }});
        doc.eval(&format!(
            "__oxreact.dispatchInput({{...{message},time:performance.now()}})"
        ))?;
        doc.pump()
    };
    let at = Point {
        x: coordinate("x")?,
        y: coordinate("y")?,
    };
    let target = hit(at)?;
    if target == NodeId::NONE {
        return Err("no pointer target".into());
    }
    match request["kind"].as_str() {
        Some("click") => {
            pointer(target, "pointerdown", at)?;
            pointer(target, "pointerup", at)
        }
        Some("mouseout") => {
            pointer(target, "pointermove", at)?;
            let out = Point {
                x: coordinate("outX")?,
                y: coordinate("outY")?,
            };
            pointer(hit(out)?, "pointermove", out)
        }
        _ => Err("unknown native input request".into()),
    }
}

fn run(pack: Arc<Pack>, source: &str, suite: &Value) -> Result<Value, String> {
    let d = CompactDocument::open(pack, 320, 240, 1.)?;
    d.frame()?;
    d.eval(source)?;
    d.eval(&format!("__reactLane.start({suite})"))?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut frame = Instant::now();
    loop {
        d.pump()?;
        let poll = state(&d, "__reactLane.poll()")?;
        if poll["done"] == true {
            break;
        }
        for req in poll["native"]
            .as_array()
            .ok_or("missing native request queue")?
        {
            let error = json!(interact(&d, req).err());
            d.eval(&format!("__reactLane.nativeDone({}, {error})", req["id"]))?;
        }
        if Instant::now() >= deadline {
            return Err("suite timed out".into());
        }
        if frame.elapsed() >= Duration::from_millis(16) {
            d.frame()?;
            frame = Instant::now();
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let result = state(&d, "__reactLane.results()")?;
    d.shutdown()?;
    Ok(result)
}

#[test]
#[ignore = "tests/react-dom/runtime/run.mjs --compact supplies a pinned upstream Jest recording"]
fn upstream_react_dom() {
    let dir = PathBuf::from(std::env::var_os("OXREACT_REACT_LANE_DIR").unwrap());
    let source = fs::read_to_string(dir.join("lane.js")).unwrap();
    let manifest: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let initial = compile_html_to_document_bin(
        "<!doctype html><html><head></head><body></body></html>",
        "/index.html",
    )
    .unwrap();
    let mut builder = PackBuilder::new();
    builder
        .add_entry(
            DOCUMENT_PATH,
            MimeSpec::from_mime("application/octet-stream"),
            initial.bytes,
        )
        .unwrap();
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let pack = Arc::new(Pack::open_file(file).unwrap());
    let mut suites = Vec::new();
    for suite in manifest["suites"].as_array().unwrap() {
        let mut result = run(pack.clone(), &source, suite)
            .unwrap_or_else(|e| json!({"error":e,"harnessErrors":[e]}));
        result["suite"] = suite["suite"].clone();
        eprintln!("{}: {}", suite["suite"], result["error"]);
        suites.push(result);
    }
    fs::write(
        dir.join("results.json"),
        serde_json::to_vec_pretty(&json!({
            "engine":oxreact_compact::bytecode::descriptor(),"suites":suites
        }))
        .unwrap(),
    )
    .unwrap();
}
