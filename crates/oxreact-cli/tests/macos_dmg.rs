// SPDX-License-Identifier: MIT
#![cfg(target_os = "macos")]

#[test]
fn build_verify_mount_and_reject_a_failed_upgrade() {
    let status = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/macos_dmg.py"
        ))
        .arg(env!("CARGO_BIN_EXE_oxreact"))
        .status()
        .unwrap();
    assert!(status.success());
}
