// SPDX-License-Identifier: MIT
//! Content-addressed compiler cache. A file contains a length-prefixed JSON
//! header followed by unmodified QuickJS bytes. No VM reads cache data.

use crate::format::{self, Compiled, MAX_MANIFEST, MAX_RECORD, digest};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    key: String,
    imports: Vec<String>,
    checksum: String,
}

// Cover metadata too. A flipped but still valid UTF-8 import must cause a
// rebuild here, before the pack reaches the runtime's independent check.
fn checksum(key: &str, imports: &[String], bytes: &[u8]) -> String {
    digest(&serde_json::to_vec(&(key, imports, digest(bytes))).expect("JSON strings"))
}

fn read(path: &Path, key: &str) -> Option<Compiled> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut length = [0; 4];
    file.read_exact(&mut length).ok()?;
    let size = u32::from_le_bytes(length) as usize;
    if size > MAX_MANIFEST {
        return None;
    }
    let mut json = vec![0; size];
    file.read_exact(&mut json).ok()?;
    let header: Header = serde_json::from_slice(&json).ok()?;
    if header.key != key {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((MAX_RECORD + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty()
        || bytes.len() > MAX_RECORD
        || header.checksum != checksum(key, &header.imports, &bytes)
    {
        return None;
    }
    Some(Compiled {
        bytes,
        imports: header.imports,
    })
}

pub fn get_or_compile(
    cache: Option<&Path>,
    key: &str,
    name: &str,
    source: &[u8],
) -> Result<Compiled, String> {
    let Some(dir) = cache else {
        return format::compile(name, source);
    };
    let path = dir.join(format!("{key}.qbc-cache"));
    if let Some(hit) = read(&path, key) {
        return Ok(hit);
    }
    let module = format::compile(name, source)?;
    let json = serde_json::to_vec(&Header {
        key: key.into(),
        imports: module.imports.clone(),
        checksum: checksum(key, &module.imports, &module.bytes),
    })
    .map_err(|e| e.to_string())?;
    if json.len() > MAX_MANIFEST {
        return Err("oversized bytecode cache metadata".into());
    }
    let mut file = NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    file.write_all(&(json.len() as u32).to_le_bytes())
        .and_then(|_| file.write_all(&json))
        .and_then(|_| file.write_all(&module.bytes))
        .map_err(|e| e.to_string())?;
    file.persist(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(module)
}
