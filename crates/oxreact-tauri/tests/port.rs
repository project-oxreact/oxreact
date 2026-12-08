// SPDX-License-Identifier: MIT
//! A Tauri backend written against `tauri`, compiled against oxreact-tauri.

extern crate oxreact_tauri as tauri;
extern crate oxreact_tauri as tauri_plugin_dialog;
extern crate oxreact_tauri as tauri_plugin_opener;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use oxreact_native::{Module, dispatcher};
use oxreact_types::native::{
    DialogRequest, NativeCall, NativeDispatcher, NativeEvents, NativeHost, WindowOp,
};
use tauri::{Emitter, Manager};

type Shared = Arc<tokio::sync::Mutex<Vec<String>>>;

#[tauri::command]
fn greet(full_name: String) -> String {
    format!("Hello, {full_name}!")
}

#[tauri::command]
async fn remember(state: tauri::State<'_, Shared>, item: String) -> Result<usize, String> {
    let mut lock = state.lock().await;
    lock.push(item);
    let shared = state.inner().clone();
    Ok(lock.len().max(Arc::strong_count(&shared).min(1)))
}

#[tauri::command]
async fn announce(app: tauri::AppHandle, session_id: String) -> Result<(), String> {
    app.emit("announced", serde_json::json!({ "session_id": session_id }))
        .map_err(|error| error.to_string())?;
    let count = app.state::<Shared>().lock().await.len();
    let blocking = tauri::async_runtime::spawn_blocking(move || count * 2)
        .await
        .map_err(|error| format!("join: {error}"))?;
    assert_eq!(blocking, count * 2);
    Ok(())
}

#[tauri::command]
async fn open_folder(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let path = app
        .dialog()
        .file()
        .add_filter("Julia Files", &["jl"])
        .add_filter("All Files", &["*"])
        .blocking_pick_file();
    Ok(path.map(|p| p.to_string()))
}

#[tauri::command(rename_all = "snake_case")]
fn echo(raw_value: u32) -> u32 {
    raw_value
}

#[tauri::command]
pub fn quit(window: tauri::Window) {
    let _ = window.destroy();
}

