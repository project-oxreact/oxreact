// SPDX-License-Identifier: MIT
//! The only deserialization boundary. Neither a pack checksum nor a cache
//! hit grants trust. Keep the constructor private to this module hierarchy.

use super::format;
use oxreact_assets::AssetBytes;
use rquickjs::{Ctx, Error, Module};
use std::sync::Arc;

// Revisit input lifetimes before accepting a VM that borrows ROM data.
const _: () = assert!(rquickjs::qjs::JS_READ_OBJ_ROM_DATA == 0);

#[derive(Debug)]
pub(super) struct Image {
    pub name: Arc<str>,
    pub source: AssetBytes,
    pub bytes: AssetBytes,
}

#[derive(Debug)]
pub(super) struct Verified(Arc<Image>);

impl Verified {
    pub(super) fn check(image: &Arc<Image>, imports: Option<&[String]>) -> Result<Self, String> {
        let local = format::compile(&image.name, &image.source)?;
        Self::compare(image, imports, local)
    }

    // Two independent compiler VMs split the normal heap budget. If the
    // compiler cannot finish, leave this snapshot pending for serial
    // verification with the full budget. Never retry a byte/import mismatch.
    pub(super) fn check_parallel(
        image: &Arc<Image>,
        imports: &[String],
    ) -> Result<Option<Self>, String> {
        let Ok(local) = format::compile_limited(&image.name, &image.source, format::HEAP_LIMIT / 2)
        else {
            return Ok(None);
        };
        Self::compare(image, Some(imports), local).map(Some)
    }

    fn compare(
        image: &Arc<Image>,
        imports: Option<&[String]>,
        local: format::Compiled,
    ) -> Result<Self, String> {
        let name = &image.name;
        if local.bytes.as_slice() != image.bytes.as_ref() {
            return Err(format!("bytecode differs from local compilation of {name}"));
        }
        if imports.is_some_and(|list| list != local.imports) {
            return Err(format!("incorrect import table for {name}"));
        }
        Ok(Self(image.clone()))
    }

    #[allow(unsafe_code)]
    pub(super) fn load<'js>(
        &self,
        ctx: &Ctx<'js>,
        name: &str,
        source: &[u8],
    ) -> rquickjs::Result<Module<'js>> {
        if self.0.name.as_ref() != name || self.0.source.as_ref() != source {
            return Err(Error::new_loading_message(
                name,
                "module changed after bytecode verification",
            ));
        }
        // SAFETY: Only compare() constructs Verified. Both callers used
        // Module::write in a fresh local compiler for this exact name and
        // source on this linked VM. Every output byte matched. The checked
        // immutable image is retained across joins and loads, with no
        // further file read. Shared objects are disabled, and QuickJS-ng
        // 0.18 copies its input (JS_READ_OBJ_ROM_DATA is 0).
        unsafe { Module::load(ctx.clone(), &self.0.bytes) }
    }
}
