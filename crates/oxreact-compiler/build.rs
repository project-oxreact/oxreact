// SPDX-License-Identifier: MIT
//! Keep experimental cache entries distinct even when several compiler
//! revisions share the workspace version. Never include absolute paths.

use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};
use walkdir::WalkDir;

fn main() {
    println!("cargo::rerun-if-changed=src");
    println!("cargo::rerun-if-changed=Cargo.toml");
    println!("cargo::rerun-if-changed=build.rs");
    let mut inputs = vec![PathBuf::from("Cargo.toml"), PathBuf::from("build.rs")];
    for item in WalkDir::new("src").sort_by_file_name() {
        let path = item.expect("compiler source directory").into_path();
        if path.extension().is_some_and(|ext| ext == "rs") && !path.ends_with("tests.rs") {
            inputs.push(path);
        }
    }

    let mut hash = Sha256::new();
    for input in inputs {
        let name = input.to_str().expect("source path").replace('\\', "/");
        let text = fs::read_to_string(&input)
            .expect("compiler source")
            .replace("\r\n", "\n");
        for part in [name, text] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
    }
    println!(
        "cargo::rustc-env=OXREACT_COMPILER_SHA256={:x}",
        hash.finalize()
    );
}