mod nested {
    #[tauri::command]
    pub fn status() -> tauri::Result<()> {
        Ok(())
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
struct Host {
    ops: Mutex<Vec<WindowOp>>,
    dialogs: Mutex<Vec<DialogRequest>>,
}

impl NativeHost for Host {
    fn window(&self, op: WindowOp) {
        self.ops.lock().unwrap().push(op);
    }
    fn dialog(&self, request: DialogRequest) -> Option<Vec<PathBuf>> {
        self.dialogs.lock().unwrap().push(request);
        Some(vec![PathBuf::from("/work/a.jl")])
    }
    fn open_external(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }
}

fn call(dispatcher: &dyn NativeDispatcher, command: &str, args: &str) -> Result<String, String> {
    let (send, receive) = mpsc::channel();
    dispatcher.invoke(
        NativeCall {
            module: "app".into(),
            command: command.into(),
            args: args.into(),
        },
        Box::new(move |result| send.send(result).unwrap()),
    );
    receive
        .recv_timeout(Duration::from_secs(10))
        .expect("a reply")
}

#[test]
fn tauri_commands_run_as_a_native_module() {
    let dispatcher = dispatcher([Module::new("app").manage(Shared::default()).commands(
        oxreact_tauri::generate_handler![
            greet,
            remember,
            announce,
            open_folder,
            echo,
            quit,
            nested::status
        ],
    )]);
    let host = Arc::new(Host::default());
    dispatcher.start(host.clone(), &["app".into()]);
    let events = Arc::new(Events::default());
    dispatcher.attach(events.clone());

    assert_eq!(
        call(&*dispatcher, "greet", r#"{"fullName":"Ada"}"#),
        Ok(r#""Hello, Ada!""#.into())
    );
    assert_eq!(
        call(&*dispatcher, "remember", r#"{"item":"x"}"#),
        Ok("1".into())
    );
    assert_eq!(
        call(&*dispatcher, "announce", r#"{"sessionId":"s1"}"#),
        Ok("null".into())
    );
    assert_eq!(
        events.0.lock().unwrap().as_slice(),
        [(
            "announced".to_string(),
            r#"{"session_id":"s1"}"#.to_string()
        )]
    );
    assert_eq!(
        call(&*dispatcher, "open_folder", "{}"),
        Ok(r#""/work/a.jl""#.into())
    );
    // "All Files" (`*`) means no filter on Oxreact.
    assert!(matches!(
        host.dialogs.lock().unwrap().as_slice(),
        [DialogRequest::PickFiles { filters, multiple: false, .. }] if filters.is_empty()
    ));
    assert_eq!(
        call(&*dispatcher, "echo", r#"{"raw_value":7}"#),
        Ok("7".into())
    );
    assert_eq!(call(&*dispatcher, "status", "{}"), Ok("null".into()));
    assert_eq!(call(&*dispatcher, "quit", "{}"), Ok("null".into()));
    assert_eq!(host.ops.lock().unwrap().as_slice(), [WindowOp::Close]);
}

/// A menu built as Tauri apps build theirs, generic over the runtime.
mod app_menu {
    use tauri::menu::{
        AboutMetadata, CheckMenuItemBuilder, Menu, MenuBuilder, MenuItemBuilder,
        PredefinedMenuItem, SubmenuBuilder,
    };
    use tauri::{AppHandle, Emitter, Manager, Runtime};

    pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
        let file = SubmenuBuilder::new(app, "File")
            .item(
                &MenuItemBuilder::with_id("cmd:file.open", format!("Open{}", "\u{2026}"))
                    .accelerator("CmdOrCtrl+O")
                    .build(app)?,
            )
            .separator()
            .item(&PredefinedMenuItem::quit(app, Some("Exit"))?)
            .build()?;
        let edit = SubmenuBuilder::new(app, "Edit")
            .item(&PredefinedMenuItem::undo(app, None)?)
            .item(&PredefinedMenuItem::copy(app, None)?)
            // macOS-only items are left out.
            .item(&PredefinedMenuItem::services(app, None)?)
            .item(
                &CheckMenuItemBuilder::with_id("cmd:wrap", "Word Wrap")
                    .checked(true)
                    .build(app)?,
            )
            .build()?;
        let help = SubmenuBuilder::new(app, "Help")
            .item(
                &MenuItemBuilder::with_id("url:https://example.org/docs", "Documentation")
                    .build(app)?,
            )
            .item(&PredefinedMenuItem::about(
                app,
                Some("About Demo"),
                Some(AboutMetadata {
                    name: Some("Demo".into()),
                    version: Some("1.0.0".into()),
                    ..Default::default()
                }),
            )?)
            .build()?;
        MenuBuilder::new(app)
            .item(&file)
            .item(&edit)
            .item(&help)
            .build()
    }

    pub fn on_menu_event<R: Runtime>(app: &AppHandle<R>, id: &str) {
        use tauri_plugin_opener::OpenerExt;
        if let Some(url) = id.strip_prefix("url:") {
            app.opener().open_url(url, None::<&str>).unwrap();
        } else if let Some(command) = id.strip_prefix("cmd:")
            && let Some(window) = app.get_webview_window("main")
        {
            window.emit("menu-command", command).unwrap();
        }
    }
}

#[test]
fn tauri_menus_build_set_and_route_their_commands() {
    use oxreact_types::native::{AboutInfo, Menu, MenuItem, MenuRole};

    let (opened, urls) = mpsc::channel();
    struct Opener(Mutex<mpsc::Sender<String>>, Host);
    impl NativeHost for Opener {
        fn window(&self, op: WindowOp) {
            self.1.window(op);
        }
        fn dialog(&self, request: DialogRequest) -> Option<Vec<PathBuf>> {
            self.1.dialog(request)
        }
        fn open_external(&self, url: &str) -> Result<(), String> {
            self.0.lock().unwrap().send(url.into()).unwrap();
            Ok(())
        }
    }
    let dispatcher = dispatcher([Module::new("app")
        .setup(|app| {
            let handle = tauri::AppHandle::from_native(app.clone());
            let menu = app_menu::build(&handle).unwrap();
            handle.set_menu(menu).unwrap();
        })
        .on_menu(|app, id| {
            app_menu::on_menu_event(&tauri::AppHandle::from_native(app.clone()), id)
        })]);
    let host = Arc::new(Opener(Mutex::new(opened), Host::default()));
    dispatcher.start(host.clone(), &["app".into()]);
    let events = Arc::new(Events::default());
    dispatcher.attach(events.clone());

    let expected = Menu {
        items: vec![
            MenuItem::submenu(
                "File",
                vec![
                    MenuItem::command("cmd:file.open", "Open\u{2026}")
                        .with_accelerator("CmdOrCtrl+O"),
                    MenuItem::Separator,
                    MenuItem::Role {
                        role: MenuRole::Quit,
                        label: Some("Exit".into()),
                        accelerator: None,
                    },
                ],
            ),
            MenuItem::submenu(
                "Edit",
                vec![
                    MenuItem::role(MenuRole::Undo),
                    MenuItem::role(MenuRole::Copy),
                    MenuItem::Command {
                        id: "cmd:wrap".into(),
                        label: "Word Wrap".into(),
                        accelerator: None,
                        enabled: true,
                        checked: Some(true),
                    },
                ],
            ),
            MenuItem::submenu(
                "Help",
                vec![
                    MenuItem::command("url:https://example.org/docs", "Documentation"),
                    MenuItem::Role {
                        role: MenuRole::About(AboutInfo {
                            name: Some("Demo".into()),
                            version: Some("1.0.0".into()),
                            ..AboutInfo::default()
                        }),
                        label: Some("About Demo".into()),
                        accelerator: None,
                    },
                ],
            ),
        ],
    };
    assert_eq!(
        host.1.ops.lock().unwrap().as_slice(),
        [WindowOp::SetMenu(Some(expected))]
    );

    dispatcher.menu("cmd:file.open");
    dispatcher.menu("url:https://example.org/docs");
    assert_eq!(
        urls.recv_timeout(Duration::from_secs(10)).unwrap(),
        "https://example.org/docs"
    );
    for _ in 0..200 {
        if !events.0.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        events.0.lock().unwrap().as_slice(),
        [("menu-command".to_string(), r#""file.open""#.to_string())]
    );
}

#[test]
fn labeled_windows_share_commands_and_keep_their_native_identity() {
    use oxreact_native::{AppWindowId, WindowOptions};
    use oxreact_types::native::OpenWindowReply;
    struct LabeledHost {
        label: &'static str,
        ops: Host,
        opens: mpsc::Sender<(WindowOptions, OpenWindowReply)>,
    }
    impl NativeHost for LabeledHost {
        fn label(&self) -> Option<&str> {
            Some(self.label)
        }
        fn open_window(&self, options: WindowOptions, reply: OpenWindowReply) {
            self.opens.send((options, reply)).unwrap();
        }
        fn window(&self, op: WindowOp) {
            self.ops.window(op);
        }
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            None
        }
        fn open_external(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }
    let (opens, opened) = mpsc::channel();
    let host = |label| {
        Arc::new(LabeledHost {
            label,
            ops: Host::default(),
            opens: opens.clone(),
        })
    };
    let root = dispatcher([Module::new("app").commands(tauri::generate_handler![quit])]);
    let primary = host("workbench");
    root.start(primary.clone(), &["app".into()]);
    let app = tauri::AppHandle::from_native(root.app().clone());
    let invalid =
        tauri::WebviewWindowBuilder::new(&app, "has spaces", tauri::WebviewUrl::App("edit".into()));
    assert_eq!(
        invalid.build().unwrap_err().to_string(),
        "invalid window label"
    );
    let editor = host("editor");
    let id = AppWindowId(2.try_into().unwrap());
    let child_dispatch = root.bind_window(id, editor.clone()).unwrap();
    let builder =
        tauri::WebviewWindowBuilder::new(&app, "editor", tauri::WebviewUrl::App("edit".into()))
            .title("Editor")
            .inner_size(320.0, 240.0)
            .resizable(false);
    let build = std::thread::spawn(move || builder.build());
    let (options, reply) = opened.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        options,
        WindowOptions {
            label: Some("editor".into()),
            url: Some("edit".into()),
            title: Some("Editor".into()),
            width: Some(320),
            height: Some(240),
            resizable: Some(false)
        }
    );
    reply(Ok(id));
    let window = build.join().unwrap().unwrap();
    assert_eq!(app.current_window().label(), "workbench");
    assert_eq!(window.label(), "editor");
    let parent_events = Arc::new(Events::default());
    root.attach(parent_events.clone());
    let child_events = Arc::new(Events::default());
    child_dispatch.attach(child_events.clone());
    app.emit("both", 1).unwrap();
    app.emit_to("editor", "draft", 2).unwrap();
    assert_eq!(child_events.0.lock().unwrap().len(), 2);
    assert_eq!(
        *parent_events.0.lock().unwrap(),
        *child_events.0.lock().unwrap()
    );
    assert_eq!(
        child_events.0.lock().unwrap()[1],
        (
            "\0tauri:draft".into(),
            r#"[{"kind":"AnyLabel","label":"editor"},2]"#.into()
        )
    );
    app.get_webview_window("editor")
        .unwrap()
        .set_title("Notes")
        .unwrap();
    window.close().unwrap();
    call(&*child_dispatch, "quit", "{}").unwrap();
    assert_eq!(
        *editor.ops.ops.lock().unwrap(),
        [
            WindowOp::SetTitle("Notes".into()),
            WindowOp::RequestClose,
            WindowOp::Close
        ]
    );
    assert!(primary.ops.ops.lock().unwrap().is_empty());
    child_dispatch.detach();
    assert!(app.get_webview_window("editor").is_none());
    let replacement = host("editor");
    let _live = root
        .bind_window(AppWindowId(3.try_into().unwrap()), replacement.clone())
        .unwrap();
    window.destroy().unwrap();
    assert!(replacement.ops.ops.lock().unwrap().is_empty());
}

oxreact_native::__with_types! {
    (
        #[test]
        fn tauri_wrappers_describe_their_native_wire_signatures() {
            let module = Module::new("port").commands(oxreact_tauri::generate_handler![
                remember, announce, echo, nested::status
            ]);
            let output = oxreact_native::types::describe(vec![module], &["port".into()]).unwrap();
            let commands = &output.modules["port"];
            assert_eq!(commands["remember"].arguments.keys().collect::<Vec<_>>(), ["item"]);
            assert_eq!(commands["remember"].result, "number");
            assert_eq!(commands["announce"].arguments.keys().collect::<Vec<_>>(), ["sessionId"]);
            assert_eq!(commands["echo"].arguments.keys().collect::<Vec<_>>(), ["raw_value"]);
            assert_eq!(commands["status"].result, "null");
            assert!(commands["status"].error.is_some());
        }
    ) ()
}

#[test]
fn single_instance_gives_the_enabled_tauri_core_the_forwarded_operands() {
    use oxreact_native::{Activation, ActivationSource, OpenTarget, bridge::ShellEvent};

    let (sender, receiver) = mpsc::channel();
    let module =
        tauri::single_instance::on_second_launch(Module::new("app"), move |app, launch| {
            app.main_window().set_focus().unwrap();
            sender.send(launch.clone()).unwrap();
        });
    let dispatcher = dispatcher([module]);
    let host = Arc::new(Host::default());
    let mut launch = Activation {
        id: 1,
        source: ActivationSource::Initial,
        argv: vec!["demo://open".into()],
        targets: vec![OpenTarget::Url("demo://open".into())],
        cwd: Some(std::env::temp_dir()),
    };
    dispatcher.start(host.clone(), &["app".into()]);
    assert!(!dispatcher.shell_event(&ShellEvent::Activation(launch.clone())));
    launch.source = ActivationSource::Desktop;
    assert!(!dispatcher.shell_event(&ShellEvent::Activation(launch.clone())));
    launch.source = ActivationSource::SecondLaunch;
    for id in [2, 3] {
        launch.id = id;
        assert!(dispatcher.shell_event(&ShellEvent::Activation(launch.clone())));
        assert_eq!(receiver.try_recv().unwrap(), launch);
        launch.argv.clear();
        launch.targets.clear();
    }
    assert!(receiver.try_recv().is_err());
    assert!(matches!(
        host.ops.lock().unwrap().as_slice(),
        [WindowOp::Focus, WindowOp::Focus]
    ));
}

#[test]
fn tauri_tray_builder_uses_the_window_menu_and_refuses_to_block_the_event_loop() {
    use oxreact_native::bridge::{ShellReply, ShellRequest, ShellValue, TrayRequest};
    use std::sync::atomic::{AtomicBool, Ordering};
    struct TrayHost {
        on_loop: AtomicBool,
    }
    impl NativeHost for TrayHost {
        fn dialog(&self, _: DialogRequest) -> Option<Vec<PathBuf>> {
            None
        }
        fn window(&self, _: WindowOp) {}
        fn open_external(&self, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn is_event_loop_thread(&self) -> bool {
            self.on_loop.load(Ordering::Relaxed)
        }
        fn shell(&self, request: ShellRequest, reply: ShellReply) {
            let ShellRequest::Tray(TrayRequest::Create(options)) = request else {
                panic!("expected tray create")
            };
            assert_eq!(options.id, "sync");
            assert_eq!(options.tooltip, "Sync");
            assert_eq!(options.menu.items.len(), 1);
            reply(Ok(ShellValue::TrayHandle(37)));
        }
    }
    let (tx, rx) = mpsc::channel();
    let dispatcher = dispatcher([Module::new("app").setup(move |app| {
        tx.send(tauri::AppHandle::from_native(app.clone())).unwrap();
    })]);
    let host = Arc::new(TrayHost {
        on_loop: AtomicBool::new(false),
    });
    dispatcher.start(host.clone(), &["app".into()]);
    let app = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let make = || {
        let menu = tauri::menu::MenuBuilder::new(&app)
            .text("open", "Open")
            .build()
            .unwrap();
        tauri::tray::TrayIconBuilder::with_id("sync")
            .tooltip("Sync")
            .menu(&menu)
    };
    assert_eq!(make().build(&app).unwrap().handle(), 37);
    host.on_loop.store(true, Ordering::Relaxed);
    assert!(
        make()
            .build(&app)
            .unwrap_err()
            .to_string()
            .contains("event-loop callback")
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert_eq!(
        runtime.block_on(make().build_async(&app)).unwrap().handle(),
        37
    );
}
