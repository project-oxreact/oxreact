// SPDX-License-Identifier: MIT

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use oxreact_native::bridge::{NativeCall, NativeDispatcher, NativeEvents, NativeHost};
use oxreact_native::{
    App, CloseRequest, DialogRequest, Module, ScriptErrorKind, ScriptErrorRealm, ScriptErrorReport,
    State, WindowOp, dispatcher, export, handlers,
};
use serde::{Deserialize, Serialize};

#[derive(Default)]
struct Counter(AtomicUsize);

#[oxreact_native::wire_type]
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Entry {
    name: String,
    is_dir: bool,
}

#[export]
fn greet(full_name: String, times: Option<u32>) -> String {
    format!("Hello, {full_name}!").repeat(times.unwrap_or(1) as usize)
}

#[export]
fn bump(counter: State<Counter>) -> usize {
    counter.0.fetch_add(1, Ordering::SeqCst) + 1
}

#[export]
async fn list(app: App, session_id: String) -> Result<Vec<Entry>, String> {
    tokio::time::sleep(Duration::from_millis(5)).await;
    app.emit("listed", serde_json::json!({ "session_id": session_id }))
        .map_err(|error| error.to_string())?;
    Ok(vec![Entry {
        name: "src".into(),
        is_dir: true,
    }])
}

#[export]
fn fail(path: String) -> Result<(), String> {
    Err(format!("No such file: {path}"))
}

#[export]
fn boom() {
    panic!("boom");
}

#[export(rename = "pick_dir")]
fn pick(app: App) -> Option<PathBuf> {
    app.dialog(DialogRequest::PickFolder {
        title: None,
        directory: None,
    })
    .and_then(|paths| paths.into_iter().next())
}

#[export]
fn quit(app: App) {
    app.window().close();
}

mod nested {
    use oxreact_native::export;

    #[export(rename_all = "snake_case")]
    pub fn echo(raw_value: serde_json::Value) -> serde_json::Value {
        raw_value
    }
}

#[derive(Default)]
struct Events(Mutex<Vec<(String, String)>>);

impl NativeEvents for Events {
    fn emit(&self, event: &str, payload: String) {
        self.0.lock().unwrap().push((event.into(), payload));
    }
}

#[derive(Default)]
struct Host(Mutex<Vec<WindowOp>>);

impl NativeHost for Host {
    fn window(&self, op: WindowOp) {
        self.0.lock().unwrap().push(op);
    }
    fn dialog(&self, _request: DialogRequest) -> Option<Vec<PathBuf>> {
        Some(vec![PathBuf::from("/work/demo")])
    }
    fn open_external(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }
}

fn call(
    dispatcher: &dyn NativeDispatcher,
    module: &str,
    command: &str,
    args: &str,
) -> Result<String, String> {
    let (send, receive) = mpsc::channel();
    dispatcher.invoke(
        NativeCall {
            module: module.into(),
            command: command.into(),
            args: args.into(),
        },
        Box::new(move |result| send.send(result).unwrap()),
    );
    receive
        .recv_timeout(Duration::from_secs(10))
        .expect("a reply")
}

fn modules() -> Vec<Module> {
    vec![
        Module::new("demo")
            .manage(Counter::default())
            .commands(handlers![
                greet,
                bump,
                list,
                fail,
                boom,
                pick,
                quit,
                nested::echo
            ])
            .on_close_requested(|app| {
                let _ = app.emit("close-requested", ());
                CloseRequest::Prevent
            }),
        Module::new("disabled").commands(handlers![greet]),
    ]
}

