// SPDX-License-Identifier: MIT
//! The runtime's private, immutable DOM. Only the generated table can
//! supply a Native image. Validation of arbitrary data cannot mint one.

use super::{format, verified::Trusted};
use rquickjs::{Ctx, Error, Module};
use std::sync::OnceLock;

#[path = "seal.rs"]
mod seal;

#[derive(Clone, Copy)]
struct Entry<'a> {
    name: &'a str,
    source: &'a [u8],
    bytes: &'a [u8],
    binding: [u8; 32],
}

include!(concat!(env!("OUT_DIR"), "/dom.rs"));

const HOST: &str = env!("OXREACT_DOM_HOST");
const TARGET: &str = env!("OXREACT_DOM_TARGET");

fn validate(
    compiler: &str,
    host: &str,
    target: &str,
    descriptor: &str,
    entries: &[Entry<'_>],
) -> Result<(), String> {
    if compiler != host || host != target || target != TARGET || target.is_empty() {
        return Err("DOM bytecode requires a native build".into());
    }
    let produced: format::Descriptor = serde_json::from_str(descriptor)
        .map_err(|e| format!("invalid DOM compiler descriptor: {e}"))?;
    if produced != format::current() {
        return Err("incompatible DOM compiler descriptor".into());
    }
    if entries.is_empty() || entries.windows(2).any(|pair| pair[0].name >= pair[1].name) {
        return Err("invalid DOM module inventory".into());
    }
    for entry in entries {
        if !seal::canonical(entry.name)
            || entry.bytes.first() != Some(&format::FORMAT)
            || entry.bytes.len() > format::MAX_RECORD
            || entry.source.len() > format::MAX_RECORD
            || seal::binding(entry.name, entry.source, entry.bytes) != entry.binding
        {
            return Err(format!("invalid embedded DOM module {}", entry.name));
        }
    }
    Ok(())
}

// Check the complete table before admitting any module. Cache failures too.
// No pack, cache, caller-provided slice or VM object participates in this cell.
pub(super) fn check_table() -> Result<(), String> {
    static CHECK: OnceLock<Result<(), String>> = OnceLock::new();
    CHECK
        .get_or_init(|| validate(COMPILER, HOST, TARGET, DESCRIPTOR, TABLE))
        .clone()
}

fn lookup(name: &str) -> Option<&'static Entry<'static>> {
    TABLE
        .binary_search_by_key(&name, |entry| entry.name)
        .ok()
        .map(|index| &TABLE[index])
}

pub(crate) fn source(name: &str) -> Option<&'static [u8]> {
    lookup(name).map(|entry| entry.source)
}

// Private field, even to the parent. A 'static slice by itself is no
// evidence of provenance (a caller can leak an arbitrary Vec).
pub(super) struct Native(&'static Entry<'static>);

impl Native {
    pub(super) fn bytes(&self) -> &'static [u8] {
        self.0.bytes
    }
}

pub(crate) fn declare<'js>(ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Module<'js>> {
    check_table().map_err(|e| Error::new_loading_message(name, e))?;
    let entry = lookup(name).ok_or_else(|| Error::new_loading(name))?;
    Trusted::Native(Native(entry)).load(ctx)
}

#[cfg(test)]
#[path = "embedded_tests.rs"]
mod tests;
