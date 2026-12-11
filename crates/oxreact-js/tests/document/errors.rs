// SPDX-License-Identifier: MIT

//! Uncaught script failures: what the page's `error` listeners see and what a
//! registered observer is told, for each way a failure can arise.

use std::collections::HashMap;
use std::sync::Mutex;

use oxreact_js::{ErrorRealm, ScriptError, ScriptErrorKind, ScriptErrorObserver};

use super::*;
use oxreact_js::document::ChildDocumentServices;

type Seen = (ScriptErrorKind, ErrorRealm, String, u32, bool, bool);

#[derive(Default)]
struct Recorder(Mutex<Vec<Seen>>);

impl ScriptErrorObserver for Recorder {
    fn reported<'s>(&self, _: &mut v8::PinScope<'s, '_>, error: &ScriptError<'_, 's>) {
        self.0.lock().unwrap().push((
            error.kind,
            error.realm,
            error.text.to_owned(),
            error.line,
            error.default_prevented,
            error.value.is_native_error(),
        ));
    }
}

impl Recorder {
    fn texts(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|seen| seen.2.clone())
            .collect()
    }
}

fn runner(
    source: ScriptSources,
    recorder: &Arc<Recorder>,
) -> (DocumentRunner<'static>, Instant, Rc<Cell<Instant>>) {
    support::initialize_v8();
    source.add_script_error_observer(recorder.clone());
    let origin = Instant::now();
    let clock = Rc::new(Cell::new(origin));
    let now = clock.clone();
    let trace = Trace::default();
    let runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        source,
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        move || now.get(),
    )
    .unwrap();
    (runner, origin, clock)
}

#[test]
fn every_failure_in_a_batch_is_reported_with_its_error_and_location() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, origin, clock) = runner(sources(|_| None), &recorder);
    clock.set(origin + Duration::from_millis(16));
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            r#"globalThis.log = [];
            addEventListener("error", e => log.push([
              e.message, e.error instanceof Error, e.lineno > 0, e.colno > 0, e.filename !== "",
            ]));
            setTimeout(() => { throw new Error("first timer"); }, 0);
            setTimeout(() => { throw new Error("second timer"); }, 0);
            queueMicrotask(() => { throw new Error("microtask"); });
            document.body.addEventListener("click", () => { throw new Error("listener"); });
            document.body.click();
            reportError(new Error("explicit"));"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    clock.set(origin + Duration::from_millis(32));
    runner
        .eval(r#"requestAnimationFrame(() => { throw new Error("frame"); }); 0"#)
        .unwrap();
    runner.frame(tick(origin, 2, 32)).unwrap();
    runner.run_ready().unwrap();

    let page: Vec<(String, bool, bool, bool, bool)> =
        serde_json::from_str(&runner.eval("log").unwrap()).unwrap();
    let mut messages: Vec<_> = page.iter().map(|event| event.0.as_str()).collect();
    messages.sort_unstable();
    assert_eq!(
        messages,
        [
            "Uncaught Error: explicit",
            "Uncaught Error: first timer",
            "Uncaught Error: frame",
            "Uncaught Error: listener",
            "Uncaught Error: microtask",
            "Uncaught Error: second timer",
        ]
    );
    for event in &page {
        assert!(event.1, "{event:?}: event.error is the Error");
        assert!(event.2 && event.3 && event.4, "{event:?}: has a location");
    }
    let mut observed = recorder.texts();
    observed.sort_unstable();
    assert_eq!(observed, messages);
    for (kind, realm, _, line, prevented, native_error) in recorder.0.lock().unwrap().iter() {
        assert_eq!(
            (*kind, *realm, *prevented, *native_error),
            (ScriptErrorKind::Uncaught, ErrorRealm::Window, false, true)
        );
        assert!(*line > 0);
    }
}

#[test]
fn a_listener_that_cancels_the_event_is_visible_to_observers() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            r#"addEventListener("error", e => e.preventDefault());
            setTimeout(() => { throw "a string"; }, 0); 0"#,
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while recorder.0.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the timer never fired");
        runner.run_ready().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let seen = recorder.0.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].2, "Uncaught a string");
    assert!(seen[0].4, "default_prevented");
    assert!(!seen[0].5, "a thrown string is not an Error");
}

#[test]
fn a_worker_failure_reaches_the_observer_of_its_document() {
    let recorder = Arc::new(Recorder::default());
    let files: HashMap<String, (String, Vec<u8>)> = HashMap::from([(
        "/w.js".to_owned(),
        (
            "text/javascript".to_owned(),
            b"setTimeout(() => { throw new Error('in worker'); }, 0);".to_vec(),
        ),
    )]);
    let (mut runner, ..) = runner(sources(move |path| files.get(path).cloned()), &recorder);
    runner
        .eval(r#"globalThis.log = []; const w = new Worker("/w.js"); w.onerror = e => log.push(e.message); 0"#)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while recorder.0.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the worker error never arrived");
        std::thread::sleep(Duration::from_millis(5));
        runner.run_ready().unwrap();
    }
    let seen = recorder.0.lock().unwrap();
    assert_eq!(seen[0].1, ErrorRealm::Worker);
    assert_eq!(seen[0].2, "Uncaught Error: in worker");
}

