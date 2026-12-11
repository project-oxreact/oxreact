// SPDX-License-Identifier: MIT

use std::sync::{Arc, Mutex, mpsc};

use oxreact_types::{
    host::{HostRequest, HostValue},
    native::{
        CloseRequest, NativeCall, NativeDispatcher, NativeEvents, NativeHost, NativeReply,
        ScriptErrorKind, ScriptErrorRealm, ScriptErrorReport, WindowOp,
    },
};

use super::*;

/// Records calls; the test replies and emits by hand, as module threads would.
#[derive(Default)]
struct FakeDispatcher {
    calls: Mutex<Vec<(NativeCall, NativeReply)>>,
    events: Mutex<Option<Arc<dyn NativeEvents>>>,
    script_errors: Mutex<Vec<ScriptErrorReport>>,
}

impl NativeDispatcher for FakeDispatcher {
    fn modules(&self) -> Vec<String> {
        vec!["demo".into()]
    }
    fn start(&self, _host: Arc<dyn NativeHost>, _enabled: &[String]) {}
    fn attach(&self, events: Arc<dyn NativeEvents>) {
        *self.events.lock().unwrap() = Some(events);
    }
    fn invoke(&self, call: NativeCall, reply: NativeReply) {
        self.calls.lock().unwrap().push((call, reply));
    }
    fn close_requested(&self) -> CloseRequest {
        CloseRequest::Allow
    }
    fn script_error(&self, report: &ScriptErrorReport) {
        self.script_errors.lock().unwrap().push(report.clone());
    }
}

struct Harness {
    runner: DocumentRunner<'static>,
    host: mpsc::Receiver<HostRequest>,
    wake: mpsc::Receiver<DocumentTask>,
    native: Arc<FakeDispatcher>,
}

impl Harness {
    fn new(native: Option<Arc<FakeDispatcher>>) -> Self {
        support::initialize_v8();
        let (sender, host) = mpsc::channel();
        let now = Instant::now();
        let trace = Trace::default();
        let engine = Engine::new(trace.clone());
        let mut sources = sources(|_| None).with_host_requests(sender);
        let dispatcher = native.clone().unwrap_or_default();
        if native.is_some() {
            sources = sources.with_native(dispatcher.clone());
        }
        let mut runner = DocumentRunner::new(
            options(now, true),
            &fixture(&[]),
            sources,
            Box::new(engine),
            Box::new(Paint(trace)),
            Instant::now,
        )
        .unwrap();
        let (wake_sender, wake) = mpsc::channel();
        runner.set_network_wakeup(wake_sender);
        Self {
            runner,
            host,
            wake,
            native: dispatcher,
        }
    }

    fn eval(&mut self, script: &str) -> String {
        self.runner.eval(script).unwrap()
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.runner.run_ready().unwrap();
        }
    }
}

const API: &str = "globalThis[Symbol.for('oxreact.native')]";

