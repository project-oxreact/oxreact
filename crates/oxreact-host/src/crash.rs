// SPDX-License-Identifier: MIT
use oxreact_native::crash::{self, CrashApp, CrashReports};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
static STARTED: AtomicBool = AtomicBool::new(false);
pub(crate) fn start() {
    crash::install_hook();
    STARTED.store(true, Ordering::Release);
}
pub(crate) fn configure(pack: &oxreact_assets::Pack) -> Result<(), crate::HostError> {
    if !STARTED.load(Ordering::Acquire) || crash::current().is_some() {
        return Ok(());
    }
    let manifest = crate::document::manifest(pack)?.unwrap_or_default();
    let name = manifest["app_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("oxreact-runtime");
    let identifier = manifest
        .pointer("/distribution/identifier")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(name);
    let version = manifest
        .pointer("/distribution/version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let directory = (manifest["crashReports"] != false)
        .then(|| oxreact_js::app_data_directory(identifier))
        .flatten()
        .map(|p| p.join("crashes"));
    crash::configure(CrashReports::new(
        directory,
        CrashApp {
            name: name.into(),
            identifier: identifier.into(),
            version,
        },
        crate::process_start(),
    ));
    Ok(())
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Thread {
    Main,
    Document,
    Render,
    WorkerPool,
    Io,
    WebWorker,
    Native,
}

pub(crate) fn inject(
    thread: Thread,
    tasks: &std::sync::mpsc::Sender<oxreact_js::document::DocumentTask>,
) -> Result<Value, crate::HostError> {
    match thread {
        Thread::Main => crash::panic_for_test(),
        // In a headless session the main thread also owns the renderer.
        Thread::Render => crash::in_thread("render", crash::panic_for_test),
        Thread::Document | Thread::WebWorker => {
            let (accepted, rx) = std::sync::mpsc::channel();
            tasks
                .send(oxreact_js::document::DocumentTask::CrashForTest {
                    worker: matches!(thread, Thread::WebWorker),
                    accepted,
                })
                .map_err(|_| crate::failure("ThreadError", "document closed"))?;
            if rx.recv_timeout(std::time::Duration::from_secs(2)) != Ok(true) {
                return Err(crate::failure(
                    "ThreadError",
                    "no live worker accepted the request",
                ));
            }
        }
        Thread::WorkerPool => {
            rayon::spawn(|| crash::in_thread("worker-pool", crash::panic_for_test))
        }
        Thread::Io | Thread::Native => {
            let rt = oxreact_native::shared_runtime()
                .ok_or_else(|| crate::failure("ThreadError", "I/O pool unavailable"))?;
            if matches!(thread, Thread::Io) {
                rt.spawn(async { crash::panic_for_test() });
            } else {
                rt.spawn_blocking(|| crash::in_thread("native", crash::panic_for_test));
            }
        }
    }
    Ok(serde_json::json!({"ok":true}))
}
