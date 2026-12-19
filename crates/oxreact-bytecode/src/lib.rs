// SPDX-License-Identifier: MIT
//! Experimental build-time QuickJS-ng compiler.

#[path = "../../oxreact-compact/src/bytecode/format.rs"]
mod format;
pub use format::{abi_marker, descriptor};
pub mod dom;

/// Compile an embedded module without evaluating its code or imports.
pub fn compile_module(name: &str, source: &[u8]) -> Result<Vec<u8>, String> {
    Ok(format::compile(name, source)?.bytes)
}

mod cache;
mod entries;
pub mod transform;

use format::{MANIFEST, MAX_MANIFEST, MAX_MODULES, Manifest, PREFIX, Record, digest};
use oxreact_types::pack::is_valid_pack_path;
use std::{collections::BTreeMap, fs, path::Path};
use walkdir::WalkDir;

/// Absolute pack paths paired with their contents. Keep the input sources.
pub type Extras = Vec<(String, Vec<u8>)>;

/// Compile the final directory, including chunks only reached by dynamic
/// imports or workers. The document and classic scripts keep their original
/// execution path. Only the realm's module loader consumes the sidecars.
pub fn precompile(web_dir: &Path, entry_html: &str) -> Result<Extras, String> {
    build(web_dir, entry_html, None)
}

/// As above, with an explicit persistent cache outside of the app's assets.
/// Cache hits are data only. The runtime must still recompile and compare.
pub fn precompile_cached(
    web_dir: &Path,
    entry_html: &str,
    cache_dir: &Path,
) -> Result<Extras, String> {
    let root = web_dir.canonicalize().map_err(|e| e.to_string())?;
    fs::create_dir_all(cache_dir).map_err(|e| e.to_string())?;
    let cache = cache_dir.canonicalize().map_err(|e| e.to_string())?;
    if cache.starts_with(&root) {
        return Err("bytecode cache must be outside web directory".into());
    }
    build(&root, entry_html, Some(&cache))
}

fn build(web_dir: &Path, entry_html: &str, cache: Option<&Path>) -> Result<Extras, String> {
    let entry = format!("/{}", entry_html.strip_prefix('/').unwrap_or(entry_html));
    if !is_valid_pack_path(&entry) || format::reserved(&entry) {
        return Err(format!("invalid compact entry {entry}"));
    }
    let mut files = BTreeMap::new();
    let mut html = None;
    for item in WalkDir::new(web_dir)
        .sort_by_file_name()
        .follow_links(false)
    {
        let item = item.map_err(|e| e.to_string())?;
        if item.depth() == 0 {
            continue;
        }
        let path = item.path();
        let relative = path.strip_prefix(web_dir).map_err(|e| e.to_string())?;
        let name = format!(
            "/{}",
            relative
                .to_str()
                .ok_or("non-UTF-8 pack path")?
                .replace(std::path::MAIN_SEPARATOR, "/")
        );
        if !is_valid_pack_path(&name) || format::reserved(&name) {
            return Err(format!("invalid or reserved compact path {name}"));
        }
        if !item.file_type().is_file() {
            continue;
        }
        if name == entry {
            html = Some(fs::read_to_string(path).map_err(|e| format!("{entry}: {e}"))?);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("js") || e.eq_ignore_ascii_case("mjs"))
        {
            if files.len() >= MAX_MODULES {
                return Err("too many compact modules".into());
            }
            files.insert(format::module_url(&name), (name, path.to_owned()));
        }
    }
    let html = html.ok_or_else(|| format!("missing compact entry {entry}"))?;
    let entries = entries::external_modules(&entry, &html)?;
    // Search and fragment are part of module identity. Never reuse a
    // bytecode image compiled for another URL, even for the same asset.
    for name in &entries {
        if !files.contains_key(name) {
            let asset = files
                .get(format::url_path(name))
                .ok_or_else(|| format!("missing external entry module {name}"))?
                .clone();
            if files.len() >= MAX_MODULES {
                return Err("too many compact modules".into());
            }
            files.insert(name.clone(), asset);
        }
    }
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mut manifest = Manifest {
        schema: 1,
        descriptor: format::current(),
        entry_html: entry,
        entry_modules: entries,
        capabilities: vec!["full-compact".into()],
        root_owner: "react".into(),
        fallback: "source-required".into(),
        modules: Vec::new(),
    };
    let mut extras = Vec::new();
    let mut total = 0;
    for (url, (source_path, path)) in files {
        if fs::metadata(&path).map_err(|e| e.to_string())?.len() > format::MAX_RECORD as u64 {
            return Err(format!("oversized module {url}"));
        }
        let source = fs::read(&path).map_err(|e| format!("{url}: {e}"))?;
        format::check_size(&mut total, source.len())?;
        let source_sha256 = digest(&source);
        let cache_key = format::cache_key(&url, &source_sha256);
        let compiled = cache::get_or_compile(cache, &cache_key, &url, &source)?;
        format::check_size(&mut total, compiled.bytes.len())?;
        let id = digest(url.as_bytes());
        let artifact = format!("{PREFIX}{id}.qbc");
        manifest.modules.push(Record {
            id,
            source_path: (source_path != url).then_some(source_path),
            url,
            imports: compiled.imports,
            artifact: artifact.clone(),
            source_bytes: source.len() as u64,
            source_sha256,
            bytecode_bytes: compiled.bytes.len() as u64,
            bytecode_sha256: digest(&compiled.bytes),
            cache_key,
        });
        extras.push((artifact, compiled.bytes));
    }
    let json = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    if json.len() > MAX_MANIFEST {
        return Err("oversized compact manifest".into());
    }
    extras.push((MANIFEST.into(), json));
    Ok(extras)
}
