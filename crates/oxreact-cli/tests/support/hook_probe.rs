// SPDX-License-Identifier: MIT
// Compiled separately to exercise the same optimized policy read as a dist runtime.
#![forbid(unsafe_code)]
#[allow(dead_code)]
#[path = "../../../oxreact-types/src/pack/runtime_hooks.rs"]
mod runtime_hooks;
#[path = "v2_capability.rs"]
mod v2;

fn main() {
    println!("{:?}", runtime_hooks::RuntimeHooks::current());
}
