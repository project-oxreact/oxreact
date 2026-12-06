// SPDX-License-Identifier: MIT

pub(crate) mod activation;
pub(crate) mod instance;
pub(crate) mod launches;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod notifications;
#[cfg(target_os = "linux")]
pub(crate) mod shortcuts;
#[cfg(any(target_os = "macos", windows))]
#[path = "shell/shortcuts/desktop.rs"]
pub(crate) mod shortcuts;
#[cfg(target_os = "linux")]
pub(crate) mod tray;
#[cfg(any(target_os = "macos", windows))]
#[path = "shell/tray/desktop.rs"]
pub(crate) mod tray;
mod tray_common;

/// Re-run one protocol test on an isolated session bus without service activation.
#[cfg(all(test, target_os = "linux"))]
fn private_bus(name: &str) -> bool {
    use std::{path::Path, process::Command};
    const CHILD: &str = "SQUARK_TEST_PRIVATE_SHELL_BUS";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return true;
    }
    if Command::new("dbus-run-session")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("private shell bus test requires dbus-run-session");
        return false;
    }
    let out = Command::new("timeout")
        .args(["25s", "dbus-run-session", "--config-file"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/notifications-bus.conf"))
        .arg("--")
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, name)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    false
}