#[test]
fn unhandled_rejections_fire_events_and_reach_observers() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            r#"globalThis.log = [];
            addEventListener("unhandledrejection", e => {
              log.push(["unhandled", e.type, e.cancelable, e.isTrusted, e.reason instanceof Error ? e.reason.message : e.reason,
                        e.promise instanceof Promise, e instanceof PromiseRejectionEvent]);
              if (e.reason === "cancel me") e.preventDefault();
            });
            addEventListener("rejectionhandled", e => log.push(["handled", e.cancelable, e.reason]));
            globalThis.late = Promise.reject("late");
            Promise.reject(new Error("plain"));
            Promise.reject("cancel me");
            const early = Promise.reject("early"); early.catch(() => {});
            (async () => { throw new TypeError("async"); })();
            0"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    runner.eval("late.catch(() => {}); 0").unwrap();
    runner.run_ready().unwrap();

    let log: Vec<serde_json::Value> = serde_json::from_str(&runner.eval("log").unwrap()).unwrap();
    let mut unhandled: Vec<String> = log
        .iter()
        .filter(|entry| entry[0] == "unhandled")
        .map(|entry| entry[4].as_str().unwrap().to_owned())
        .collect();
    unhandled.sort_unstable();
    assert_eq!(unhandled, ["async", "cancel me", "late", "plain"]);
    for entry in log.iter().filter(|entry| entry[0] == "unhandled") {
        assert_eq!(entry[1], "unhandledrejection");
        assert_eq!(entry[2], true, "cancelable");
        assert_eq!(entry[3], true, "isTrusted");
        assert_eq!(entry[5], true);
        assert_eq!(entry[6], true);
    }
    assert_eq!(
        log.iter()
            .filter(|entry| entry[0] == "handled")
            .collect::<Vec<_>>(),
        [&serde_json::json!(["handled", false, "late"])]
    );
    let seen = recorder.0.lock().unwrap();
    let mut texts: Vec<_> = seen
        .iter()
        .map(|seen| (seen.0, seen.2.as_str(), seen.4))
        .collect();
    texts.sort_unstable_by_key(|seen| seen.1);
    let kind = ScriptErrorKind::UnhandledRejection;
    assert_eq!(
        texts,
        [
            (kind, "Uncaught (in promise) Error: plain", false),
            (kind, "Uncaught (in promise) TypeError: async", false),
            (kind, "Uncaught (in promise) cancel me", true),
            (kind, "Uncaught (in promise) late", false),
        ]
    );
}

#[test]
fn a_rejection_handled_in_the_same_turn_is_not_reported() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            r#"globalThis.fired = 0;
            addEventListener("unhandledrejection", () => fired++);
            const p = Promise.reject(new Error("x"));
            queueMicrotask(() => p.catch(() => {}));
            0"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("fired").unwrap(), "0");
    assert!(recorder.texts().is_empty());
}

