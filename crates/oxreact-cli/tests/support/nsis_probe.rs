// SPDX-License-Identifier: MIT
#![forbid(unsafe_code)]
#[allow(dead_code)]
#[path = "../../../oxreact-types/src/pack/runtime_hooks.rs"]
mod runtime_hooks;
#[path = "v2_capability.rs"]
mod v2;

fn main() {
    let policy = format!("{:?}", runtime_hooks::RuntimeHooks::current());
    println!("{policy}");
    let mut args = std::env::args_os().skip(1);
    if let Some(mode) = args.next() {
        if mode == "--hold" {
            let ready = args.next().unwrap();
            let ms: u64 = args.next().unwrap().to_str().unwrap().parse().unwrap();
            std::fs::write(ready, std::process::id().to_string()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(ms.min(40_000)));
        }
    } else if let Some(path) = std::env::var_os("OX_NSIS_RELAUNCH_RECEIPT") {
        std::fs::write(path, policy).unwrap();
    }
}
