// SPDX-License-Identifier: MIT

use std::{
    env,
    path::Path,
    process::{Command, ExitCode},
    sync::{Arc, OnceLock},
    time::Duration,
};

use oxreact_types::{
    host::AppWindowId,
    native::{
        CloseRequest, Menu, MenuItem, NativeCall, NativeDispatcher, NativeEvents, NativeHost,
        NativeReply, WindowOp, WindowOptions,
    },
};

#[cfg(target_os = "macos")]
#[path = "support/appkit_menu.rs"]
mod appkit_menu;

#[path = "support/timeout.rs"]
mod timeout;

struct Fixture {
    id: AppWindowId,
    host: OnceLock<Arc<dyn NativeHost>>,
}

impl NativeDispatcher for Fixture {
    fn start(&self, host: Arc<dyn NativeHost>, _: &[String]) {
        self.host.set(host).unwrap();
        eprintln!("native-fixture start {}", self.id);
        #[cfg(target_os = "macos")]
        if env::var_os("OXREACT_APPKIT_STARTUP_PROBE").is_some() {
            appkit_menu::run_startup_probe();
        }
    }

    fn bind_window(
        &self,
        id: AppWindowId,
        host: Arc<dyn NativeHost>,
    ) -> Result<Arc<dyn NativeDispatcher>, String> {
        if id.0.get() == 3 && env::var_os("OXREACT_APPKIT_FIXTURE").is_none() {
            return Err("fixture child startup failed".into());
        }
        Ok(Arc::new(Self {
            id,
            host: OnceLock::from(host),
        }))
    }

    fn modules(&self) -> Vec<String> {
        vec!["fixture".into()]
    }

    fn attach(&self, _: Arc<dyn NativeEvents>) {
        assert!(self.host.get().is_some());
        eprintln!("native-fixture attach {}", self.id);
    }

    #[cfg(target_os = "macos")]
    fn shell_event(&self, event: &oxreact_types::native::ShellEvent) -> bool {
        if env::var_os("OXREACT_APPKIT_ACTIVATION_PROBE").is_some()
            && let oxreact_types::native::ShellEvent::Activation(open) = event
        {
            eprintln!("native-fixture activation {}", open.id);
            return true;
        }
        false
    }

    fn detach(&self) {
        eprintln!("native-fixture detach {}", self.id);
    }

    fn invoke(&self, call: NativeCall, reply: NativeReply) {
        assert_eq!(call.module, "fixture");
        let host = self.host.get().unwrap();
        match call.command.as_str() {
            #[cfg(target_os = "macos")]
            "appkit" => appkit_menu::invoke(&call.args, reply),
            "owner" => reply(Ok(self.id.to_string())),
            "create" => {
                let args: serde_json::Value = serde_json::from_str(&call.args).unwrap();
                host.open_window(
                    WindowOptions {
                        label: Some(args["label"].as_str().unwrap().into()),
                        title: Some("Native child".into()),
                        width: Some(192),
                        height: Some(144),
                        ..Default::default()
                    },
                    Box::new(move |result| {
                        reply(
                            result
                                .map(|id| id.to_string())
                                .map_err(|error| serde_json::to_string(&error).unwrap()),
                        )
                    }),
                );
            }
            _ => panic!("unknown fixture command"),
        }
    }

    fn menu(&self, id: &str) {
        eprintln!("native-fixture menu {} {id}", self.id);
        #[cfg(target_os = "macos")]
        if env::var_os("OXREACT_APPKIT_STARTUP_PROBE").is_some() {
            self.host.get().unwrap().window(WindowOp::Close);
            return;
        }
        #[cfg(target_os = "macos")]
        if id == "checked" && env::var_os("OXREACT_APPKIT_FIXTURE").is_some() {
            return;
        }
        self.host
            .get()
            .unwrap()
            .window(WindowOp::SetMenu(Some(Menu {
                items: vec![MenuItem::command(id, format!("Saved in {}", self.id))],
            })));
    }

    fn close_requested(&self) -> CloseRequest {
        if self.host.get().unwrap().label() == Some("editor") {
            eprintln!("native-fixture veto {}", self.id);
            CloseRequest::Prevent
        } else {
            CloseRequest::Allow
        }
    }

    fn exit(&self) {
        eprintln!("native-fixture exit {}", self.id);
    }
}

fn main() -> ExitCode {
    if env::var_os("OXREACT_NATIVE_FIXTURE_CHILD").is_some() {
        return oxreact_host::runtime_main(Some(Arc::new(Fixture {
            id: AppWindowId::PRIMARY,
            host: OnceLock::new(),
        })));
    }
    #[cfg(target_os = "macos")]
    if env::var("OXREACT_APPKIT_TESTS").as_deref() == Ok("1")
        || env::var("OXREACT_WINDOW_TESTS").as_deref() == Ok("1")
    {
        let pack = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-menu.oxpak");
        let run = timeout::output(
            Command::new(env::current_exe().unwrap())
                .env("OXREACT_NATIVE_FIXTURE_CHILD", "1")
                .env("OXREACT_APPKIT_STARTUP_PROBE", "1")
                .arg(pack),
            Duration::from_secs(25),
        )
        .unwrap();
        let log = String::from_utf8_lossy(&run.stderr);
        assert!(
            run.status.success()
                && log.contains("native-fixture menu 1 file.save")
                && log.contains("native-fixture menu 2 file.save")
                && log.contains("native-fixture exit 1"),
            "{log}"
        );
        println!("{log}");
    }
    if env::var("OXREACT_WINDOW_TESTS").as_deref() == Ok("1") {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let drivers = [
            "native-windows-driver.mjs",
            #[cfg(windows)]
            "win32-menu-driver.mjs",
            #[cfg(target_os = "macos")]
            "appkit-menu-driver.mjs",
        ];
        for driver in drivers {
            let run = timeout::output(
                Command::new("node")
                    .env("OXREACT_NATIVE_FIXTURE_CHILD", "1")
                    .arg(fixtures.join(driver))
                    .arg(env::current_exe().unwrap())
                    .arg(fixtures.join("runtime-menu.oxpak")),
                Duration::from_secs(40),
            )
            .unwrap();
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }
    ExitCode::SUCCESS
}
