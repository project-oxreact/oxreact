// SPDX-License-Identifier: MIT
//! Exercise real DOM transactions across two isolated QuickJS realms.
use std::{io::Write, path::Path, sync::Arc};

use oxreact_assets::Pack;
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_compact::CompactDocument;
use oxreact_types::pack::{DOCUMENT_PATH, MANIFEST_PATH};

fn open(dir: &Path, app: &str) -> CompactDocument {
    let mut builder = PackBuilder::new();
    let doc = compile_html_to_document_bin("<!doctype html><body>", "/index.html").unwrap();
    builder
        .add_entry(
            DOCUMENT_PATH,
            MimeSpec::from_mime("application/octet-stream"),
            doc.bytes,
        )
        .unwrap();
    builder
        .add_entry(
            MANIFEST_PATH,
            MimeSpec::from_mime("application/json"),
            serde_json::to_vec(&serde_json::json!({"app_name":app, "entry_html":"/index.html"}))
                .unwrap(),
        )
        .unwrap();
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let pack = Arc::new(Pack::open_file(file).unwrap());
    CompactDocument::open_configured(pack, 320, 200, 1., None, |b| {
        b.set_storage_root(dir.to_owned());
        Ok(())
    })
    .unwrap()
}

#[test]
fn transactions_reopen_preserving_graphs_and_application_boundaries() {
    let root = tempfile::tempdir().unwrap();
    for (app, expected) in [("one", "new"), ("one", "loaded"), ("two", "new")] {
        let d = open(root.path(), app);
        d.eval(
            r#"
          globalThis.statusResult = 'pending';
          const request = indexedDB.open('a/b\ud800', 1);
          request.onerror = () => statusResult = String(request.error);
          request.onupgradeneeded = () => request.result.createObjectStore('values');
          request.onsuccess = () => {
            const db = request.result;
            const tx = db.transaction('values', 'readwrite');
            const store = tx.objectStore('values');
            let found;
            tx.onabort = () => statusResult = 'aborted';
            tx.oncomplete = () => { statusResult = found; db.close(); };
            const read = store.get('key');
            read.onsuccess = () => {
              const value = read.result;
              if (value === undefined) {
                const data = new Map();
                data.set(data, new Uint8Array([7, 42]));
                Promise.resolve().then(() => store.put(data, 'key'));
                found = 'new';
              } else {
                found = value.get(value)[1] === 42 ? 'loaded' : 'corrupt';
              }
            };
          };
          void 0;
        "#,
        )
        .unwrap();
        for _ in 0..16 {
            d.pump().unwrap();
            if d.eval("statusResult").unwrap() != "pending" {
                break;
            }
        }
        assert_eq!(d.eval("statusResult").unwrap(), expected);
        d.shutdown().unwrap();
    }
}
