// SPDX-License-Identifier: MIT
//! Test the production reader without linking a window system or a CLI.

#[path = "../../oxreact-compact/src/bytecode.rs"]
mod runtime;

use oxreact_assets::Pack;
use oxreact_bytecode::{abi_marker, compile_module, descriptor, precompile, precompile_cached};
use oxreact_types::pack::{
    PACK_DATA_ALIGN, PACK_ENTRY_DATA_ALIGN, PACK_ENTRY_SIZE, PACK_HEADER_SIZE, PackEntry,
    PackHeader, fnv1a_64,
};
use rquickjs::{
    CatchResultExt, Context, Ctx, Module, Runtime,
    loader::{BuiltinResolver, ImportAttributes, Loader},
};
use runtime::Bytecode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Write};
use tempfile::tempdir;

type Files = BTreeMap<String, Vec<u8>>;
const MANIFEST: &str = "/__oxreact_aot/manifest.json";

// A minimal standalone v1 pack lets negative tests deliberately encode
// inconsistent manifests without depending on the CLI's packaging checks.
fn open(files: &Files) -> Result<Bytecode, String> {
    let mut index = Vec::new();
    let mut paths = Vec::new();
    let mut data = Vec::new();
    for (name, bytes) in files {
        data.resize(data.len().next_multiple_of(PACK_ENTRY_DATA_ALIGN), 0);
        index.extend(
            PackEntry {
                path_hash: fnv1a_64(name.as_bytes()),
                path_off: paths.len() as u32,
                path_len: name.len() as u16,
                mime_id: 0,
                data_off: data.len() as u32,
                data_len: bytes.len() as u32,
                mime_off: 0,
                mime_len: 0,
                entry_flags: 0,
            }
            .encode(),
        );
        paths.extend_from_slice(name.as_bytes());
        data.extend_from_slice(bytes);
    }
    let pool = PACK_HEADER_SIZE + PACK_ENTRY_SIZE * files.len();
    let start = (pool + paths.len()).next_multiple_of(PACK_DATA_ALIGN);
    let mut bytes = PackHeader {
        entry_count: files.len() as u32,
        index_offset: PACK_HEADER_SIZE as u32,
        strings_offset: pool as u32,
        strings_len: paths.len() as u32,
        data_offset: start as u32,
    }
    .encode()
    .to_vec();
    bytes.extend(index);
    bytes.extend(paths);
    bytes.resize(start, 0);
    bytes.extend(data);
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    let pack = Pack::open(&file).unwrap();
    Bytecode::from_pack(&pack)
}

fn fixture() -> Files {
    let dir = tempdir().unwrap();
    let mut files = Files::new();
    for (name, code) in [
        (
            "index.html",
            r#"<script type="module" src="./a.js"></script>"#,
        ),
        (
            "a.js",
            r#"
            import { increment } from "/b.js";
            export let value = 1;
            export function change() { value++ }
            increment();
            globalThis.read = () => value;
            globalThis.later = () => import("/lazy.mjs");
            globalThis.missing = () => import("/missing.js");
        "#,
        ),
        (
            "b.js",
            r#"import {change} from "/a.js"; export function increment() { change() }"#,
        ),
        (
            "lazy.mjs",
            r#"await Promise.resolve(); globalThis.loaded = (globalThis.loaded ?? 0) + 1;"#,
        ),
    ] {
        fs::write(dir.path().join(name), code).unwrap();
        files.insert(format!("/{name}"), code.as_bytes().to_vec());
    }
    let extras = precompile(dir.path(), "index.html").unwrap();
    assert_eq!(extras, precompile(dir.path(), "/index.html").unwrap());
    files.extend(extras);
    files
}

fn manifest(files: &Files) -> Value {
    serde_json::from_slice(&files[MANIFEST]).unwrap()
}

fn edit(files: &mut Files, f: impl FnOnce(&mut Value)) {
    let mut doc = manifest(files);
    f(&mut doc);
    files.insert(MANIFEST.into(), serde_json::to_vec(&doc).unwrap());
}

struct Modules(Bytecode, Files);

impl Loader for Modules {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        self.0.declare(ctx, name, &self.1[name])
    }
}

