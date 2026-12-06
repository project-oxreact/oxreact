// SPDX-License-Identifier: MIT
// Compiled separately to exercise the same optimized policy read as a dist runtime.
#![forbid(unsafe_code)]
#[allow(dead_code)]
#[path = "../../../squark-types/src/pack/runtime_hooks.rs"]
mod runtime_hooks;

fn main() {
    println!("{:?}", runtime_hooks::RuntimeHooks::current());
}
