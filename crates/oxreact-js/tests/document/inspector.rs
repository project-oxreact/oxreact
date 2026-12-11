// SPDX-License-Identifier: MIT

use super::*;
use oxreact_js::{
    DocumentShutdown,
    document::ChildDocumentServices,
    inspector::{InspectorServer, TargetKind},
};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    thread,
};

const MODULE: &str = r#"globalThis.firstRan = true;
globalThis.measured = function measured(n) {
  const local = n + 2;
  return local * 2;
};
globalThis.profileWork = function profileWork() {
  let count = 0;
  const end = Date.now() + 150;
  while (Date.now() < end) count++;
  return count;
};
globalThis.throwInApp = value => {
  if (value) throw value;
  const error = new Error("app failure");
  error.marker = 42;
  throw error;
};
//# sourceMappingURL=app.js.map"#;

const AUTHORED: &str = r#"export function measured(n: number): number {
  const local: number = n + 2;
  return local * 2;
}"#;

#[test]
fn debug_window_frames_and_worker_over_cdp() {
    support::initialize_v8();
    let server = InspectorServer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let (tasks, inbox) = mpsc::channel();
    let signal = tasks.clone();
    let target = server
        .registry()
        .register(
            TargetKind::Window,
            "Fixture".into(),
            URL.into(),
            move || {
                let _ = signal.send(DocumentTask::InspectorReady);
            },
        )
        .unwrap();
    let stop = DocumentShutdown::default();
    let shutdown = stop.clone();
    let wake = tasks.clone();
    let (finished, stopped) = mpsc::channel();
    let document = thread::spawn(move || {
        let pack = domparser_tests::open_basic_pack();
        let assets = pack.clone();
        let sources = sources(move |path| {
            let source = match path {
                "/assets/main.js" => MODULE.to_owned(),
                "/assets/app.js.map" => serde_json::json!({
                    "version": 3,
                    "sources": ["../src/math.ts"],
                    "names": [],
                    "mappings": ";AAAA;AACA;AACA;AACA"
                })
                .to_string(),
                "/src/math.ts" => AUTHORED.into(),
                "/worker.js" => r#"self.onmessage = event => {
                    if (event.data === "fail") throw new Error("worker failure");
                    debugger;
                    postMessage(42);
                };"#
                .into(),
                _ => {
                    let entry = assets.entry(path)?;
                    return Some((entry.mime.into(), entry.bytes.to_vec()));
                }
            };
            Some(("text/javascript".into(), source.into_bytes()))
        })
        .with_shutdown(shutdown)
        .with_forced_layout_detection()
        .with_inspector(target, true);
        let trace = Trace::default();
        let packed = pack.document_bytes().unwrap();
        let (resources, _updates) = resource_channel();
        let engine =
            StaticDocument::from_pack(&pack, URL.parse().unwrap(), resources.clone()).unwrap();
        let mut runner = DocumentRunner::new_with_frame_factory(
            options(Instant::now(), true),
            packed,
            sources,
            Box::new(engine),
            Box::new(Paint(trace.clone())),
            Instant::now,
            Default::default(),
            Some(Box::new(|root, quirks, base| {
                Ok(ChildDocumentServices {
                    canvas: None,
                    engine: Box::new(
                        StaticDocument::blank(&pack, root, quirks, base.clone(), resources.clone())
                            .unwrap(),
                    ),
                    painter: Box::new(Paint(trace.clone())),
                })
            })),
        )
        .unwrap();
        runner.set_network_wakeup(wake);
        runner.run(inbox, |_| {}).unwrap();
        finished.send(()).unwrap();
    });
    let mut client = Command::new("node")
        .arg(key("crates/oxreact-js/tests/fixtures/inspector.mjs"))
        .arg(format!("http://{}", server.local_addr()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _deadline = timeout::Deadline::start(&client, Duration::from_secs(35));
    let output = BufReader::new(client.stdout.take().unwrap());
    let mut closed_while_paused = false;
    for line in output.lines().map_while(Result::ok) {
        if line == "close paused window" {
            stop.close();
            let _ = tasks.send(DocumentTask::Shutdown);
            closed_while_paused = true;
        }
    }
    stop.close();
    let _ = tasks.send(DocumentTask::Shutdown);
    let status = client.wait().unwrap();
    stopped.recv_timeout(Duration::from_secs(10)).unwrap();
    document.join().unwrap();
    assert!(status.success() && closed_while_paused, "{status}");
}

#[test]
fn close_before_debugger_attaches_releases_initial_wait() {
    support::initialize_v8();
    let service = InspectorServer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let (paused, state) = mpsc::channel();
    let target = service
        .registry()
        .register(TargetKind::Window, "waiting".into(), URL.into(), || {})
        .unwrap()
        .with_pause_listener(move |value| {
            let _ = paused.send(value);
        });
    let stop = DocumentShutdown::default();
    let shutdown = stop.clone();
    let (done, closed) = mpsc::channel();
    let document = thread::spawn(move || {
        let result = DocumentRunner::new(
            options(Instant::now(), false),
            &fixture(&[]),
            sources(|_| None)
                .with_shutdown(shutdown)
                .with_inspector(target, true),
            Box::new(Engine::new(Trace::default())),
            Box::new(Paint(Trace::default())),
            Instant::now,
        );
        done.send(matches!(result, Err(DocumentError::Closed)))
            .unwrap();
    });
    assert!(state.recv_timeout(Duration::from_secs(10)).unwrap());
    stop.close();
    assert!(!state.recv_timeout(Duration::from_secs(10)).unwrap());
    assert!(closed.recv_timeout(Duration::from_secs(10)).unwrap());
    document.join().unwrap();
}
