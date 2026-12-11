// SPDX-License-Identifier: MIT

use std::time::Instant;

use oxreact_a11y::{ProjectionCache, build};
use oxreact_journal::{BatchDecoder, BatchWriter};
use oxreact_mirror::Document;
use oxreact_types::{
    DocumentId, NodeId, Rect,
    a11y::A11yNodeIds,
    journal::{AtomKind, Opcode},
};

#[test]
fn ten_thousand_name_readers_and_labels_keep_tree_order() {
    let root = NodeId::from_raw(1);
    let mut doc = Document::new(root, style::context::QuirksMode::NoQuirks).unwrap();
    let mut w = BatchWriter::new();
    let mut atom = |kind, s: &str| {
        w.intern(kind, &s.encode_utf16().collect::<Vec<_>>())
            .unwrap()
    };
    let ns = atom(AtomKind::Namespace, "http://www.w3.org/1999/xhtml");
    let label = atom(AtomKind::Tag, "label");
    let button = atom(AtomKind::Tag, "button");
    let id = atom(AtomKind::Attribute, "id");
    let target = atom(AtomKind::Attribute, "for");
    let source = atom(AtomKind::Attribute, "aria-labelledby");
    w.record(Opcode::CreateElement, 0, 2, button, ns).unwrap();
    w.record(Opcode::SetAttr, 0, 2, id, "target").unwrap();
    w.record(Opcode::Insert, 0, 1, 2, 0).unwrap();
    // Tree order is deliberately the reverse of node-ID order.
    for n in (0..10_000).rev() {
        let item = n + 3;
        w.record(Opcode::CreateElement, 0, item, label, ns).unwrap();
        w.record(Opcode::SetAttr, 0, item, target, "target")
            .unwrap();
        w.record(Opcode::SetAttr, 0, item, source, "common")
            .unwrap();
        if n == 0 || n == 9_999 {
            w.record(Opcode::SetAttr, 0, item, id, "common").unwrap();
        }
        w.record(Opcode::Insert, 0, 1, item, 0).unwrap();
    }
    let mut decoder = BatchDecoder::new(root).unwrap();
    for batch in w.finish() {
        doc.apply_journal(&mut decoder, &batch).unwrap();
    }
    doc.set_accessibility_tracking(true);
    let base = "https://app.test/".parse().unwrap();
    let mut ids = A11yNodeIds::default();
    let mut cache = ProjectionCache::default();
    for pass in ["initial", "warm"] {
        let start = Instant::now();
        let snapshot = build(
            &doc,
            DocumentId::ROOT,
            &mut ids,
            &base,
            Some(&mut cache),
            |_| Rect::default(),
        )
        .unwrap();
        eprintln!("10k name readers and labels {pass}: {:?}", start.elapsed());
        let labels = snapshot.nodes[1].1.labelled_by();
        assert_eq!(labels.len(), 10_000);
        for ((id, node), expected) in snapshot.nodes[2..].iter().zip(labels) {
            assert_eq!(id, expected);
            assert_eq!(node.labelled_by(), &labels[..1]);
        }
    }
}
