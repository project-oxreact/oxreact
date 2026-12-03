// SPDX-License-Identifier: MIT

use std::{
    env,
    path::Path,
    process::{Command, ExitCode},
    sync::{Arc, OnceLock},
    time::Duration,
};

use squark_types::{
    host::AppWindowId,
    native::{
        CloseRequest, Menu, MenuItem, NativeCall, NativeDispatcher, NativeEvents, NativeHost,
        NativeReply, WindowOp, WindowOptions,
    },
};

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
    }

    fn bind_window(
        &self,
        id: AppWindowId,
        host: Arc<dyn NativeHost>,
    ) -> Result<Arc<dyn NativeDispatcher>, String> {
        if id.0.get() == 3 {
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

    fn detach(&self) {
        eprintln!("native-fixture detach {}", self.id);
    }

    fn invoke(&self, call: NativeCall, reply: NativeReply) {
        assert_eq!(call.module, "fixture");
        let host = self.host.get().unwrap();
        match call.command.as_str() {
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
        self.host
            .get()
            .unwrap()
            .window(WindowOp::SetMenu(Some(Menu {
                items: vec![MenuItem::command(id, format!("Saved in {}", self.id))],
            })));
    }

    fn close_requested(&self) -> CloseRequest {
        if self.host.get().unwrap().label() == Some("editor") {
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
    if env::var_os("SQUARK_NATIVE_FIXTURE_CHILD").is_some() {
        return squark_host::runtime_main(Some(Arc::new(Fixture {
            id: AppWindowId::PRIMARY,
            host: OnceLock::new(),
        })));
    }
    if env::var("SQUARK_WINDOW_TESTS").as_deref() == Ok("1") {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let run = timeout::output(
            Command::new("node")
                .env("SQUARK_NATIVE_FIXTURE_CHILD", "1")
                .arg(fixtures.join("native-windows-driver.mjs"))
                .arg(env::current_exe().unwrap())
                .arg(fixtures.join("runtime-menu.sqpak")),
            Duration::from_secs(40),
        )
        .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    ExitCode::SUCCESS
}
