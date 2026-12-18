// SPDX-License-Identifier: MIT

//! The inventory of V8 dependencies that remain behind the engine-neutral
//! realm boundary, grouped by the subsystems the compact-engine roadmap's M1
//! names. It reads source only, so it runs without V8 or a window.
//!
//! `OXREACT_V8_INVENTORY=<path>` also writes the report as JSON, and
//! `OXREACT_V8_INVENTORY_ROOT=<dir>` scans another copy of this crate, such
//! as an older revision. docs/aot-engine.md shows the numbers and commands.
//!
//! Two measures: `uses` counts `v8::` paths, and `scopes` counts mentions of
//! `PinScope`, the V8 handle scope every engine-coupled function takes.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::json;

/// Every source file, by path prefix, mapped to the subsystem it belongs to.
/// A new file must be classified here; the first matching prefix wins.
const SUBSYSTEMS: &[(&str, &str)] = &[
    ("src/realm.rs", "contract"),
    ("src/v8_realm.rs", "v8 adapter"),
    ("src/lib.rs", "process and isolate"),
    ("src/crash.rs", "process and isolate"),
    ("src/shutdown.rs", "shutdown"),
    ("src/task_loop.rs", "tasks and jobs"),
    ("src/rejections.rs", "tasks and jobs"),
    ("src/errors.rs", "errors"),
    ("src/loader.rs", "module loading"),
    ("src/module_cache.rs", "module loading"),
    ("src/bootstrap.rs", "module loading"),
    ("src/worker.rs", "workers"),
    ("src/broadcast.rs", "workers"),
    ("src/clone_value.rs", "structured clone"),
    ("src/storage", "storage"),
    ("src/idb_coordinator.rs", "storage"),
    ("src/data.rs", "storage"),
    ("src/native", "native calls"),
    ("src/wasm.rs", "webassembly"),
    ("src/inspector", "inspection"),
    ("src/network.rs", "network"),
    ("src/document.rs", "realms and frames"),
    ("src/document/", "realms and frames"),
    ("src/context_slots.rs", "realms and frames"),
    ("src/windows.rs", "realms and frames"),
    ("src/navigation.rs", "realms and frames"),
    ("src/bindings.rs", "dom bindings"),
    ("src/canvas.rs", "dom bindings"),
    ("src/bitmap.rs", "dom bindings"),
    ("src/css.rs", "dom bindings"),
    ("src/fonts.rs", "dom bindings"),
    ("src/input.rs", "dom bindings"),
    ("src/observer.rs", "dom bindings"),
    ("src/scroll.rs", "dom bindings"),
    ("src/platform.rs", "dom bindings"),
    ("src/crypto.rs", "dom bindings"),
    ("src/menu.rs", "dom bindings"),
    ("src/xml.rs", "dom bindings"),
];

/// Files that implement or use the contract and must not name V8.
const ENGINE_NEUTRAL: &[&str] = &["src/realm.rs", "src/shutdown.rs"];

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn scan_dir() -> PathBuf {
    std::env::var_os("OXREACT_V8_INVENTORY_ROOT").map_or_else(crate_dir, PathBuf::from)
}

