// SPDX-License-Identifier: MIT
//! Build-time guard for the private DOM image in oxreact-compact.

#[path = "../../oxreact-compact/src/bytecode/seal.rs"]
mod seal;
pub use seal::{binding, canonical};

pub const COMPILER_TARGET: &str = env!("OXREACT_COMPILER_TARGET");

/// Never generate a directly loadable image for a cross build. A source
/// table remains available to the source-only runtime in that case.
pub fn native(host: &str, target: &str) -> bool {
    host == COMPILER_TARGET && target == host
}

/// The direct loader is audited for these exact wrapper and engine versions.
/// Cargo may otherwise independently update a transitive patch release.
pub fn check_pins(lock: &str) -> Result<(), String> {
    for (name, hash) in [
        (
            "rquickjs",
            "7a4dcc7db1e888829a16605ecec1c3a9a77aced8f768f2edd8206aabfeeef5eb",
        ),
        (
            "rquickjs-core",
            "4e1d41096cc0f517c0549e590c4aeca7ddde905b5e8db4a30b184210378f5bc5",
        ),
        (
            "rquickjs-sys",
            "a0204d8d85764c3e52c58764a91cfcd962d4f3eeb7cba6f37f570e86d4c3a940",
        ),
    ] {
        let package = format!("name = \"{name}\"");
        let checksum = format!("checksum = \"{hash}\"");
        let mut entries = lock
            .split("[[package]]")
            .filter(|s| s.trim_start().lines().next() == Some(&package));
        if !entries.next().is_some_and(|s| {
            s.lines().any(|l| l == "version = \"0.15.0\"")
                && s.lines().any(|l| {
                    l == r#"source = "registry+https://github.com/rust-lang/crates.io-index""#
                })
                && s.lines().any(|l| l == checksum)
        }) || entries.next().is_some()
        {
            return Err(format!(
                "unreviewed or ambiguous {name} dependency for native DOM bytecode"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_requires_matching_compiler_host_target_and_engine_sources() {
        let here = COMPILER_TARGET;
        assert!(native(here, here));
        assert!(!native(here, "other"));
        assert!(!native("other", here));
        assert!(!native("other", "other"));
        let lock = include_str!("../../../Cargo.lock");
        check_pins(lock).unwrap();
        for name in ["rquickjs", "rquickjs-core", "rquickjs-sys"] {
            let package = format!("name = \"{name}\"");
            let (before, after) = lock.split_once(&package).unwrap();
            for edit in [
                after.replacen("registry+", "other+", 1),
                after.replacen("0.15.0", "0.15.1", 1),
                after.replacen("checksum =", "missing =", 1),
            ] {
                assert!(check_pins(&format!("{before}{package}{edit}")).is_err());
            }
            assert!(check_pins(&format!("{lock}\n[[package]]\n{package}\n")).is_err());
        }
    }
}