#[test]
fn cycle_live_bindings_lazy_identity_tla_and_rejection() {
    let files = fixture();
    let doc = manifest(&files);
    assert_eq!(doc["entryModules"], json!(["/a.js"]));
    assert_eq!(doc["modules"][0]["imports"], json!(["/b.js"]));
    let code = open(&files).unwrap();
    assert!(!code.is_empty());
    for _ in 0..2 {
        let rt = Runtime::new().unwrap();
        let resolver = BuiltinResolver::default()
            .with_module("/a.js")
            .with_module("/b.js")
            .with_module("/lazy.mjs");
        rt.set_loader(resolver, Modules(code.clone(), files.clone()));
        let context = Context::full(&rt).unwrap();
        context.with(|ctx| {
            let module = code.declare(&ctx, "/a.js", &files["/a.js"]).catch(&ctx).unwrap();
            assert_eq!(module.name::<String>().unwrap(), "/a.js");
            let (_, promise) = module.eval().catch(&ctx).unwrap();
            promise.finish::<()>().catch(&ctx).unwrap();
            assert!(ctx.eval::<bool,_>("read() === 2 && !('loaded' in globalThis)").unwrap());
            let result = ctx.eval::<rquickjs::Promise,_>(
                "Promise.all([later(),later(),missing().then(()=>false,()=>true)]).then(([a,b,failed])=>a===b && loaded===1 && failed)"
            ).unwrap();
            assert!(result.finish::<bool>().catch(&ctx).unwrap());
        });
    }
}