#[test]
fn a_worker_reports_unhandled_rejections() {
    let recorder = Arc::new(Recorder::default());
    let files: HashMap<String, (String, Vec<u8>)> = HashMap::from([(
        "/w.js".to_owned(),
        (
            "text/javascript".to_owned(),
            br#"addEventListener("unhandledrejection", e => { e.preventDefault(); postMessage(e.reason); });
                Promise.reject("in worker");"#
                .to_vec(),
        ),
    )]);
    let (mut runner, ..) = runner(sources(move |path| files.get(path).cloned()), &recorder);
    runner
        .eval(r#"globalThis.log = []; new Worker("/w.js").onmessage = e => log.push(e.data); 0"#)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while runner.eval("log.length").unwrap() == "0" {
        assert!(Instant::now() < deadline, "the worker never reported");
        std::thread::sleep(Duration::from_millis(5));
        runner.run_ready().unwrap();
    }
    assert_eq!(runner.eval("log[0]").unwrap(), r#""in worker""#);
    let seen = recorder.0.lock().unwrap();
    assert_eq!(
        (seen[0].0, seen[0].1, seen[0].2.as_str(), seen[0].4),
        (
            ScriptErrorKind::UnhandledRejection,
            ErrorRealm::Worker,
            "Uncaught (in promise) in worker",
            true
        )
    );
}

#[test]
fn an_iframe_error_reaches_the_observers_of_its_window() {
    support::initialize_v8();
    let recorder = Arc::new(Recorder::default());
    let pack = domparser_tests::open_basic_pack();
    let (resources, _updates) = resource_channel();
    let painter = || Box::new(Paint(Trace::default()));
    let script = r#"
        const f = document.createElement('iframe');
        f.srcdoc = '<script>setTimeout(() => { throw new Error("in frame") }, 0); Promise.reject(new Error("frame reject"))</script>';
        document.body.append(f);
    "#;
    let assets = pack.clone();
    let root = pack.document_bytes().unwrap();
    let source = sources(move |path| {
        if path == "/assets/main.js" {
            return Some(("text/javascript".into(), script.as_bytes().to_vec()));
        }
        let asset = assets.entry(path)?;
        Some((asset.mime.into(), asset.bytes.to_vec()))
    });
    source.add_script_error_observer(recorder.clone());
    let mut runner = DocumentRunner::new_with_frame_factory(
        options(Instant::now(), true),
        root,
        source,
        Box::new(
            StaticDocument::from_pack(&pack, URL.parse().unwrap(), resources.clone()).unwrap(),
        ),
        painter(),
        Instant::now,
        Default::default(),
        Some(Box::new(|root, quirks, base| {
            Ok(ChildDocumentServices {
                canvas: None,
                engine: Box::new(
                    StaticDocument::blank(&pack, root, quirks, base.clone(), resources.clone())
                        .unwrap(),
                ),
                painter: painter(),
            })
        })),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while recorder.0.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "reports never arrived");
        runner.run_ready().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut texts = recorder.texts();
    texts.sort_unstable();
    assert_eq!(
        texts,
        [
            "Uncaught (in promise) Error: frame reject",
            "Uncaught Error: in frame"
        ]
    );
}

#[derive(Default)]
struct Messages(Mutex<Vec<(bool, bool, u32)>>);

impl ScriptErrorObserver for Messages {
    fn reported<'s>(&self, _: &mut v8::PinScope<'s, '_>, error: &ScriptError<'_, 's>) {
        self.0
            .lock()
            .unwrap()
            .push((error.value.is_object(), error.message.is_some(), error.line));
    }
}

#[test]
fn a_thrown_object_keeps_its_v8_message_for_observers() {
    let messages = Arc::new(Messages::default());
    support::initialize_v8();
    let source = sources(|_| None);
    source.add_script_error_observer(messages.clone());
    let origin = Instant::now();
    let trace = Trace::default();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        source,
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        Instant::now,
    )
    .unwrap();
    runner
        .eval("setTimeout(() => {\n  throw { marker: 43 };\n}, 0);\nreportError({ marker: 44 }); 0")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while messages.0.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "the timer never fired");
        runner.run_ready().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let seen = messages.0.lock().unwrap();
    // reportError has no V8 message but is located at its call; a thrown value
    // keeps its message, located at its throw.
    assert_eq!(*seen, [(true, false, 4), (true, true, 2)]);
}

#[test]
fn handling_an_early_rejection_keeps_the_order_of_the_others() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            r#"globalThis.order = [];
            addEventListener("unhandledrejection", e => { e.preventDefault(); order.push(e.reason); });
            const a = Promise.reject("A");
            for (const letter of ["B", "C", "D"]) Promise.reject(letter);
            a.catch(() => {});
            0"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("order.join('')").unwrap(), r#""BCD""#);
}

#[test]
fn a_handler_added_during_another_rejections_event_stops_its_report() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            r#"globalThis.order = [];
            let later;
            addEventListener("unhandledrejection", e => {
              e.preventDefault();
              order.push(e.reason);
              if (e.reason === "first") later.catch(() => {});
            });
            Promise.reject("first");
            later = Promise.reject("second");
            0"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("order.join(',')").unwrap(), r#""first""#);
    assert_eq!(
        recorder.texts(),
        ["Uncaught (in promise) first"],
        "observers are not told about the handled one either"
    );
}

#[test]
fn reporting_a_rejection_does_not_run_the_reasons_to_string() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            r#"globalThis.conversions = 0;
            addEventListener("unhandledrejection", e => e.preventDefault());
            Promise.reject({ toString() { ++conversions; return "custom reason"; } });
            Promise.reject(Object.assign(new Error("boxed"), { toString() { ++conversions; return "custom error"; } }));
            0"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("conversions").unwrap(), "0");
    let mut texts = recorder.texts();
    texts.sort_unstable();
    assert_eq!(
        texts,
        [
            "Uncaught (in promise) Error: boxed",
            "Uncaught (in promise) [object Object]"
        ]
    );
}

#[derive(Default)]
struct Locations(Mutex<Vec<(String, String, u32, u32)>>);

impl ScriptErrorObserver for Locations {
    fn reported<'s>(&self, _: &mut v8::PinScope<'s, '_>, error: &ScriptError<'_, 's>) {
        self.0.lock().unwrap().push((
            error.text.to_owned(),
            error.filename.to_owned(),
            error.line,
            error.column,
        ));
    }
}

