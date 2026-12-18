// SPDX-License-Identifier: MIT
//! Experimental compact packs. No artifact reaches the VM until *all*
//! records, including lazy chunks, have passed local recompilation.

#[path = "bytecode/format.rs"]
mod format;
#[path = "bytecode/verified.rs"]
mod verified;

pub use format::descriptor;
use format::{MANIFEST, MAX_MANIFEST, MAX_MODULES, Manifest, PREFIX, digest, reserved};
use oxreact_assets::{AssetBytes, Pack};
use oxreact_types::pack::is_valid_pack_path;
use rquickjs::{Ctx, Error, Module};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use verified::Verified;

/// An immutable snapshot. Cloning for the loader shares validated bytes,
/// never QuickJS objects or evaluated state across realms.
#[derive(Clone, Debug, Default)]
pub struct Bytecode {
    modules: Arc<BTreeMap<String, Verified>>,
}

impl Bytecode {
    /// Only complete absence of the reserved namespace selects source mode.
    pub fn from_pack(pack: &Pack) -> Result<Self, String> {
        std::hint::black_box(format::abi_marker());
        let read = |path: &str| {
            pack.read_entry(path)
                .map_err(|e| format!("{path}: {e}"))?
                .map(|asset| asset.bytes)
                .ok_or_else(|| format!("missing pack entry {path}"))
        };
        let mut extras = BTreeSet::new();
        for path in pack.paths().filter(|path| reserved(path)) {
            if !extras.insert(path) || extras.len() > MAX_MODULES + 1 {
                return Err("duplicate or excessive compact artifacts".into());
            }
        }
        if extras.is_empty() {
            return Ok(Self::default());
        }
        if !extras.remove(MANIFEST) {
            return Err("missing compact manifest".into());
        }
        let json = read(MANIFEST)?;
        if json.len() > MAX_MANIFEST {
            return Err("oversized compact manifest".into());
        }
        let manifest: Manifest =
            serde_json::from_slice(&json).map_err(|e| format!("invalid compact manifest: {e}"))?;
        if manifest.schema != 1 {
            return Err(format!("unsupported compact schema {}", manifest.schema));
        }
        if manifest.descriptor != format::current() {
            return Err(format!(
                "incompatible compact descriptor: expected {}, found {:?}",
                descriptor(),
                manifest.descriptor
            ));
        }
        if manifest.capabilities != ["full-compact"]
            || manifest.root_owner != "react"
            || manifest.fallback != "source-required"
        {
            return Err("unsupported compact execution policy".into());
        }
        if !is_valid_pack_path(&manifest.entry_html)
            || reserved(&manifest.entry_html)
            || manifest.modules.len() != extras.len()
            || manifest.modules.is_empty()
        {
            return Err("invalid compact entry or artifact count".into());
        }
        let mut modules = BTreeMap::new();
        let mut total = 0;
        for record in manifest.modules {
            let name = &record.url;
            let path = record.source_path.as_deref().unwrap_or(name);
            if !is_valid_pack_path(path)
                || reserved(path)
                || name.contains('\0')
                || format::module_url(path) != format::url_path(name)
                || modules.contains_key(name)
                || record.id != digest(name.as_bytes())
                || record.artifact != format!("{PREFIX}{}.qbc", record.id)
                || !extras.remove(record.artifact.as_str())
            {
                return Err(format!("invalid or duplicate module record {name}"));
            }
            for size in [record.source_bytes, record.bytecode_bytes] {
                format::check_size(
                    &mut total,
                    usize::try_from(size).map_err(|_| "oversized module")?,
                )?;
            }
            let source = read(path)?;
            if record.source_bytes != source.len() as u64
                || record.source_sha256 != digest(&source)
                || record.cache_key != format::cache_key(name, &record.source_sha256)
            {
                return Err(format!("stale compact source or cache key for {name}"));
            }
            let bytes = read(&record.artifact)?;
            if record.bytecode_bytes != bytes.len() as u64
                || record.bytecode_sha256 != digest(&bytes)
            {
                return Err(format!(
                    "invalid compact bytecode length or digest for {name}"
                ));
            }
            let module = Verified::check(name, source, bytes, Some(&record.imports))?;
            modules.insert(record.url, module);
        }
        for entry in manifest.entry_modules {
            if !modules.contains_key(&entry) {
                return Err(format!("missing compact entry module {entry}"));
            }
        }
        Ok(Self {
            modules: Arc::new(modules),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    /// Called for entry modules and imports. The realm owns resolution,
    /// import.meta and evaluation. Dynamic or inline sources stay on QuickJS.
    pub fn declare<'js>(
        &self,
        ctx: &Ctx<'js>,
        name: &str,
        source: &[u8],
    ) -> rquickjs::Result<Module<'js>> {
        if reserved(name) {
            return Err(Error::new_loading_message(
                name,
                "reserved compact namespace",
            ));
        }
        match self.modules.get(name) {
            Some(module) => module.load(ctx, name, source),
            None => Module::declare(ctx.clone(), name, source),
        }
    }
}

/// The embedded DOM takes the same verification path as packed app modules.
pub fn declare_builtin<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    source: &[u8],
    compiled: &[u8],
) -> rquickjs::Result<Module<'js>> {
    Verified::check(
        name,
        AssetBytes::copy_from_slice(source),
        AssetBytes::copy_from_slice(compiled),
        None,
    )
    .map_err(|e| Error::new_loading_message(name, e))?
    .load(ctx, name, source)
}
