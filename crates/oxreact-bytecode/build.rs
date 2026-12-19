// SPDX-License-Identifier: MIT
fn main() {
    // This crate also compiles the pack reader by path in tests and the
    // profiler. Only oxreact-compact's own build emits a static DOM table.
    println!("cargo:rustc-check-cfg=cfg(oxreact_dom_table)");
    // As a build dependency this is the compiler's own triple, independent
    // of the final application's TARGET.
    println!(
        "cargo:rustc-env=OXREACT_COMPILER_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}
