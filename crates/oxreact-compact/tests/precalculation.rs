// SPDX-License-Identifier: MIT
//! Exercise the isolated rewrite API through the actual module packer and
//! QuickJS loader. Shipping builds still run analysis only.

use oxreact_assets::Pack;
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_compact::CompactDocument;
use oxreact_compiler::precalculate::{Options, RewriteMode, rewrite};
use oxreact_types::pack::DOCUMENT_PATH;
use std::{fs, io::Write, sync::Arc};

fn run(source: &str, compiled: bool, signed_in: bool) -> (String, usize) {
    let dir = tempfile::tempdir().unwrap();
    let html = format!(
        r#"<!doctype html><body><script>
      globalThis.initialLogin={signed_in};
      globalThis.events=[];
      globalThis.log=(...args)=>events.push(args);
    </script><script type="module" src="./entry.js"></script></body>"#
    );
    let mut builder = PackBuilder::new();
    let binary = MimeSpec::from_mime("application/octet-stream");
    let document = compile_html_to_document_bin(&html, "/index.html").unwrap();
    builder
        .add_entry(DOCUMENT_PATH, binary.clone(), document.bytes)
        .unwrap();
    for (name, body) in [("index.html", html.as_str()), ("entry.js", source)] {
        let file = dir.path().join(name);
        fs::write(&file, body).unwrap();
        builder
            .add_entry(
                format!("/{name}"),
                MimeSpec::from_path(&file),
                body.as_bytes().to_vec(),
            )
            .unwrap();
    }
    if compiled {
        let extras = oxreact_bytecode::precompile(dir.path(), "index.html").unwrap();
        assert!(extras.len() > 1);
        for (name, bytes) in extras {
            builder.add_entry(name, binary.clone(), bytes).unwrap();
        }
    }
    let bytes = builder.build_v2().unwrap();
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    let doc =
        CompactDocument::open(Arc::new(Pack::open_file(file).unwrap()), 320, 240, 1.).unwrap();
    doc.frame().unwrap();
    let output = doc.eval("JSON.stringify(events)").unwrap();
    doc.shutdown().unwrap();
    assert_ne!(output, "[]");
    (output, bytes.len())
}

#[test]
fn folded_modules_preserve_observable_results_in_verified_bytecode() {
    let options = Options {
        rewrite: RewriteMode::Experimental,
        ..Default::default()
    };
    let mut applied = 0;
    for name in [
        "arithmetic",
        "branches",
        "getter",
        "escape",
        "tables",
        "shadowing",
        "tdz",
    ] {
        let file = format!(
            "{}/../../tests/aot/precalculate/programs/{name}.js",
            env!("CARGO_MANIFEST_DIR")
        );
        let source = fs::read_to_string(file).unwrap();
        let optimized = rewrite(&source, &options).unwrap();
        assert_eq!(optimized.source, rewrite(&source, &options).unwrap().source);
        applied += optimized.applied;
        for signed_in in [false, true] {
            let (expected, _) = run(&source, false, signed_in);
            let (original, before) = run(&source, true, signed_in);
            let (changed, after) = run(&optimized.source, true, signed_in);
            assert_eq!(expected, original, "source vs bytecode for {name}");
            assert_eq!(expected, changed, "rewritten bytecode for {name}");
            if name == "branches" {
                assert!(changed.contains(if signed_in { "dashboard" } else { "login" }));
                assert_eq!(changed.contains("login"), !signed_in);
            }
            eprintln!("{name} signed_in={signed_in} total pack bytes {before} -> {after}");
        }
    }
    assert!(applied > 0);
}
