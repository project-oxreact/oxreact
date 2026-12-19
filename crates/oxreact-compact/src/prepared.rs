// SPDX-License-Identifier: MIT

use crate::{bytecode::Bytecode, startup};
use oxreact_assets::Pack;
use std::sync::Arc;

/// The exact pack and its verified module inventory. The two cannot be
/// supplied independently, even in source mode. Preparation compiles and
/// compares bytes without creating an application realm or running scripts.
#[derive(Debug)]
pub struct PreparedPack {
    pack: Arc<Pack>,
    bytecode: Bytecode,
}

impl TryFrom<Arc<Pack>> for PreparedPack {
    type Error = String;

    fn try_from(pack: Arc<Pack>) -> Result<Self, String> {
        let _trust = startup::phase("compact-trust");
        let bytecode = Bytecode::from_pack(&pack)?;
        Ok(Self { pack, bytecode })
    }
}

impl PreparedPack {
    pub(super) fn into_parts(self) -> (Arc<Pack>, Bytecode) {
        (self.pack, self.bytecode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CompactDocument;
    use oxreact_cli::{
        html::compile_html_to_document_bin,
        pack::{MimeSpec, PackBuilder},
    };
    use oxreact_types::pack::DOCUMENT_PATH;
    use std::{fs, io::Write};

    fn pack(compiled: bool, stale: bool) -> Arc<Pack> {
        let html = r#"<!doctype html><script type="module" src="/main.js"></script>"#;
        let source = "globalThis.runs = (globalThis.runs || 0) + 1;";
        let mut builder = PackBuilder::new();
        let binary = MimeSpec::from_mime("application/octet-stream");
        builder
            .add_entry(
                DOCUMENT_PATH,
                binary.clone(),
                compile_html_to_document_bin(html, "/index.html")
                    .unwrap()
                    .bytes,
            )
            .unwrap();
        builder
            .add_entry(
                "/main.js",
                MimeSpec::from_mime("text/javascript"),
                if stale {
                    b"throw 1".to_vec()
                } else {
                    source.as_bytes().to_vec()
                },
            )
            .unwrap();
        if compiled {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("index.html"), html).unwrap();
            fs::write(dir.path().join("main.js"), source).unwrap();
            for (path, bytes) in oxreact_bytecode::precompile(dir.path(), "index.html").unwrap() {
                builder.add_entry(path, binary.clone(), bytes).unwrap();
            }
        }
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&builder.build_v2().unwrap()).unwrap();
        Arc::new(Pack::open_file(file).unwrap())
    }

    #[test]
    fn source_and_compiled_open_the_same_verified_pack_once() {
        for compiled in [false, true] {
            let pack = pack(compiled, false);
            let verified = PreparedPack::try_from(pack.clone()).unwrap();
            assert_eq!(verified.bytecode.is_empty(), !compiled);
            let mut configured = false;
            let doc = CompactDocument::open_prepared(verified, 800, 600, 1., None, |_, actual| {
                assert!(std::ptr::eq(pack.as_ref(), actual));
                configured = true;
                Ok(())
            })
            .unwrap();
            assert!(configured);
            assert_eq!(doc.eval("globalThis.runs").unwrap(), "1");
        }
    }

    #[test]
    fn stale_module_fails_before_any_host_setup() {
        let pack = pack(true, true);
        let error = PreparedPack::try_from(pack.clone()).unwrap_err();
        assert!(error.contains("stale compact source"), "{error}");
        let result = CompactDocument::open_configured(pack, 800, 600, 1., None, |_| {
            panic!("host started on an untrusted pack")
        });
        assert_eq!(result.err(), Some(error));
    }
}
