// SPDX-License-Identifier: MIT
//! Entry point for an app-linked, single-window runtime. Only the root
//! document receives the dispatcher. Child documents cannot inherit it.

use oxreact_assets::Pack;
use oxreact_native::crash::{self, CrashApp, CrashReports};
use oxreact_types::{
    native::{CloseRequest, DialogRequest, NativeDispatcher, NativeHost, WindowOp},
    pack::{MANIFEST_PATH, runtime_hooks::RuntimeHooks},
};
use std::time::Instant;
use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

type Dispatcher = Arc<dyn NativeDispatcher>;
type Sink = Box<dyn Fn(WindowOp) + Send + Sync>;
static APP: OnceLock<Dispatcher> = OnceLock::new();
static WINDOW: OnceLock<Sink> = OnceLock::new();
static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);
use crate::desktop::EXIT_CODE as CODE;

#[cfg(feature = "developer-tools")]
const ABI: &[u8; 32] = b"OXREACT-COMPACT-QUICKJS-NG-0001!";
#[cfg(not(feature = "developer-tools"))]
const ABI: &[u8; 32] = b"OXREACT-COMPACT-QUICKJS-NG-0001-";

/// Runs exactly once in the generated executable. Help and notices do not
/// start app services, attach events, or run setup callbacks.
pub fn runtime_main(dispatcher: Dispatcher) -> ExitCode {
    PROCESS_START.get_or_init(Instant::now);
    std::hint::black_box(ABI);
    if APP.set(dispatcher.clone()).is_err() {
        eprintln!("compact native runtime already initialized");
        return ExitCode::FAILURE;
    }
    let result = crate::desktop::run(RuntimeHooks::current(), std::env::args_os().skip(1));
    if STARTED.swap(false, Ordering::AcqRel) {
        dispatcher.exit();
    }
    if let Err(error) = result {
        eprintln!("oxreact-compact: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::from(CODE.load(Ordering::Relaxed) as u8)
}

#[doc(hidden)]
pub fn connect(sender: impl Fn(WindowOp) + Send + Sync + 'static) {
    let _ = WINDOW.set(Box::new(sender));
}

#[doc(hidden)]
pub fn allow_close() -> bool {
    !STARTED.load(Ordering::Acquire)
        || APP
            .get()
            .is_none_or(|app| app.close_requested() == CloseRequest::Allow)
}

#[doc(hidden)]
pub fn start(pack: &Pack) -> Result<Option<Dispatcher>, String> {
    let Some(dispatcher) = APP.get() else {
        return Ok(None);
    };
    let asset = pack
        .read_entry(MANIFEST_PATH)
        .map_err(|e| e.to_string())?
        .ok_or("missing application manifest")?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&asset.bytes).map_err(|e| e.to_string())?;
    let modules = manifest
        .pointer("/native/modules")
        .map(|v| serde_json::from_value::<Vec<String>>(v.clone()))
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let label = manifest
        .pointer("/window/label")
        .and_then(|s| s.as_str())
        .unwrap_or("main")
        .to_owned();
    if STARTED.swap(true, Ordering::AcqRel) {
        return Err("native host already started".into());
    }
    // Only native-linked apps carry the native report store. Configure it
    // before setup callbacks so they can acknowledge earlier runs.
    let reports = reports_for(&manifest, *PROCESS_START.get_or_init(Instant::now));
    let enabled = reports.directory().is_some();
    crash::configure(reports);
    if enabled {
        crash::install_hook();
    }
    dispatcher.start(Arc::new(Host { label }), &modules);
    let enabled = dispatcher.modules();
    if let Some(module) = modules.iter().find(|name| !enabled.contains(name)) {
        return Err(format!(
            "app runtime does not contain enabled native module {module}"
        ));
    }
    Ok(Some(dispatcher.clone()))
}

struct Host {
    label: String,
}

impl NativeHost for Host {
    fn label(&self) -> Option<&str> {
        Some(&self.label)
    }
    fn window(&self, op: WindowOp) {
        if let WindowOp::Exit(code) = &op {
            CODE.store(*code, Ordering::Relaxed);
        }
        if let Some(send) = WINDOW.get() {
            send(op);
        }
    }
    fn dialog(&self, request: DialogRequest) -> Option<Vec<PathBuf>> {
        WINDOW.get()?;
        oxreact_desktop::system_dialog(request)
    }
    fn open_external(&self, value: &str) -> Result<(), String> {
        if WINDOW.get().is_none() {
            return Err("external URLs require a window".into());
        }
        oxreact_desktop::open_external_url(value).map_err(|error| error.message)
    }
}

fn reports_for(manifest: &serde_json::Value, start: Instant) -> CrashReports {
    let name = manifest["app_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("oxreact-compact");
    let identifier = manifest
        .pointer("/distribution/identifier")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(name);
    let directory = (manifest["crashReports"] != false)
        .then(|| crate::bridge::crash_directory(identifier))
        .flatten();
    CrashReports::new(
        directory,
        CrashApp {
            name: name.to_owned(),
            identifier: identifier.to_owned(),
            version: manifest
                .pointer("/distribution/version")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
        },
        start,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reports_honor_manifest_opt_out_and_distribution_identity() {
        let manifest = json!({
            "app_name": "Notes", "crashReports": false,
            "distribution": {"identifier": "org.example.notes", "version":"1.2.3"}
        });
        let reports = reports_for(&manifest, Instant::now());
        assert!(reports.directory().is_none());
        assert_eq!(reports.app().name, "Notes");
        assert_eq!(reports.app().identifier, "org.example.notes");
        assert_eq!(reports.app().version.as_deref(), Some("1.2.3"));
        let fallback = reports_for(
            &json!({"app_name":"Notes","crashReports":false}),
            Instant::now(),
        );
        assert_eq!(fallback.app().identifier, "Notes");
    }
}
