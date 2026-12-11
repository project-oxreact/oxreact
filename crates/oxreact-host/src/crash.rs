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
