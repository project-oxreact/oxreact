// SPDX-License-Identifier: MIT
//! Shared by the native build script and the static table reader.
//! This checksum catches stale or swapped build outputs. The trusted
//! origin is the runtime build itself, never a hash supplied by a pack.

use sha2::{Digest, Sha256};

pub fn binding(name: &str, source: &[u8], bytecode: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"oxreact-static-dom-v1");
    for field in [name.as_bytes(), source, bytecode] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    hash.finalize().into()
}

pub fn canonical(name: &str) -> bool {
    name.strip_prefix("oxreact-runtime:///")
        .and_then(|s| s.strip_suffix(".js"))
        .is_some_and(|s| {
            s.split('/').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        })
}
