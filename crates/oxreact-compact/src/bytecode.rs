// SPDX-License-Identifier: MIT
//! Experimental compact packs. Every pack record, including lazy chunks,
//! requires local recompilation. Only the native build can supply the DOM.

#[path = "bytecode/batch.rs"]
mod batch;
#[cfg(oxreact_dom_table)]
#[path = "bytecode/embedded.rs"]
pub(crate) mod embedded;
#[path = "bytecode/format.rs"]
mod format;
#[cfg(all(test, oxreact_dom_table))]
#[path = "bytecode/test_pack.rs"]
mod test_pack;
#[path = "bytecode/verified.rs"]
mod verified;

pub use format::descriptor;
use format::{MANIFEST, MAX_MANIFEST, MAX_MODULES, Manifest, PREFIX, digest, reserved};
use oxreact_assets::{AssetBytes, Pack};
use oxreact_types::pack::is_valid_pack_path;
use rquickjs::{Ctx, Error, Module};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use verified::{Image, Verified};

/// An immutable snapshot. Cloning for the loader shares validated bytes,
/// never QuickJS objects or evaluated state across realms.
#[derive(Clone, Debug, Default)]
pub struct Bytecode {
    modules: Arc<BTreeMap<Arc<str>, Verified>>,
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
        drop(json);
        // Validate the whole inventory and its aggregate budget before
        // reserving compiler resources or taking any module snapshots.
        let mut names = BTreeSet::new();
        let mut total = 0;
        for record in &manifest.modules {
            let name = &record.url;
            let path = record.source_path.as_deref().unwrap_or(name);
            if !is_valid_pack_path(path)
                || reserved(path)
                || name.contains('\0')
                || format::module_url(path) != format::url_path(name)
                || !names.insert(name.as_str())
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
        }
        for entry in manifest.entry_modules {
            if !names.contains(entry.as_str()) {
                return Err(format!("missing compact entry module {entry}"));
            }
        }
        drop(names);
        #[cfg(oxreact_dom_table)]
        embedded::check_table()?;
        let modules = batch::verify(pack, manifest.modules, total)?;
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
        if reserved(name) || name.starts_with("oxreact-runtime:") {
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

/// Verify caller-supplied module bytes, even for a runtime URL and static
/// input. This public API never selects the private build-time table.
///
/// ```compile_fail,E0603
/// use oxreact_compact::bytecode::embedded::declare;
/// ```
pub fn declare_builtin<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    source: &[u8],
    compiled: &[u8],
) -> rquickjs::Result<Module<'js>> {
    let image = Arc::new(Image {
        name: name.into(),
        source: AssetBytes::copy_from_slice(source),
        bytes: AssetBytes::copy_from_slice(compiled),
    });
    Verified::check(&image, None)
        .map_err(|e| Error::new_loading_message(name, e))?
        .load(ctx, name, source)
}