/// Mentions of `PinScope` as a whole identifier.
fn scopes(code: &str) -> usize {
    code.match_indices("PinScope")
        .filter(|(at, _)| {
            let bytes = code.as_bytes();
            let before = at.checked_sub(1).map(|i| bytes[i]);
            let after = bytes.get(at + "PinScope".len()).copied();
            !before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !after.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .count()
}

fn rust_files(root: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn relative(path: &Path) -> String {
    path.strip_prefix(scan_dir())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// The source without `//` comments, so prose that mentions V8 is not a use.
fn code(text: &str) -> String {
    text.lines()
        .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each `v8::` path the code uses. A bare `v8`, such as the `"v8"` key of
/// the host's memory report, is a name, not a dependency.
fn v8_uses(code: &str) -> (usize, BTreeMap<String, usize>) {
    let bytes = code.as_bytes();
    let mut paths = BTreeMap::new();
    let mut total = 0;
    let mut start = 0;
    while let Some(found) = code[start..].find("v8") {
        let at = start + found;
        start = at + 2;
        let before = at.checked_sub(1).map(|i| bytes[i]);
        if before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
            continue;
        }
        let Some(path) = code[at + 2..].strip_prefix("::") else {
            continue;
        };
        total += 1;
        let name: String = path
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            *paths.entry(name).or_default() += 1;
        }
    }
    (total, paths)
}

fn subsystem(path: &str) -> Option<&'static str> {
    SUBSYSTEMS
        .iter()
        .find(|(prefix, _)| path.starts_with(prefix))
        .map(|(_, name)| *name)
}

#[derive(Default)]
struct Counts {
    files: usize,
    uses: usize,
    scopes: usize,
    apis: BTreeMap<String, usize>,
}

impl Counts {
    fn json(&self) -> serde_json::Value {
        json!({
            "files": self.files,
            "uses": self.uses,
            "scopes": self.scopes,
            "apis": self.apis,
        })
    }
}

#[test]
fn v8_inventory() {
    let mut files = Vec::new();
    rust_files(&scan_dir().join("src"), &mut files);
    let mut unclassified = Vec::new();
    let mut per_file = BTreeMap::new();
    let mut per_subsystem: BTreeMap<&str, Counts> = BTreeMap::new();
    let mut total = Counts::default();
    for file in &files {
        let path = relative(file);
        let code = code(&fs::read_to_string(file).unwrap());
        let (uses, paths) = v8_uses(&code);
        let scopes = scopes(&code);
        let Some(name) = subsystem(&path) else {
            unclassified.push(path);
            continue;
        };
        // An older tree scanned for comparison predates the contract.
        if scan_dir() == crate_dir() && ENGINE_NEUTRAL.contains(&path.as_str()) {
            assert_eq!(
                uses + scopes,
                0,
                "{path} must stay engine-neutral: {paths:?}"
            );
        }
        for entry in [per_subsystem.entry(name).or_default(), &mut total] {
            entry.files += 1;
            entry.uses += uses;
            entry.scopes += scopes;
            for (api, count) in &paths {
                *entry.apis.entry(api.clone()).or_default() += count;
            }
        }
        per_file.insert(
            path,
            json!({ "subsystem": name, "uses": uses, "scopes": scopes }),
        );
    }
    assert!(
        unclassified.is_empty(),
        "classify these files in SUBSYSTEMS: {unclassified:?}"
    );
    let report = json!({
        "total": total.json(),
        "subsystems": per_subsystem
            .iter()
            .map(|(name, counts)| (name.to_string(), counts.json()))
            .collect::<serde_json::Map<_, _>>(),
        "files": per_file,
    });
    for (name, counts) in per_subsystem.iter().chain([(&"total", &total)]) {
        println!(
            "{name:<22} {:>3} files {:>5} uses {:>5} scopes",
            counts.files, counts.uses, counts.scopes
        );
    }
    if let Some(path) = std::env::var_os("OXREACT_V8_INVENTORY") {
        fs::write(path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    }
}

#[test]
fn the_contract_depends_on_std_and_oxreact_types_only() {
    let text = fs::read_to_string(crate_dir().join("src/realm.rs")).unwrap();
    let code = code(&text);
    for line in code.lines() {
        let line = line.trim();
        if let Some(path) = line.strip_prefix("use ") {
            assert!(
                ["std::", "oxreact_types::", "super::"]
                    .iter()
                    .any(|allowed| path.starts_with(allowed)),
                "the contract must not import {path}"
            );
        }
        assert!(
            !line.contains("crate::"),
            "the contract names crate items: {line}"
        );
    }
}

#[test]
fn the_host_reaches_v8_only_through_oxreact_js() {
    let host = crate_dir().join("../oxreact-host");
    let manifest = fs::read_to_string(host.join("Cargo.toml")).unwrap();
    assert!(
        !manifest
            .lines()
            .any(|line| line.trim_start().starts_with("v8")),
        "oxreact-host depends on v8 directly"
    );
    let mut files = Vec::new();
    rust_files(&host.join("src"), &mut files);
    for file in files {
        let (uses, paths) = v8_uses(&code(&fs::read_to_string(&file).unwrap()));
        assert_eq!(uses, 0, "{} uses V8 directly: {paths:?}", file.display());
    }
}

#[test]
fn the_scanner_counts_paths_and_skips_identifiers_and_comments() {
    let (uses, paths) = v8_uses(&code(
        "use v8::{Local};\nlet x = v8::String::new(); // v8::Comment\nlet uv8 = v8x; v8_worker(); v8::String; json!({ \"v8\": heap })",
    ));
    assert_eq!(uses, 3);
    assert_eq!(paths.get("String"), Some(&2));
    assert_eq!(paths.get("Comment"), None);
    assert_eq!(paths.len(), 1);
    assert_eq!(
        scopes(&code(
            "fn a(s: &mut PinScope<'_, '_>) {} // PinScope\nPinScopes"
        )),
        1
    );
}