#[test]
fn a_primitive_rejection_is_located_where_it_was_rejected() {
    support::initialize_v8();
    let locations = Arc::new(Locations::default());
    let source = sources(|_| None);
    source.add_script_error_observer(locations.clone());
    let origin = Instant::now();
    let clock = Rc::new(Cell::new(origin));
    let now = clock.clone();
    let trace = Trace::default();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        source,
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        move || now.get(),
    )
    .unwrap();
    runner
        .eval(
            r#"addEventListener("unhandledrejection", e => e.preventDefault());
            function rejectHere() {
              return Promise.reject("primitive");
            }
            setTimeout(() => rejectHere(), 0);
            0"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    let seen = locations.0.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].0, "Uncaught (in promise) primitive");
    assert_ne!(seen[0].1, "", "the script that rejected");
    assert_eq!(seen[0].2, 3, "the line of Promise.reject");
    assert!(seen[0].3 > 0);
}

#[derive(Default)]
struct Ledger {
    reported: Mutex<Vec<u64>>,
    forgotten: Mutex<Vec<u64>>,
    handled: Mutex<Vec<u64>>,
}

impl ScriptErrorObserver for Ledger {
    fn reported<'s>(&self, _: &mut v8::PinScope<'s, '_>, error: &ScriptError<'_, 's>) {
        self.reported.lock().unwrap().push(error.id);
    }

    fn rejection_handled(&self, _: &mut v8::PinScope<'_, '_>, id: u64) {
        self.handled.lock().unwrap().push(id);
    }

    fn rejection_forgotten(&self, _: &mut v8::PinScope<'_, '_>, id: u64) {
        self.forgotten.lock().unwrap().push(id);
    }
}

#[test]
fn observers_hear_when_an_old_rejection_stops_being_tracked() {
    support::initialize_v8();
    let ledger = Arc::new(Ledger::default());
    let source = sources(|_| None);
    source.add_script_error_observer(ledger.clone());
    let origin = Instant::now();
    let clock = Rc::new(Cell::new(origin));
    let now = clock.clone();
    let trace = Trace::default();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        source,
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        move || now.get(),
    )
    .unwrap();
    runner
        .eval(
            r#"addEventListener("unhandledrejection", e => e.preventDefault());
            globalThis.promises = [];
            for (let i = 0; i < 1003; i++) promises.push(Promise.reject(i));
            0"#,
        )
        .unwrap();
    // Each flush pass takes the whole batch, so the limit applies across it.
    runner.run_ready().unwrap();
    let reported = ledger.reported.lock().unwrap().clone();
    let forgotten = ledger.forgotten.lock().unwrap().clone();
    assert_eq!(reported.len(), 1003);
    assert_eq!(
        forgotten,
        reported[..3],
        "the three oldest were dropped, in order"
    );
    // A late handler on a forgotten one is no longer announced; on a kept one it still is.
    runner
        .eval("promises[0].catch(() => {}); promises[1002].catch(() => {}); 0")
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(*ledger.handled.lock().unwrap(), [reported[1002]]);
}

#[test]
fn an_error_reported_inside_an_error_listener_still_reaches_the_observers() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            r#"globalThis.heard = [];
            addEventListener("error", e => {
              heard.push(e.message);
              reportError(new Error("second"));
            }, { once: true });
            reportError(new Error("first"));
            0"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    // The page's own listener is not re-entered by the nested report...
    assert_eq!(
        runner.eval("heard.join('|')").unwrap(),
        r#""Uncaught Error: first""#
    );
    // ...but the observers (the debugger, native modules) hear both.
    let mut texts = recorder.texts();
    texts.sort_unstable();
    assert_eq!(texts, ["Uncaught Error: first", "Uncaught Error: second"]);
}

#[test]
fn a_listener_that_throws_a_primitive_is_located_at_the_throw() {
    let recorder = Arc::new(Recorder::default());
    let (mut runner, ..) = runner(sources(|_| None), &recorder);
    runner
        .eval(
            "globalThis.lines = [];\n\
             addEventListener('error', e => { lines.push(e.lineno); e.preventDefault(); });\n\
             document.body.addEventListener('click', () => {\n\
               throw 'primitive';\n\
             });\n\
             \n\
             document.body.click();\n\
             0",
        )
        .unwrap();
    runner.run_ready().unwrap();
    // Line 4 is the `throw`; line 7 is the `click()` that dispatched it.
    assert_eq!(runner.eval("lines.join(',')").unwrap(), r#""4""#);
    let seen = recorder.0.lock().unwrap();
    assert_eq!((seen[0].2.as_str(), seen[0].3), ("Uncaught primitive", 4));
}
