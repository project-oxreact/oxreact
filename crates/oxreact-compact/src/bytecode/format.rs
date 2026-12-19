// SPDX-License-Identifier: MIT
//! Shared by path with the host compiler. No host crate in the runtime graph.

use rquickjs::context::intrinsic;
use rquickjs::loader::{BuiltinLoader, ImportAttributes, Resolver};
use rquickjs::{CatchResultExt, Context, Ctx, Error, Module, Runtime, WriteOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, rc::Rc};

pub const PREFIX: &str = "/__oxreact_aot/";
pub const MANIFEST: &str = "/__oxreact_aot/manifest.json";
pub const MAX_MODULES: usize = 8192;
pub const MAX_MANIFEST: usize = 8 << 20;
pub const MAX_RECORD: usize = 64 << 20;
pub const MAX_TOTAL: usize = 256 << 20;
pub(super) const FORMAT: u8 = 29;

// The digest pins the bundled QuickJS sources to the rquickjs-sys package
// checksum in Cargo.lock. Change the marker on any incompatible build change.
macro_rules! engine_build {
    () => {
        concat!(
            "quickjs-ng/0.18.0+rquickjs/0.15.0+sys/0.15.0:",
            "a0204d8d85764c3e52c58764a91cfcd962d4f3eeb7cba6f37f570e86d4c3a940",
            "+bc29+std,loader,array-buffer+esm,strict,native,debug,source"
        )
    };
}

static ABI_MARKER: &[u8] = concat!("OXREACT_COMPACT_ABI_V1:", engine_build!()).as_bytes();

/// Search the target's read-only data for this exact sequence before packing.
/// Object architecture and OS must be checked independently by the packager.
pub fn abi_marker() -> &'static [u8] {
    ABI_MARKER
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Descriptor {
    schema: u32,
    runtime: String,
    engine: String,
    engine_build: String,
    compiler_build: String,
    bytecode_format: u8,
    arch: String,
    os: String,
    abi: String,
    endian: String,
    pointer_bits: u32,
    js_value_bytes: u32,
    parser: bool,
}

pub fn current() -> Descriptor {
    Descriptor {
        schema: 1,
        runtime: "compact".into(),
        engine: "quickjs-ng".into(),
        engine_build: engine_build!().into(),
        compiler_build: concat!("oxreact-bytecode/", env!("CARGO_PKG_VERSION"), "/1").into(),
        bytecode_format: FORMAT,
        arch: std::env::consts::ARCH.into(),
        os: std::env::consts::OS.into(),
        abi: if cfg!(target_env = "msvc") {
            "msvc"
        } else if cfg!(target_env = "gnu") {
            "gnu"
        } else if cfg!(target_env = "musl") {
            "musl"
        } else if cfg!(target_vendor = "apple") {
            "apple"
        } else {
            "unknown"
        }
        .into(),
        endian: if cfg!(target_endian = "little") {
            "little"
        } else {
            "big"
        }
        .into(),
        pointer_bits: usize::BITS,
        js_value_bytes: size_of::<rquickjs::qjs::JSValue>() as u32,
        parser: true,
    }
}