#[test]
fn invoke_round_trips_json_and_events_reach_listeners() {
    let mut h = Harness::new(Some(Arc::default()));
    assert_eq!(
        h.eval(&format!("JSON.stringify({API}.modules)")),
        r#""[\"demo\"]""#
    );
    // Not a web API: no global name, only the registered symbol.
    assert_eq!(
        h.eval("Object.getOwnPropertyNames(globalThis).some(name => /native/i.test(name))"),
        "false"
    );
    h.eval(&format!(
        r#"
        globalThis.log = [];
        {API}.invoke("demo", "fs_read_file", {{ path: "/a.jl", sessionId: 1 }})
          .then(value => log.push(["ok", value]), error => log.push(["err", error]));
        {API}.invoke("demo", "fail", {{}})
          .then(value => log.push(["ok", value]), error => log.push(["err", error]));
        {API}.invoke("other", "x", {{}}).catch(error => log.push(["missing", error]));
        globalThis.off = {API}.listen("pty-output", payload => log.push(["event", payload]));
        "#
    ));
    let calls: Vec<_> = h.native.calls.lock().unwrap().drain(..).collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0.module, "demo");
    assert_eq!(calls[0].0.command, "fs_read_file");
    assert_eq!(calls[0].0.args, r#"{"path":"/a.jl","sessionId":1}"#);
    let mut replies = calls.into_iter().map(|(_, reply)| reply);
    // Replies come from module threads; they wake the document thread.
    let first = replies.next().unwrap();
    std::thread::spawn(move || first(Ok(r#""module Demo""#.into())))
        .join()
        .unwrap();
    replies.next().unwrap()(Err(r#""No such file""#.into()));
    let events = h.native.events.lock().unwrap().clone().unwrap();
    events.emit("pty-output", r#"{"session_id":"s","data":"$ "}"#.into());
    events.emit("unheard", "1".into());
    assert!(matches!(h.wake.try_recv(), Ok(DocumentTask::NativeReady)));
    h.settle();
    assert_eq!(
        h.eval("JSON.stringify(log)"),
        r#""[[\"missing\",\"native module \\\"other\\\" is not available\"],[\"ok\",\"module Demo\"],[\"err\",\"No such file\"],[\"event\",{\"session_id\":\"s\",\"data\":\"$ \"}]]""#
    );
    h.eval("off()");
    events.emit("pty-output", "2".into());
    h.settle();
    assert_eq!(h.eval("log.length"), "4");
}

#[test]
fn window_operations_go_to_the_host_and_the_api_exists_without_modules() {
    let mut h = Harness::new(None);
    assert_eq!(h.eval(&format!("JSON.stringify({API}.modules)")), r#""[]""#);
    h.eval(&format!(
        r#"
        globalThis.rejected = null;
        {API}.invoke("demo", "x", {{}}).catch(error => rejected = error);
        {API}.window.setZoom(1.25);
        {API}.window.setTitle("Demo — notes.md");
        {API}.window.focus();
        "#
    ));
    assert_eq!(
        h.host.try_recv().unwrap(),
        HostRequest::Window {
            id: 1,
            op: WindowOp::SetZoom(1.25)
        }
    );
    assert_eq!(
        h.host.try_recv().unwrap(),
        HostRequest::Window {
            id: 2,
            op: WindowOp::SetTitle("Demo — notes.md".into())
        }
    );
    assert_eq!(
        h.host.try_recv().unwrap(),
        HostRequest::Window {
            id: 3,
            op: WindowOp::Focus
        }
    );
    h.runner.host_reply(1, Ok(HostValue::Done)).unwrap();
    h.settle();
    assert_eq!(
        h.eval("rejected"),
        r#""native module \"demo\" is not available""#
    );
}

#[test]
fn menus_from_templates_reach_the_host_and_activations_reach_the_page() {
    use oxreact_types::native::{Menu, MenuItem, MenuRole};
    let mut h = Harness::new(None);
    h.eval(&format!(
        r#"
        globalThis.log = [];
        globalThis.errors = [];
        {API}.window.setMenu([
          {{ label: "&File", submenu: [
            {{ id: "file.open", label: "Open…", accelerator: "CmdOrCtrl+O" }},
            {{ label: "Reload", click: item => log.push(["click", item.label]) }},
            {{ type: "separator" }},
            {{ role: "quit" }},
          ] }},
        ]);
        {API}.window.setMenu({{}}).catch(error => errors.push(error.constructor.name));
        {API}.window.setMenu([{{ label: "No id" }}]).catch(error => errors.push(error.message));
        globalThis.off = {API}.onMenu(id => log.push(["menu", id]));
        "#
    ));
    assert_eq!(
        h.host.try_recv().unwrap(),
        HostRequest::Window {
            id: 1,
            op: WindowOp::SetMenu(Some(Menu {
                items: vec![MenuItem::submenu(
                    "&File",
                    vec![
                        MenuItem::command("file.open", "Open…").with_accelerator("CmdOrCtrl+O"),
                        MenuItem::command("oxreact-menu-1", "Reload"),
                        MenuItem::Separator,
                        MenuItem::role(MenuRole::Quit),
                    ],
                )],
            })),
        }
    );
    assert!(
        h.host.try_recv().is_err(),
        "invalid menus never reach the host"
    );
    h.runner.host_reply(1, Ok(HostValue::Done)).unwrap();
    h.settle();
    h.runner.menu("file.open").unwrap();
    h.runner.menu("oxreact-menu-1").unwrap();
    h.eval("off()");
    h.runner.menu("file.open").unwrap();
    assert_eq!(
        h.eval("JSON.stringify([log, errors])"),
        r#""[[[\"menu\",\"file.open\"],[\"click\",\"Reload\"],[\"menu\",\"oxreact-menu-1\"]],[\"TypeError\",\"invalid menu: a menu command needs an id\"]]""#
    );
    h.eval(&format!("{API}.window.setMenu(null)"));
    assert_eq!(
        h.host.try_recv().unwrap(),
        HostRequest::Window {
            // The template refused in JavaScript never made a request.
            id: 3,
            op: WindowOp::SetMenu(None)
        }
    );
}

#[test]
fn script_errors_of_the_window_reach_the_dispatcher() {
    let mut h = Harness::new(Some(Arc::default()));
    h.eval(
        r#"
        addEventListener("error", e => { if (e.message.includes("handled")) e.preventDefault(); });
        setTimeout(() => { throw new TypeError("page"); }, 0);
        setTimeout(() => { throw new Error("handled"); }, 0);
        Promise.reject(new RangeError("rejected"));
        0
        "#,
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.native.script_errors.lock().unwrap().len() < 3 {
        assert!(
            Instant::now() < deadline,
            "reports never arrived: {:?}",
            h.native.script_errors.lock().unwrap()
        );
        h.settle();
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut reports = h.native.script_errors.lock().unwrap().clone();
    reports.sort_by(|a, b| a.message.cmp(&b.message));
    let summary: Vec<_> = reports
        .iter()
        .map(|r| (r.kind, r.realm, r.message.as_str(), r.default_prevented))
        .collect();
    use ScriptErrorKind::{Uncaught, UnhandledRejection};
    assert_eq!(
        summary,
        [
            (
                UnhandledRejection,
                ScriptErrorRealm::Window,
                "Uncaught (in promise) RangeError: rejected",
                false
            ),
            (
                Uncaught,
                ScriptErrorRealm::Window,
                "Uncaught Error: handled",
                true
            ),
            (
                Uncaught,
                ScriptErrorRealm::Window,
                "Uncaught TypeError: page",
                false
            ),
        ]
    );
    let page = reports
        .iter()
        .find(|r| r.message.ends_with("page"))
        .unwrap();
    assert!(page.line > 0 && page.column > 0 && !page.filename.is_empty());
    assert!(
        page.stack
            .as_deref()
            .unwrap()
            .starts_with("TypeError: page")
    );
}
