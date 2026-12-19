// SPDX-License-Identifier: MIT
//! Experimental, single-window runtime for Oxreact application packs.

mod desktop;

use std::{env, process::ExitCode};

use oxreact_types::pack::runtime_hooks::RuntimeHooks;

// Builders inspect the image without launching a potentially untrusted program.
#[cfg(not(feature = "developer-tools"))]
#[used]
pub static COMPACT_ABI: [u8; 32] = *b"OXREACT-COMPACT-QUICKJS-NG-0001-";

#[cfg(feature = "developer-tools")]
#[used]
pub static COMPACT_ABI: [u8; 32] = *b"OXREACT-COMPACT-QUICKJS-NG-0001!";

fn main() -> ExitCode {
    // Keep the marker reachable even with linker section GC and LTO.
    std::hint::black_box(&COMPACT_ABI);
    let policy = RuntimeHooks::current();
    match desktop::run(policy, env::args_os().skip(1)) {
        Ok(()) => {
            ExitCode::from(desktop::EXIT_CODE.load(std::sync::atomic::Ordering::Relaxed) as u8)
        }
        Err(error) => {
            eprintln!("oxreact-compact: {error}");
            ExitCode::FAILURE
        }
    }
}
