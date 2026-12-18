// SPDX-License-Identifier: MIT

//! The react-dom runtime lane: React's own react-dom test cases that need
//! the document engine (html5ever fragment parsing, Stylo selector
//! matching) or native input, run in this realm on the real engine.
//! `tests/react-dom/runtime/run.mjs` records and bundles the cases, runs
//! this test with `OXREACT_REACT_LANE_DIR` set, and checks its results.

use std::path::PathBuf;

use oxreact_compositor::{Compositor, HitSnapshots};
use oxreact_types::{
    host::{Input, InputTask, Modifiers, PointerKind, PointerType},
    render::ResourceSeq,
};
use serde_json::{Value, json};

use super::domparser_tests::open_basic_pack;
use super::*;

/// The document URL of React's Jest environment (Jest's default testURL).
const JEST_URL: &str = "http://localhost/";

/// A suite stops after this long even if its tests keep the realm busy.
const SUITE_BUDGET: Duration = Duration::from_secs(300);
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

#[test]
#[ignore = "run by tests/react-dom/runtime/run.mjs, which supplies the recorded React suites"]
fn react_dom_runtime_lane() {
    let dir = PathBuf::from(
        std::env::var_os("OXREACT_REACT_LANE_DIR")
            .expect("OXREACT_REACT_LANE_DIR names the directory run.mjs prepares"),
    );
    let script = std::fs::read_to_string(dir.join("lane.js")).unwrap();
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
    let pack = open_basic_pack();
    let mut suites = Vec::new();
    for suite in manifest["suites"].as_array().unwrap() {
        eprintln!("[react-dom runtime lane] {}", suite["suite"]);
        suites.push(run_suite(&pack, &script, suite));
    }
    // The engine that ran the suites, so a comparison can check which
    // runtime it measured; the compact lane writes the same field.
    let engine = oxreact_js::engine_info();
    std::fs::write(
        dir.join("results.json"),
        serde_json::to_string_pretty(&json!({
            "engine": {
                "engine": engine.name,
                "version": engine.version,
                "contract": engine.contract,
            },
            "suites": suites,
        }))
        .unwrap(),
    )
    .unwrap();
}

struct Host<'pack> {
    runner: DocumentRunner<'pack>,
    compositor: Compositor,
    hits: Arc<HitSnapshots>,
    updates: mpsc::Receiver<oxreact_types::render::ResourceMessage>,
    resource_seq: ResourceSeq,
    origin: Instant,
    sequence: u64,
    last_frame: Instant,
    request: u32,
}

impl Host<'_> {
    fn eval(&mut self, script: &str) -> Value {
        let text = self.runner.eval(script).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// Commit a frame of the current document and adopt it, as the host's
    /// render thread does before it hit-tests input.
    fn frame(&mut self) {
        self.sequence += 1;
        let tick = tick(
            self.origin,
            self.sequence,
            self.origin.elapsed().as_millis() as u64,
        );
        self.runner.frame(tick).unwrap();
        if let Some(seq) = self.updates.try_iter().map(|update| update.seq).last() {
            self.resource_seq = seq;
        }
        // The host publishes hit geometry once a frame is presented.
        if self
            .compositor
            .adopt_latest(tick.viewport, self.resource_seq)
            .is_some()
        {
            self.compositor.mark_presented();
        }
        self.last_frame = Instant::now();
    }

    /// The input target at a point, `NodeId::NONE` where nothing is hit,
    /// as the host's input router decides it.
    fn hit(&mut self, x: f32, y: f32) -> Result<NodeId, String> {
        self.frame();
        let snapshot = self.hits.latest().ok_or("no frame was presented")?;
        Ok(oxreact_paint::hit_test(&snapshot, Point { x, y })
            .map_or(NodeId::NONE, |hit| hit.target))
    }

    fn pointer(&mut self, target: NodeId, kind: PointerKind, x: f32, y: f32) {
        self.request += 1;
        let pressed = kind == PointerKind::Down;
        let task = InputTask {
            document: oxreact_types::DocumentId::ROOT,
            request: self.request,
            target,
            related: NodeId::NONE,
            time: Instant::now(),
            modifiers: Modifiers::default(),
            input: Input::Pointer {
                kind,
                boundary_update: false,
                scrollbar: false,
                click_count: None,
                id: 1,
                device: PointerType::Mouse,
                primary: true,
                css: Point { x, y },
                pressure: if pressed { 0.5 } else { 0. },
                button: if matches!(kind, PointerKind::Down | PointerKind::Up) {
                    0
                } else {
                    -1
                },
                buttons: u16::from(pressed),
                samples: Box::new([]),
            },
        };
        self.runner.input(&task).unwrap();
    }

    /// The pointer input a user's click or exit from the node produces.
    fn native(&mut self, request: &Value) -> Result<(), String> {
        let at = |name: &str| request[name].as_f64().unwrap() as f32;
        let (x, y) = (at("x"), at("y"));
        let target = self.hit(x, y)?;
        if target == NodeId::NONE {
            return Err(format!("nothing to hit at ({x}, {y})"));
        }
        match request["kind"].as_str().unwrap() {
            "click" => {
                self.pointer(target, PointerKind::Down, x, y);
                self.pointer(target, PointerKind::Up, x, y);
            }
            "mouseout" => {
                self.pointer(target, PointerKind::Move, x, y);
                let (out_x, out_y) = (at("outX"), at("outY"));
                let outside = self.hit(out_x, out_y)?;
                self.pointer(outside, PointerKind::Move, out_x, out_y);
            }
            kind => return Err(format!("unknown interaction {kind}")),
        }
        Ok(())
    }
}

