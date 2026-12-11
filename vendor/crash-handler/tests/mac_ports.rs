// SPDX-License-Identifier: MIT OR Apache-2.0
// The port enumeration and crash callback come from this release's foreign_task test.
#![cfg(target_os = "macos")]
mod mach_port_probe;
use mach_port_probe::{install, port_counts};
use std::sync::atomic::AtomicBool;

#[test]
fn handler_replacement_releases_its_ports() {
    static INVOKED: AtomicBool = AtomicBool::new(false);
    drop(install(&INVOKED));
    let baseline = port_counts().0;
    for _ in 0..32 {
        drop(install(&INVOKED));
    }
    assert_eq!(
        port_counts().0,
        baseline,
        "replacement leaked Mach port names"
    );
}