#[test]
fn commands_run_with_camel_case_args_state_events_and_errors() {
    let setups = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&setups);
    let mut list = modules();
    list[0] = std::mem::replace(&mut list[0], Module::new("x")).setup(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let dispatcher = dispatcher(list);
    let host = Arc::new(Host::default());
    dispatcher.start(host.clone(), &["demo".into(), "missing".into()]);
    assert_eq!(setups.load(Ordering::SeqCst), 1);
    assert_eq!(
        dispatcher.app().runtime().id(),
        oxreact_native::shared_runtime().unwrap().id()
    );
    assert_eq!(dispatcher.modules(), ["demo"]);
    let events = Arc::new(Events::default());
    dispatcher.attach(events.clone());

    assert_eq!(
        call(
            &*dispatcher,
            "demo",
            "greet",
            r#"{"fullName":"Ada","times":2}"#
        ),
        Ok(r#""Hello, Ada!Hello, Ada!""#.into())
    );
    assert_eq!(
        call(&*dispatcher, "demo", "greet", r#"{"fullName":"Bo"}"#),
        Ok(r#""Hello, Bo!""#.into())
    );
    assert_eq!(call(&*dispatcher, "demo", "bump", "{}"), Ok("1".into()));
    assert_eq!(call(&*dispatcher, "demo", "bump", ""), Ok("2".into()));
    assert_eq!(
        call(&*dispatcher, "demo", "list", r#"{"sessionId":"s1"}"#),
        Ok(r#"[{"name":"src","is_dir":true}]"#.into())
    );
    assert_eq!(
        events.0.lock().unwrap().as_slice(),
        [("listed".to_string(), r#"{"session_id":"s1"}"#.to_string())]
    );
    assert_eq!(
        call(&*dispatcher, "demo", "fail", r#"{"path":"/x"}"#),
        Err(r#""No such file: /x""#.into())
    );
    assert_eq!(
        call(&*dispatcher, "demo", "boom", "{}"),
        Err(r#""command \"boom\" panicked""#.into())
    );
    assert_eq!(
        call(&*dispatcher, "demo", "pick_dir", "{}"),
        Ok(r#""/work/demo""#.into())
    );
    assert_eq!(
        call(&*dispatcher, "demo", "echo", r#"{"raw_value":[1,"a"]}"#),
        Ok(r#"[1,"a"]"#.into())
    );
    assert!(
        call(&*dispatcher, "demo", "greet", r#"{"times":1}"#)
            .unwrap_err()
            .contains("missing field `fullName`")
    );
    assert!(
        call(&*dispatcher, "demo", "nope", "{}")
            .unwrap_err()
            .contains("has no command")
    );
    assert!(
        call(&*dispatcher, "disabled", "greet", r#"{"fullName":"x"}"#)
            .unwrap_err()
            .contains("not enabled")
    );

    assert_eq!(dispatcher.close_requested(), CloseRequest::Prevent);
    assert_eq!(
        events.0.lock().unwrap().last().unwrap().0,
        "close-requested"
    );
    assert_eq!(call(&*dispatcher, "demo", "quit", "{}"), Ok("null".into()));
    assert_eq!(host.0.lock().unwrap().as_slice(), [WindowOp::Close]);
}

#[test]
fn events_before_a_document_attaches_are_dropped_and_state_can_be_added_later() {
    let dispatcher = dispatcher([Module::new("demo")]);
    dispatcher.app().emit("early", 1).unwrap();
    assert!(dispatcher.app().manage(5_u8));
    assert!(!dispatcher.app().manage(6_u8));
    assert_eq!(*dispatcher.app().state::<u8>().unwrap(), 5);
    assert!(dispatcher.app().state::<u16>().is_none());
    assert_eq!(dispatcher.close_requested(), CloseRequest::Allow);
}

#[test]
fn exit_handlers_run_once() {
    let runs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&runs);
    let dispatcher = dispatcher([Module::new("demo").on_exit(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
    })]);
    dispatcher.exit();
    dispatcher.exit();
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[test]
fn menu_commands_reach_every_module_handler_off_the_caller_thread() {
    let (send, receive) = mpsc::channel();
    let caller = std::thread::current().id();
    let first = send.clone();
    let dispatcher = dispatcher([
        Module::new("a").on_menu(move |app, id| {
            assert_ne!(std::thread::current().id(), caller);
            app.window().set_menu(None);
            first.send(format!("a:{id}")).unwrap();
        }),
        Module::new("b").on_menu(move |_, id| send.send(format!("b:{id}")).unwrap()),
        Module::new("c").on_menu(|_, _| panic!("a broken handler")),
    ]);
    let host = Arc::new(Host::default());
    dispatcher.start(host.clone(), &["a".into()]);
    dispatcher.menu("file.save");
    let mut seen = [
        receive.recv_timeout(Duration::from_secs(10)).unwrap(),
        receive.recv_timeout(Duration::from_secs(10)).unwrap(),
    ];
    seen.sort();
    assert_eq!(seen, ["a:file.save", "b:file.save"]);
    assert_eq!(host.0.lock().unwrap().as_slice(), [WindowOp::SetMenu(None)]);
}

fn script_error(message: &str) -> ScriptErrorReport {
    ScriptErrorReport {
        kind: ScriptErrorKind::Uncaught,
        realm: ScriptErrorRealm::Window,
        message: message.into(),
        filename: "http://oxreact.invalid/app.js".into(),
        line: 3,
        column: 9,
        stack: Some("Error: x\n    at app.js:3:9".into()),
        default_prevented: false,
    }
}

#[test]
fn script_errors_reach_subscribers_off_the_caller_thread_until_cancelled() {
    let (send, receive) = mpsc::channel();
    let caller = std::thread::current().id();
    let dispatcher = dispatcher([Module::new("demo")]);
    let app = dispatcher.app().clone();
    let first = send.clone();
    let subscription = app.on_script_error(move |app, report| {
        assert_ne!(std::thread::current().id(), caller);
        first.send((app.window().id(), report.clone())).unwrap();
    });
    app.on_script_error(|_, _| panic!("a broken handler"));
    // A report with nobody listening is cheap and harmless.
    let quiet = oxreact_native::dispatcher([Module::new("quiet")]);
    quiet.script_error(&script_error("nobody"));

    dispatcher.script_error(&script_error("Uncaught Error: one"));
    let (window, report) = receive.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(window, oxreact_native::AppWindowId::PRIMARY);
    assert_eq!(report, script_error("Uncaught Error: one"));

    subscription.cancel();
    dispatcher.script_error(&script_error("Uncaught Error: two"));
    assert!(receive.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn a_flood_of_script_errors_is_dropped_past_the_backlog() {
    let (release, hold) = mpsc::channel::<()>();
    let hold = Mutex::new(hold);
    let seen = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&seen);
    let dispatcher = dispatcher([Module::new("demo")]);
    dispatcher.app().on_script_error(move |_, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        let _ = hold.lock().unwrap().recv();
    });
    for _ in 0..1000 {
        dispatcher.script_error(&script_error("loop"));
    }
    drop(release);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while seen.load(Ordering::SeqCst) < 256 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(seen.load(Ordering::SeqCst), 256);
}

#[test]
fn menu_items_build_with_accelerators() {
    use oxreact_native::{Menu, MenuItem, MenuRole};
    let menu = Menu {
        items: vec![MenuItem::submenu(
            "&File",
            vec![
                MenuItem::command("file.open", "Open…").with_accelerator("CmdOrCtrl+O"),
                MenuItem::Separator,
                MenuItem::role(MenuRole::Quit),
                MenuItem::Separator.with_accelerator("Ctrl+X"),
            ],
        )],
    };
    let MenuItem::Submenu { items, .. } = &menu.items[0] else {
        panic!("a submenu")
    };
    assert_eq!(
        items[0],
        MenuItem::Command {
            id: "file.open".into(),
            label: "Open…".into(),
            accelerator: Some("CmdOrCtrl+O".into()),
            enabled: true,
            checked: None,
        }
    );
    assert_eq!(items[3], MenuItem::Separator);
}

#[test]
fn native_commands_menus_and_events_keep_their_window() {
    use oxreact_native::{AppWindowId, Menu, MenuItem};
    let (sent, received) = mpsc::channel();
    const ALL: oxreact_native::Event<u32> = oxreact_native::Event::new("all");
    const SAVE: oxreact_native::Event<String> = oxreact_native::Event::new("save");
    let dispatcher = dispatcher([Module::new("demo")
        .event(ALL)
        .event(SAVE)
        .manage(Counter::default())
        .commands(handlers![bump, quit])
        .on_close_requested(|app| {
            if app.window().id() == AppWindowId::PRIMARY {
                CloseRequest::Prevent
            } else {
                CloseRequest::Allow
            }
        })
        .on_menu(move |app, command| {
            let window = app.window();
            window.set_menu(Some(Menu {
                items: vec![MenuItem::command(command, window.id().to_string())],
            }));
            window.emit_typed(SAVE, &window.id().to_string()).unwrap();
            sent.send(window).unwrap();
        })]);
    let main_host = Arc::new(Host::default());
    let child_host = Arc::new(Host::default());
    dispatcher.start(main_host.clone(), &["demo".into()]);
    let id = AppWindowId(2.try_into().unwrap());
    let child = dispatcher.bind_window(id, child_host.clone()).unwrap();
    assert!(dispatcher.bind_window(id, child_host.clone()).is_err());
    let main_events = Arc::new(Events::default());
    let child_events = Arc::new(Events::default());
    dispatcher.attach(main_events.clone());
    child.attach(child_events.clone());

    assert_eq!(call(&*dispatcher, "demo", "bump", "{}"), Ok("1".into()));
    assert_eq!(call(&*child, "demo", "bump", "{}"), Ok("2".into()));
    assert_eq!(child.close_requested(), CloseRequest::Allow);
    assert_eq!(dispatcher.close_requested(), CloseRequest::Prevent);

    dispatcher.menu("save");
    let main = received.recv_timeout(Duration::from_secs(5)).unwrap();
    child.menu("save");
    let other = received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(main.id(), AppWindowId::PRIMARY);
    assert_eq!(other.id(), id);
    for (owner, host) in [(&main, &main_host), (&other, &child_host)] {
        assert_eq!(
            host.0.lock().unwrap().as_slice(),
            [WindowOp::SetMenu(Some(Menu {
                items: vec![MenuItem::command("save", owner.id().to_string())],
            }))]
        );
    }
    dispatcher.app().emit_typed(ALL, &3).unwrap();
    for (owner, events) in [(&main, &main_events), (&other, &child_events)] {
        assert_eq!(
            events.0.lock().unwrap().as_slice(),
            [
                ("save".into(), format!("\"{}\"", owner.id())),
                ("all".into(), "3".into()),
            ]
        );
    }
    assert_eq!(call(&*child, "demo", "quit", "{}"), Ok("null".into()));
    assert_eq!(child_host.0.lock().unwrap().last(), Some(&WindowOp::Close));
    dispatcher.detach();
    dispatcher.attach(main_events.clone());
    main.emit("stale", ()).unwrap();
    dispatcher.app().emit("survivors", ()).unwrap();
    assert_eq!(main_events.0.lock().unwrap().len(), 2);
    assert_eq!(
        child_events.0.lock().unwrap().last().unwrap().0,
        "survivors"
    );
}

#[tokio::test]
async fn named_windows_resolve_after_presentation_and_leave_lookup_on_close() {
    use oxreact_native::bridge::OpenWindowReply;
    use oxreact_native::{AppWindowId, WindowOptions};
    struct HostWindow(&'static str, mpsc::Sender<(WindowOptions, OpenWindowReply)>);
    impl NativeHost for HostWindow {
        fn label(&self) -> Option<&str> {
            Some(self.0)
        }
        fn open_window(&self, options: WindowOptions, reply: OpenWindowReply) {
            self.1.send((options, reply)).unwrap();
        }
        fn window(&self, _: WindowOp) {}
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            None
        }
        fn open_external(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }
    let (send, receive) = mpsc::channel();
    let owner = dispatcher([]);
    owner.start(Arc::new(HostWindow("main", send.clone())), &[]);
    let id = AppWindowId(2.try_into().unwrap());
    let options = WindowOptions {
        label: Some("editor".into()),
        ..Default::default()
    };
    let app = owner.app().clone();
    let expected = options.clone();
    let worker = std::thread::spawn(move || {
        let (actual, reply) = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(actual, expected);
        let child_host = Arc::new(HostWindow("editor", send));
        let child = owner.bind_window(id, child_host.clone()).unwrap();
        assert!(
            owner
                .bind_window(AppWindowId(3.try_into().unwrap()), child_host)
                .is_err()
        );
        reply(Ok(id));
        child
    });
    let child = app.create_window(options).await.unwrap();
    assert_eq!(child.id(), id);
    assert_eq!(app.window_by_label("editor").unwrap().id(), id);
    worker.join().unwrap().detach();
    assert!(app.window_by_label("editor").is_none());
    assert_eq!(
        app.window_by_label("main").unwrap().id(),
        AppWindowId::PRIMARY
    );
}

#[test]
fn existing_hosts_report_unavailable_shell_requests() {
    use oxreact_native::bridge::{ShellError, ShellRequest};

    let (send, recv) = mpsc::channel();
    Host::default().shell(
        ShellRequest::InitialActivation,
        Box::new(move |result| {
            send.send(result).unwrap();
        }),
    );
    assert_eq!(
        recv.recv_timeout(Duration::from_secs(1)).unwrap(),
        Err(ShellError::Unsupported)
    );
}

#[test]
fn only_enabled_modules_receive_the_applicable_launches_in_order() {
    use oxreact_native::{Activation, ActivationSource, OpenTarget, bridge::ShellEvent};
    let (send, receive) = mpsc::channel();
    let opens = send.clone();
    let unexpected = send.clone();
    let enabled = Module::new("notes")
        .on_open(move |_, a| opens.send(("open", a.id)).unwrap())
        .on_second_launch(move |app, a| {
            send.send(("second", a.id)).unwrap();
            app.window().focus();
        });
    let disabled =
        Module::new("unused").on_open(move |_, a| unexpected.send(("disabled", a.id)).unwrap());
    let dispatcher = dispatcher([enabled, disabled]);
    let host = Arc::new(Host::default());
    dispatcher.start(host.clone(), &["notes".into()]);
    let mut activation = Activation {
        id: 1,
        source: ActivationSource::Initial,
        argv: vec![],
        cwd: None,
        targets: vec![OpenTarget::Url("notes://open/1".into())],
    };
    assert!(dispatcher.shell_event(&ShellEvent::Activation(activation.clone())));
    activation.id = 2;
    activation.source = ActivationSource::SecondLaunch;
    assert!(dispatcher.shell_event(&ShellEvent::Activation(activation.clone())));
    activation.id = 3;
    activation.targets.clear();
    assert!(dispatcher.shell_event(&ShellEvent::Activation(activation)));
    assert_eq!(
        receive.try_iter().collect::<Vec<_>>(),
        [("open", 1), ("open", 2), ("second", 2), ("second", 3)]
    );
    assert_eq!(*host.0.lock().unwrap(), [WindowOp::Focus, WindowOp::Focus]);
}

#[tokio::test]
async fn an_unconfigured_host_exposes_no_initial_activation_or_instance() {
    let dispatcher = dispatcher([]);
    dispatcher.start(Arc::new(Host::default()), &[]);
    let app = dispatcher.app();
    assert_eq!(
        app.activation().initial().await,
        Err(oxreact_native::ShellError::Unsupported)
    );
    assert!(!app.single_instance().enabled().await);
}

#[test]
fn receipt_requires_a_matching_enabled_callback_to_return() {
    use oxreact_native::{Activation, ActivationSource, OpenTarget, bridge::ShellEvent};
    let broken = Module::new("broken").on_open(|_, _| panic!("test panic"));
    let disabled = Module::new("disabled").on_open(|_, _| {});
    let second = Module::new("second").on_second_launch(|_, _| {});
    let owner = dispatcher([broken, disabled, second]);
    owner.start(
        Arc::new(Host::default()),
        &["broken".into(), "second".into()],
    );
    let mut activation = Activation {
        id: 1,
        source: ActivationSource::Initial,
        argv: vec![],
        cwd: None,
        targets: vec![],
    };
    assert!(!owner.shell_event(&ShellEvent::Activation(activation.clone())));
    activation
        .targets
        .push(OpenTarget::Url("notes://open".into()));
    assert!(!owner.shell_event(&ShellEvent::Activation(activation.clone())));
    activation.source = ActivationSource::SecondLaunch;
    assert!(owner.shell_event(&ShellEvent::Activation(activation)));
}

#[tokio::test]
async fn desktop_notifications_use_the_bound_host_and_enabled_handlers() {
    use oxreact_native::bridge::{
        NotificationRequest as Request, ShellReply, ShellRequest, ShellValue,
    };
    use oxreact_native::{
        NotificationEvent, NotificationEventKind, NotificationOptions, NotificationPermission,
    };
    struct Desktop;
    impl NativeHost for Desktop {
        fn window(&self, _: WindowOp) {}
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            None
        }
        fn open_external(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn shell(&self, request: ShellRequest, reply: ShellReply) {
            let ShellRequest::Notification(request) = request else {
                panic!("expected notification")
            };
            reply(Ok(match request {
                Request::Permission | Request::RequestPermission => {
                    ShellValue::Permission(NotificationPermission::Granted)
                }
                Request::Show(options) => {
                    assert_eq!(options.title, "Saved");
                    ShellValue::NotificationId(9)
                }
                Request::Close(id) => {
                    assert_eq!(id, 9);
                    ShellValue::Done
                }
            }));
        }
    }
    let (send, receive) = mpsc::channel();
    let enabled = Module::new("demo").on_notification(move |_, e| send.send(e).unwrap());
    let disabled_calls = Arc::new(AtomicUsize::new(0));
    let calls = disabled_calls.clone();
    let disabled = Module::new("other").on_notification(move |_, _| {
        calls.fetch_add(1, Ordering::SeqCst);
    });
    let dispatcher = dispatcher([enabled, disabled]);
    dispatcher.start(Arc::new(Desktop), &["demo".into()]);
    let service = dispatcher.app().notifications();
    assert_eq!(
        service.permission().await.unwrap(),
        NotificationPermission::Granted
    );
    assert_eq!(
        service.request_permission().await.unwrap(),
        NotificationPermission::Granted
    );
    let n = service
        .show(NotificationOptions {
            title: "Saved".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(n.id(), 9);
    n.close().await.unwrap();
    let event = NotificationEvent {
        id: 9,
        kind: NotificationEventKind::Close,
    };
    assert!(dispatcher.shell_event(&oxreact_native::bridge::ShellEvent::Notification(event)));
    assert_eq!(receive.try_recv().unwrap(), event);
    assert_eq!(disabled_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn window_state_uses_the_bound_shell_request() {
    use oxreact_native::bridge::{ShellError, ShellReply, ShellRequest, ShellValue};
    struct Host(Arc<Mutex<Vec<&'static str>>>);
    impl NativeHost for Host {
        fn window(&self, _: WindowOp) {}
        fn open_external(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            None
        }
        fn shell(&self, request: ShellRequest, reply: ShellReply) {
            match request {
                ShellRequest::WindowStateSave => {
                    self.0.lock().unwrap().push("save");
                    reply(Ok(ShellValue::Done));
                }
                ShellRequest::WindowStateRestore => {
                    self.0.lock().unwrap().push("restore");
                    reply(Ok(ShellValue::Done));
                }
                _ => reply(Err(ShellError::Unsupported)),
            }
        }
    }
    let calls = Arc::new(Mutex::new(Vec::new()));
    let owner = dispatcher([]);
    owner.start(Arc::new(Host(calls.clone())), &[]);
    let window = owner.app().window();
    window.save_state().await.unwrap();
    window.restore_state().await.unwrap();
    assert_eq!(*calls.lock().unwrap(), ["save", "restore"]);
}

#[tokio::test]
async fn tray_handles_use_the_bound_host_and_enabled_handlers() {
    use oxreact_native::bridge::{
        ShellError, ShellEvent, ShellReply, ShellRequest, ShellValue, TrayRequest,
    };
    use oxreact_native::{TrayEvent, TrayEventKind, TrayOptions, TrayUpdate};
    struct Host;
    impl NativeHost for Host {
        fn window(&self, _: WindowOp) {}
        fn open_external(&self, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            unreachable!()
        }
        fn shell(&self, r: ShellRequest, reply: ShellReply) {
            reply(match r {
                ShellRequest::Tray(TrayRequest::Create(o)) if o.id == "save" => {
                    Ok(ShellValue::TrayHandle(7))
                }
                ShellRequest::Tray(TrayRequest::Update(7, u))
                    if u.tooltip.as_deref() == Some("saved") =>
                {
                    Ok(ShellValue::Done)
                }
                ShellRequest::Tray(TrayRequest::Remove(7)) => Ok(ShellValue::Done),
                _ => Err(ShellError::Unsupported),
            });
        }
    }
    let (send, rx) = mpsc::channel();
    let d = dispatcher([
        Module::new("on").on_tray(move |_, e| send.send(e.clone()).unwrap()),
        Module::new("off").on_tray(|_, _| panic!("disabled tray handler")),
    ]);
    d.start(Arc::new(Host), &["on".into()]);
    let item = d
        .app()
        .tray()
        .create(TrayOptions {
            id: "save".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    item.update(TrayUpdate {
        tooltip: Some("saved".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let e = TrayEvent {
        handle: item.handle(),
        id: "save".into(),
        kind: TrayEventKind::Primary,
        geometry: Default::default(),
    };
    assert!(d.shell_event(&ShellEvent::Tray(e.clone())));
    assert_eq!(rx.try_recv().unwrap(), e);
    item.remove().await.unwrap();
}

#[tokio::test]
async fn global_shortcuts_use_the_bound_host_and_only_enabled_handlers() {
    use oxreact_native::bridge::{
        ShellEvent, ShellReply, ShellRequest, ShellValue, ShortcutRequest,
    };
    use oxreact_native::{ShortcutEvent, ShortcutRegistration, ShortcutState};

    struct Host;
    impl NativeHost for Host {
        fn window(&self, _: WindowOp) {}
        fn open_external(&self, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            unreachable!()
        }
        fn shell(&self, request: ShellRequest, reply: ShellReply) {
            let ShellRequest::Shortcut(request) = request else {
                unreachable!()
            };
            reply(Ok(match request {
                ShortcutRequest::Register {
                    accelerator,
                    description,
                } => {
                    assert_eq!(description, "Open palette");
                    ShellValue::Shortcut(ShortcutRegistration {
                        id: 42,
                        accelerator,
                        trigger_description: Some("Alt+F9".into()),
                    })
                }
                ShortcutRequest::IsRegistered(key) => {
                    ShellValue::ShortcutRegistered(key == "Ctrl+F9")
                }
                ShortcutRequest::Unregister(key) => {
                    assert_eq!(key, "Ctrl+F9");
                    ShellValue::Done
                }
            }));
        }
    }
    let (send, rx) = mpsc::channel();
    let count = Arc::new(AtomicUsize::default());
    let disabled = count.clone();
    let dispatcher = dispatcher([
        Module::new("enabled").on_global_shortcut(move |_, e| send.send(e.clone()).unwrap()),
        Module::new("disabled").on_global_shortcut(move |_, _| {
            disabled.fetch_add(1, Ordering::SeqCst);
        }),
    ]);
    dispatcher.start(Arc::new(Host), &["enabled".into()]);
    let app = dispatcher.app();
    let shortcuts = app.global_shortcuts();
    let registration = shortcuts.register("Ctrl+F9", "Open palette").await.unwrap();
    assert_eq!(registration.trigger_description.as_deref(), Some("Alt+F9"));
    assert!(shortcuts.is_registered("Ctrl+F9").await.unwrap());
    let event = ShortcutEvent {
        registration,
        state: ShortcutState::Pressed,
    };
    assert!(dispatcher.shell_event(&ShellEvent::Shortcut(event.clone())));
    assert_eq!(rx.try_recv().unwrap(), event);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    shortcuts.unregister("Ctrl+F9").await.unwrap();
}

#[tokio::test]
async fn updater_handle_streams_progress_and_respects_default_unsupported() {
    use oxreact_native::bridge::{
        UpdateInfo, UpdateProgress, UpdaterError, UpdaterReply, UpdaterRequest, UpdaterValue,
    };

    struct DefaultHost;
    impl NativeHost for DefaultHost {
        fn window(&self, _: WindowOp) {}
        fn open_external(&self, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            unreachable!()
        }
    }
    let unconfigured = dispatcher([Module::new("demo")]);
    unconfigured.start(Arc::new(DefaultHost), &["demo".into()]);
    assert_eq!(
        unconfigured.app().updater().check().await.unwrap_err(),
        UpdaterError::Unsupported
    );

    struct FakeUpdaterHost {
        installed: Arc<Mutex<Vec<(u64, bool)>>>,
        closed: Arc<Mutex<Vec<u64>>>,
    }
    impl NativeHost for FakeUpdaterHost {
        fn window(&self, _: WindowOp) {}
        fn open_external(&self, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            unreachable!()
        }
        fn updater(&self, request: UpdaterRequest, reply: UpdaterReply) {
            match request {
                UpdaterRequest::Check(options) => {
                    assert_eq!(options.timeout_ms, Some(5000));
                    reply(Ok(UpdaterValue::Check(Some(UpdateInfo {
                        handle: 42,
                        current_version: "1.0.0".into(),
                        version: "1.1.0".into(),
                        pub_date: Some("2026-12-06T00:00:00Z".into()),
                        notes: Some("Plain release notes".into()),
                        size: 256,
                    }))));
                }
                UpdaterRequest::Download {
                    handle,
                    on_progress,
                } => {
                    assert_eq!(handle, 42);
                    if let Some(cb) = on_progress {
                        cb(UpdateProgress::Started {
                            content_length: Some(256),
                        });
                        cb(UpdateProgress::Progress { chunk_length: 100 });
                        cb(UpdateProgress::Progress { chunk_length: 156 });
                        cb(UpdateProgress::Finished);
                    }
                    reply(Ok(UpdaterValue::Done));
                }
                UpdaterRequest::Install { handle, relaunch } => {
                    self.installed.lock().unwrap().push((handle, relaunch));
                    reply(Ok(UpdaterValue::Done));
                }
                UpdaterRequest::Close { handle } => {
                    self.closed.lock().unwrap().push(handle);
                    reply(Ok(UpdaterValue::Done));
                }
            }
        }
    }

    let installed = Arc::new(Mutex::new(Vec::new()));
    let closed = Arc::new(Mutex::new(Vec::new()));
    let host = FakeUpdaterHost {
        installed: Arc::clone(&installed),
        closed: Arc::clone(&closed),
    };
    let d = dispatcher([Module::new("demo")]);
    d.start(Arc::new(host), &["demo".into()]);

    let update = d
        .app()
        .updater()
        .check_with(oxreact_native::UpdaterCheckOptions {
            headers: vec![("X-Channel".into(), "beta".into())],
            timeout_ms: Some(5000),
        })
        .await
        .unwrap()
        .expect("update should be available");
    assert_eq!(update.handle(), 42);
    assert_eq!(update.current_version(), "1.0.0");
    assert_eq!(update.version(), "1.1.0");
    assert_eq!(update.notes(), Some("Plain release notes"));
    assert_eq!(update.size(), 256);

    let progress = Arc::new(Mutex::new(Vec::new()));
    let progress_sink = Arc::clone(&progress);
    update
        .download_and_install(
            move |event| {
                progress_sink.lock().unwrap().push(event);
            },
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        *progress.lock().unwrap(),
        vec![
            UpdateProgress::Started {
                content_length: Some(256)
            },
            UpdateProgress::Progress { chunk_length: 100 },
            UpdateProgress::Progress { chunk_length: 156 },
            UpdateProgress::Finished,
        ]
    );
    assert_eq!(*installed.lock().unwrap(), vec![(42, true)]);

    update.close().await.unwrap();
    assert_eq!(*closed.lock().unwrap(), vec![42]);
}