/// A document runner on the real engine, as `real_engine_runner` makes one,
/// at the URL Jest gives React's tests.
fn lane_runner(
    pack: &Arc<Pack>,
) -> (
    DocumentRunner<'_>,
    Arc<FrameMailbox>,
    mpsc::Receiver<oxreact_types::render::ResourceMessage>,
    Instant,
) {
    support::initialize_v8();
    let origin = Instant::now();
    let (resources, updates) = resource_channel();
    let mailbox = Arc::new(FrameMailbox::default());
    let engine =
        StaticDocument::from_pack(pack, JEST_URL.parse().unwrap(), resources.clone()).unwrap();
    let painter = Painter::new(mailbox.clone(), resources);
    let runner = DocumentRunner::new(
        DocumentOptions {
            url: JEST_URL.into(),
            ..options(origin, true)
        },
        pack.document_bytes().unwrap(),
        sources({
            let pack = pack.clone();
            move |path| {
                let asset = pack.entry(path)?;
                Some((asset.mime.into(), asset.bytes.to_vec()))
            }
        }),
        Box::new(engine),
        Box::new(painter),
        Instant::now,
    )
    .unwrap();
    (runner, mailbox, updates, origin)
}

fn run_suite(pack: &Arc<Pack>, script: &str, suite: &Value) -> Value {
    let (runner, mailbox, updates, origin) = lane_runner(pack);
    let hits = Arc::new(HitSnapshots::default());
    let mut host = Host {
        runner,
        compositor: Compositor::new(mailbox, Arc::clone(&hits)),
        hits,
        updates,
        resource_seq: ResourceSeq(0),
        origin,
        sequence: 0,
        last_frame: Instant::now(),
        request: 0,
    };
    host.frame();
    host.runner.eval(script).unwrap();
    host.eval(&format!("__reactLane.start({suite})"));
    let deadline = Instant::now() + SUITE_BUDGET;
    loop {
        host.runner.run_ready().unwrap();
        let state = host.eval("__reactLane.poll()");
        if state["done"].as_bool().unwrap() {
            break;
        }
        for request in state["native"].as_array().unwrap() {
            let outcome = host.native(request);
            let error = outcome.err().map_or(Value::Null, Value::String);
            host.eval(&format!(
                "__reactLane.nativeDone({}, {error})",
                request["id"]
            ));
        }
        if Instant::now() >= deadline {
            return json!({
                "suite": suite["suite"],
                "error": format!("the suite did not finish within {} s", SUITE_BUDGET.as_secs()),
            });
        }
        if host.last_frame.elapsed() >= FRAME_INTERVAL {
            host.frame();
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let mut results = host.eval("__reactLane.results()");
    results["suite"] = suite["suite"].clone();
    results
}
