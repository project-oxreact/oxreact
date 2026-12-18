// SPDX-License-Identifier: MIT
//! The only deserialization boundary. Neither a pack checksum nor a cache
//! hit grants trust. Keep the constructor private to this module hierarchy.

use super::format;
use oxreact_assets::AssetBytes;
use rquickjs::{Ctx, Error, Module};

// Revisit input lifetimes before accepting a VM that borrows ROM data.
const _: () = assert!(rquickjs::qjs::JS_READ_OBJ_ROM_DATA == 0);

#[derive(Debug)]
pub(super) struct Verified {
    name: String,
    source: AssetBytes,
    bytes: AssetBytes,
}

impl Verified {
    pub(super) fn check(
        name: &str,
        source: AssetBytes,
        bytes: AssetBytes,
        imports: Option<&[String]>,
    ) -> Result<Self, String> {
        let local = format::compile(name, &source)?;
        if local.bytes.as_slice() != bytes.as_ref() {
            return Err(format!("bytecode differs from local compilation of {name}"));
        }
        if imports.is_some_and(|list| list != local.imports) {
            return Err(format!("incorrect import table for {name}"));
        }
        Ok(Self {
            name: name.to_owned(),
            source,
            bytes,
        })
    }

    #[allow(unsafe_code)]
    pub(super) fn load<'js>(
        &self,
        ctx: &Ctx<'js>,
        name: &str,
        source: &[u8],
    ) -> rquickjs::Result<Module<'js>> {
        if self.name != name || self.source.as_ref() != source {
            return Err(Error::new_loading_message(
                name,
                "module changed after bytecode verification",
            ));
        }
        // SAFETY: Only check() constructs this type. It compared every byte
        // with Module::write from a fresh local compilation of this exact
        // name and source on this linked VM. The immutable snapshot cannot
        // be swapped by a subsequent file read. Shared objects are disabled,
        // and QuickJS-ng 0.18 copies its input (JS_READ_OBJ_ROM_DATA is 0).
        unsafe { Module::load(ctx.clone(), &self.bytes) }
    }
}