#[test]
fn abi_and_manifest_are_pinned() {
    let files = fixture();
    let desc = descriptor();
    assert_eq!(desc, runtime::descriptor());
    assert_eq!(desc, manifest(&files)["descriptor"]);
    assert_eq!(desc["arch"], std::env::consts::ARCH);
    assert_eq!(desc["bytecodeFormat"], 29);
    let marker = std::str::from_utf8(abi_marker()).unwrap();
    assert!(marker.is_ascii() && marker.starts_with("OXREACT_COMPACT_ABI_V1:"));
    assert!(marker.ends_with(desc["engineBuild"].as_str().unwrap()));
    // rquickjs permits patch updates of its transitive crates. Guard against
    // rolling one independently of the ABI marker and the safety review.
    let lock = include_str!("../../../Cargo.lock");
    for name in ["rquickjs", "rquickjs-core", "rquickjs-sys"] {
        let mut packages = lock
            .split("[[package]]")
            .filter(|p| p.trim_start().starts_with(&format!("name = \"{name}\"")));
        let package = packages.next().unwrap();
        assert!(packages.next().is_none() && package.contains("version = \"0.15.0\""));
        if name == "rquickjs-sys" {
            let checksum = package
                .split("checksum = \"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            assert!(checksum.len() == 64 && marker.contains(checksum));
        }
    }
    for (pointer, value) in [
        ("/schema", json!(2)),
        ("/descriptor/arch", json!("wrong-architecture")),
        ("/descriptor/engineBuild", json!("other-build")),
        ("/descriptor/os", json!("other-os")),
        ("/descriptor/bytecodeFormat", json!(1)),
        ("/descriptor/endian", json!("unknown")),
        ("/descriptor/parser", json!(false)),
        ("/entryModules/0", json!("/absent.js")),
        ("/modules/0/imports", json!([])),
        ("/modules/0/artifact", json!("/../bad.qbc")),
        ("/modules/0/cacheKey", json!("old")),
        ("/modules/0/bytecodeBytes", json!(u64::MAX)),
        ("/capabilities", json!(["unknown"])),
    ] {
        let mut broken = files.clone();
        edit(&mut broken, |doc| {
            *doc.pointer_mut(pointer).unwrap() = value
        });
        assert!(open(&broken).is_err(), "{pointer}");
    }
    let mut broken = files.clone();
    edit(&mut broken, |doc| {
        doc["modules"][1] = doc["modules"][0].clone()
    });
    assert!(open(&broken).is_err());
    let mut broken = files.clone();
    edit(&mut broken, |doc| doc["requiredExtension"] = json!(true));
    assert!(open(&broken).is_err());
}

#[test]
fn forged_digest_cannot_authorize_bytecode_even_for_lazy_module() {
    let mut files = fixture();
    let doc = manifest(&files);
    let path = doc["modules"][2]["artifact"].as_str().unwrap();
    let bytes = files.get_mut(path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    let hash = format!("{:x}", Sha256::digest(bytes));
    assert!(open(&files).unwrap_err().contains("digest"));
    edit(&mut files, |doc| {
        doc["modules"][2]["bytecodeSha256"] = json!(hash)
    });
    assert!(
        open(&files)
            .unwrap_err()
            .contains("differs from local compilation of /lazy.mjs")
    );
    files.get_mut(path).unwrap().truncate(1);
    assert!(open(&files).unwrap_err().contains("length"));
}

#[test]
fn stale_source_or_incomplete_namespace_fails_closed() {
    let mut files = fixture();
    let code = open(&files).unwrap();
    files.insert("/a.js".into(), b"throw 0".to_vec());
    assert!(open(&files).unwrap_err().contains("stale"));
    let rt = Runtime::new().unwrap();
    Context::full(&rt).unwrap().with(|ctx| {
        assert!(code.declare(&ctx, "/a.js", b"throw 0").is_err());
        assert!(code.declare(&ctx, MANIFEST, b"").is_err());
    });
    files.remove(MANIFEST);
    assert!(
        open(&files)
            .unwrap_err()
            .contains("missing compact manifest")
    );
    files.retain(|name, _| !name.starts_with("/__oxreact_aot/"));
    assert!(open(&files).unwrap().is_empty());
}

#[test]
fn builtin_requires_exact_source_and_name() {
    let name = "oxreact-runtime:///compact.js";
    let source = b"globalThis.verified = true";
    let bytes = compile_module(name, source).unwrap();
    let rt = Runtime::new().unwrap();
    Context::full(&rt).unwrap().with(|ctx| {
        assert!(runtime::declare_builtin(&ctx, name, b"throw 0", &bytes).is_err());
        assert!(runtime::declare_builtin(&ctx, "other", source, &bytes).is_err());
        assert!(runtime::declare_builtin(&ctx, name, source, &[29]).is_err());
        let module = runtime::declare_builtin(&ctx, name, source, &bytes).unwrap();
        module.eval().unwrap().1.finish::<()>().unwrap();
        assert!(ctx.eval::<bool, _>("verified").unwrap());
    });
    assert!(
        compile_module(
            name,
            br#"import cfg from "./config.json" with { type: "json" }"#
        )
        .is_err()
    );
    assert!(compile_module(name, b"throw new Error('never run at build time')").is_ok());
}

#[test]
fn cache_invalidates_source_and_repairs_truncated_entries() {
    let dir = tempdir().unwrap();
    let cache = tempdir().unwrap();
    let compile = || precompile_cached(dir.path(), "index.html", cache.path()).unwrap();
    fs::write(
        dir.path().join("index.html"),
        "<script type=module src=a.js></script>",
    )
    .unwrap();
    let app = dir.path().join("a.js");
    fs::write(&app, "import './dep.js'; export default 1").unwrap();
    let first = compile();
    assert_eq!(first, compile());
    let file = fs::read_dir(cache.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&file, [0xff; 5]).unwrap();
    assert_eq!(first, compile());
    assert!(fs::metadata(&file).unwrap().len() > 5);
    let mut corrupted = fs::read(&file).unwrap();
    let pos = corrupted.windows(6).position(|s| s == b"dep.js").unwrap();
    corrupted[pos] = b'x';
    fs::write(&file, corrupted).unwrap();
    assert_eq!(first, compile());
    fs::write(&app, "export default 2").unwrap();
    assert_ne!(first, compile());
    assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 2);
    assert!(precompile_cached(dir.path(), "index.html", dir.path()).is_err());
}

#[test]
fn empty_shell_missing_module_and_reserved_paths() {
    let dir = tempdir().unwrap();
    let html = dir.path().join("index.html");
    fs::write(&html, "<title>shell</title>").unwrap();
    assert!(precompile(dir.path(), "index.html").unwrap().is_empty());
    fs::write(&html, "<script src='missing.js' type=module></script>").unwrap();
    assert!(
        precompile(dir.path(), "index.html")
            .unwrap_err()
            .contains("missing external")
    );
    fs::create_dir(dir.path().join("__oxreact_aot")).unwrap();
    assert!(
        precompile(dir.path(), "index.html")
            .unwrap_err()
            .contains("reserved")
    );
}

#[test]
#[ignore = "requires prepared counter and virtual-list dist directories"]
fn unchanged_app_bundles_round_trip() {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for app in ["counter", "virtual-list"] {
        let dir = workspace.join("apps").join(app).join("dist");
        let mut files: Files = precompile(&dir, "index.html")
            .unwrap()
            .into_iter()
            .collect();
        let doc = manifest(&files);
        assert!(!doc["entryModules"].as_array().unwrap().is_empty());
        files.insert(
            "/index.html".into(),
            fs::read(dir.join("index.html")).unwrap(),
        );
        for record in doc["modules"].as_array().unwrap() {
            let name = record["url"].as_str().unwrap();
            let source = fs::read(dir.join(&name[1..])).unwrap();
            eprintln!(
                "{app} {name}: {} source, {} bytecode bytes",
                source.len(),
                record["bytecodeBytes"]
            );
            files.insert(name.into(), source);
        }
        let code = open(&files).unwrap();
        let rt = Runtime::new().unwrap();
        let resolver = files
            .keys()
            .fold(BuiltinResolver::default(), |r, name| r.with_module(name));
        rt.set_loader(resolver, Modules(code.clone(), files.clone()));
        Context::full(&rt).unwrap().with(|ctx| {
            for entry in doc["entryModules"].as_array().unwrap() {
                let name = entry.as_str().unwrap();
                let module = code.declare(&ctx, name, &files[name]).catch(&ctx).unwrap();
                assert_eq!(module.name::<String>().unwrap(), name);
            }
        });
    }
}

#[test]
fn url_identity_is_separate_from_pack_path() {
    let dir = tempdir().unwrap();
    let source = b"export const marker = {}";
    let html =
        r#"<base href="/scripts/"><script type="module" src="some%20file.js?v=1#entry"></script>"#;
    fs::create_dir(dir.path().join("scripts")).unwrap();
    fs::write(dir.path().join("index.html"), html).unwrap();
    fs::write(dir.path().join("scripts/some file.js"), source).unwrap();
    let mut files: Files = precompile(dir.path(), "index.html")
        .unwrap()
        .into_iter()
        .collect();
    files.insert("/scripts/some file.js".into(), source.to_vec());
    files.insert("/index.html".into(), html.as_bytes().to_vec());
    let name = "/scripts/some%20file.js?v=1#entry";
    let doc = manifest(&files);
    assert_eq!(doc["entryModules"], json!([name]));
    assert_eq!(doc["modules"][1]["sourcePath"], "/scripts/some file.js");
    assert_ne!(doc["modules"][0]["cacheKey"], doc["modules"][1]["cacheKey"]);
    let code = open(&files).unwrap();
    let rt = Runtime::new().unwrap();
    Context::full(&rt).unwrap().with(|ctx| {
        let module = code.declare(&ctx, name, source).unwrap();
        assert_eq!(module.name::<String>().unwrap(), name);
    });
    edit(&mut files, |doc| {
        doc["modules"][1]["sourcePath"] = json!("/index.html")
    });
    assert!(open(&files).is_err());
}

// Enough input to cross the parallel threshold. The worker is deliberately
// absent from the document's static dependency graph.
fn worker_pack() -> Files {
    let dir = tempdir().unwrap();
    let mut files = Files::new();
    let mut add = |name: &str, text: &str| {
        fs::write(dir.path().join(&name[1..]), text).unwrap();
        files.insert(name.to_owned(), text.as_bytes().to_vec());
    };
    add("/index.html", "<script type=module src=/entry.js></script>");
    add(
        "/entry.js",
        "throw new Error('validation must never execute app code')",
    );
    add(
        "/worker.js",
        r#"import { seed } from '/seed.js';
const lazy = await import('/lazy.js');
globalThis.result = [seed + lazy.answer, lazy.where(), lazy.where.toString(), seed === 20n];
"#,
    );
    add(
        "/seed.js",
        "export const seed = /x+/u.test('xx') ? 20n : 0n;",
    );
    add(
        "/lazy.js",
        "export const answer = (await import('/deep.js')).n;\nexport function where() {\n  return new Error('location').stack;\n}",
    );
    add("/deep.js", "export const n = 22n;");
    for i in 0..6 {
        add(
            &format!("/unused-{i}.js"),
            &format!("export default '{}{i}'", "x".repeat(110_000)),
        );
    }
    let extras = precompile(dir.path(), "index.html").unwrap();
    assert!(extras.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() > 600_000);
    files.extend(extras);
    files
}

#[test]
fn verified_worker_graph_preserves_nested_imports_and_debug_info_on_each_thread() {
    let files = worker_pack();
    let code = open(&files).unwrap();
    let handles = (0..2)
        .map(|_| {
            let files = files.clone();
            let code = code.clone();
            std::thread::spawn(move || {
                let rt = Runtime::new().unwrap();
                let resolver = files
                    .keys()
                    .fold(BuiltinResolver::default(), |r, name| r.with_module(name));
                rt.set_loader(resolver, Modules(code.clone(), files.clone()));
                Context::full(&rt).unwrap().with(|ctx| {
                    let module = code
                        .declare(&ctx, "/worker.js", &files["/worker.js"])
                        .catch(&ctx)
                        .unwrap();
                    module
                        .eval()
                        .catch(&ctx)
                        .unwrap()
                        .1
                        .finish::<()>()
                        .catch(&ctx)
                        .unwrap();
                    let result: String = ctx
                        .eval("JSON.stringify([String(result[0]), ...result.slice(1)])")
                        .unwrap();
                    let fields: Value = serde_json::from_str(&result).unwrap();
                    assert_eq!(fields[0], "42");
                    assert!(
                        fields[1].as_str().unwrap().contains("/lazy.js:3:"),
                        "{fields}"
                    );
                    assert_eq!(
                        fields[2],
                        "function where() {\n  return new Error('location').stack;\n}"
                    );
                    assert_eq!(fields[3], true);
                });
            })
        })
        .collect::<Vec<_>>();
    for thread in handles {
        thread.join().unwrap();
    }
}

#[test]
fn untrusted_parallel_batch_rejects_valid_bytecode_for_other_source_or_name() {
    let files = worker_pack();
    let doc = manifest(&files);
    let records = doc["modules"].as_array().unwrap();
    for name in ["/unused-0.js", "/deep.js", "/worker.js"] {
        let index = records.iter().position(|r| r["url"] == name).unwrap();
        let path = records[index]["artifact"].as_str().unwrap();
        for bytes in [
            compile_module(name, b"globalThis.swapped = true").unwrap(),
            compile_module("/other.js", &files[name]).unwrap(),
        ] {
            let mut broken = files.clone();
            edit(&mut broken, |manifest| {
                let m = &mut manifest["modules"][index];
                m["bytecodeBytes"] = json!(bytes.len());
                m["bytecodeSha256"] = json!(format!("{:x}", Sha256::digest(&bytes)));
            });
            broken.insert(path.to_owned(), bytes);
            let error = open(&broken).unwrap_err();
            assert!(
                error.contains(&format!("differs from local compilation of {name}")),
                "{error}"
            );
        }
    }
    let index = records
        .iter()
        .position(|r| r["url"] == "/worker.js")
        .unwrap();
    let mut broken = files.clone();
    edit(&mut broken, |m| {
        m["modules"][index]["imports"] = json!(["/other.js"])
    });
    assert!(
        open(&broken)
            .unwrap_err()
            .contains("incorrect import table for /worker.js")
    );
}

#[test]
fn reject_aggregate_overflow_before_any_source_read() {
    let mut files = worker_pack();
    files.remove("/entry.js");
    edit(&mut files, |doc| {
        for r in doc["modules"].as_array_mut().unwrap() {
            r["sourceBytes"] = json!(64 << 20);
        }
    });
    assert!(open(&files).unwrap_err().contains("pack size limit"));
}