pub fn descriptor() -> serde_json::Value {
    serde_json::to_value(current()).expect("descriptor contains JSON scalars")
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub descriptor: Descriptor,
    pub entry_html: String,
    pub entry_modules: Vec<String>,
    pub capabilities: Vec<String>,
    pub root_owner: String,
    pub fallback: String,
    pub modules: Vec<Record>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Record {
    pub id: String,
    pub url: String,
    // URL identity includes escapes, search and fragment. The underlying
    // asset path never does. Omit for ordinary ASCII paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub imports: Vec<String>,
    pub artifact: String,
    pub source_bytes: u64,
    pub source_sha256: String,
    pub bytecode_bytes: u64,
    pub bytecode_sha256: String,
    pub cache_key: String,
}

pub fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn cache_key(url: &str, source_hash: &str) -> String {
    // Encode a tuple to avoid ambiguous concatenations. Each module retains
    // the original import strings, so dependency code is keyed separately.
    digest(&serde_json::to_vec(&(current(), url, source_hash)).expect("JSON scalars"))
}

pub fn reserved(path: &str) -> bool {
    path == "/__oxreact_aot" || path.starts_with(PREFIX)
}

pub fn module_url(path: &str) -> String {
    let mut url = url::Url::parse("http://oxreact.invalid/").unwrap();
    url.path_segments_mut()
        .unwrap()
        .clear()
        .extend(path[1..].split('/'));
    url.path().to_owned()
}

pub fn url_path(name: &str) -> &str {
    name.split(['?', '#']).next().unwrap_or_default()
}

pub fn check_size(total: &mut usize, bytes: usize) -> Result<(), String> {
    if bytes > MAX_RECORD || bytes > MAX_TOTAL.saturating_sub(*total) {
        return Err("compact bytecode exceeds module or pack size limit".into());
    }
    *total += bytes;
    Ok(())
}

// QuickJS resolves even in COMPILE_ONLY mode. The writer serializes
// specifiers, never resolved dependency objects. Resolve to one inert module
// without fetching, executing or recursively compiling any dependency.
struct Imports(Rc<RefCell<Vec<String>>>);
const INERT: &str = "oxreact-internal:compile-only";

impl Resolver for Imports {
    fn resolve<'js>(
        &mut self,
        _: &Ctx<'js>,
        base: &str,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        // BC 29's JS_WriteModule drops static import attributes.
        if attributes.is_some() {
            return Err(Error::new_resolving_message(
                base,
                name,
                "bytecode cannot preserve import attributes",
            ));
        }
        self.0.borrow_mut().push(name.to_owned());
        Ok(INERT.into())
    }
}

#[derive(Debug)]
pub struct Compiled {
    pub bytes: Vec<u8>,
    pub imports: Vec<String>,
}

pub const HEAP_LIMIT: usize = 512 << 20;

/// Same engine, options, module name and pristine context on both sides.
/// No evaluation, platform bindings, ambient resolver or filesystem access.
pub fn compile(name: &str, source: &[u8]) -> Result<Compiled, String> {
    compile_limited(name, source, HEAP_LIMIT)
}

#[cfg(all(test, oxreact_dom_table))]
thread_local! {
    pub(super) static COMPILATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn compile_limited(name: &str, source: &[u8], heap: usize) -> Result<Compiled, String> {
    #[cfg(all(test, oxreact_dom_table))]
    COMPILATIONS.set(COMPILATIONS.get() + 1);
    if name.is_empty() || name == INERT || name.contains('\0') || source.len() > MAX_RECORD {
        return Err(format!("invalid module name or length for {name:?}"));
    }
    std::str::from_utf8(source).map_err(|e| format!("{name}: {e}"))?;
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(heap);
    let imports = Rc::new(RefCell::new(Vec::new()));
    runtime.set_loader(
        Imports(imports.clone()),
        BuiltinLoader::default().with_module(INERT, ""),
    );
    // Compile-only needs the parser and regexp literal compiler. Keep the
    // app's promise queue, builtins and module registry out of this realm.
    let context = Context::custom::<(intrinsic::Eval, intrinsic::RegExpCompiler)>(&runtime)
        .map_err(|e| e.to_string())?;
    let bytes = context.with(|ctx| {
        Module::declare(ctx.clone(), name, source)
            .and_then(|module| module.write(WriteOptions::default()))
            .catch(&ctx)
            .map_err(|e| format!("QuickJS compile {name}: {e}"))
    })?;
    if bytes.first() != Some(&FORMAT) || bytes.len() > MAX_RECORD {
        return Err(format!(
            "unexpected QuickJS bytecode version or size for {name}"
        ));
    }
    Ok(Compiled {
        bytes,
        imports: imports.take(),
    })
}
