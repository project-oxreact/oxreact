// SPDX-License-Identifier: MIT
//! CI fixture. Perform real signing with a disposable certificate offline.
use std::{env, process::Command};

fn main() {
    let mut args: Vec<_> = env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "sign") {
        let start = args.iter().position(|arg| arg == "/tr").unwrap();
        assert_eq!(args[start + 1], "https://timestamp.invalid/fixture");
        assert_eq!(args[start + 2], "/td");
        assert_eq!(args[start + 3], "SHA256");
        args.drain(start..start + 4);
    }
    let result = Command::new(env::var_os("OX_TEST_SIGNTOOL").unwrap()).args(args).status().unwrap();
    std::process::exit(result.code().unwrap_or(1));
}
