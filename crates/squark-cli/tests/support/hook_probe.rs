// SPDX-License-Identifier: MIT
// Compiled separately to exercise the same optimized policy read as a dist runtime.
#![forbid(unsafe_code)]
#[allow(dead_code)]
#[path = "../../../squark-types/src/pack/runtime_hooks.rs"]
mod runtime_hooks;

// runtime_hooks.rs places the v2 reader capability after its record. The
// real module needs the rest of the pack types, so the probe carries the same
// bytes; the test checks them against squark_types::pack::v2::CAPABILITY.
mod v2 {
    pub const CAPABILITY: &[u8; 8] = b"SQPKv2OK";
}

fn main() {
    println!("{:?}", runtime_hooks::RuntimeHooks::current());
}
