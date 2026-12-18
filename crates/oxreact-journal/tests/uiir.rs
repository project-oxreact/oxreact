// SPDX-License-Identifier: MIT
//! UIIR shadow matching on real wire batches (roadmap M6). Batches are
//! written with the journal's own `BatchWriter` and validated by the same
//! `BatchDecoder` the runtime uses.

use std::sync::{Arc, Mutex};

use oxreact_journal::uiir::{
    AtomBinding, COMPACT_HEADER_SIZE, CompactError, CompiledModule, InferConfig, Inference,
    Matcher, ShadowConfig, ShadowMode, ShadowSession, ShadowTap, Stop, expand_to_batch,
    initial_batches, same_records, shadow_tap_file,
};
use oxreact_journal::{
    Asset, BatchDecoder, BatchWriter, JournalTap, TapBatch, TapEvent, TapFrame, TapHeader,
    TapWriter,
};
use oxreact_types::journal::{AtomKind, Opcode, Record, STYLE_IMPORTANT};
use oxreact_types::pack::{
    BATCH_DIR_ENTRY_SIZE, BatchDirEntry, DOCUMENT_HEADER_SIZE, DOCUMENT_PATH, DocumentHeader,
    QuirksMode,
};
use oxreact_types::uiir::{Module, Op, OpKind, Operand, SlotKind, Template, ValidModule};
use oxreact_types::{DocumentId, NodeId};

fn s(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn op(kind: OpKind, a: Operand, b: Operand, c: Operand) -> Op {
    Op {
        kind,
        flags: 0,
        a,
        b,
        c,
    }
}

/// `<div class=$1 data-testid="row"><span>$0</span></div>`, in the order
/// React's complete phase writes it: children first, then the parent.
fn row_module() -> ValidModule {
    use Operand::*;
    Module {
        strings: vec![s("span"), s("div"), s("class"), s("data-testid"), s("row")],
        templates: vec![Template {
            id: 1,
            name: 4,
            required_flags: 0,
            nodes: 3,
            slots: vec![SlotKind::Text, SlotKind::Text],
            ops: vec![
                op(OpKind::CreateElement, Local(0), Atom(0), Zero),
                op(OpKind::CreateText, Local(1), Slot(0), Zero),
                op(OpKind::Insert, Local(0), Local(1), Zero),
                op(OpKind::CreateElement, Local(2), Atom(1), Zero),
                op(OpKind::Insert, Local(2), Local(0), Zero),
                op(OpKind::SetAttr, Local(2), Atom(2), Slot(1)),
                op(OpKind::SetAttr, Local(2), Atom(3), String(4)),
            ],
        }],
        ..Module::default()
    }
    .validate()
    .unwrap()
}

const ROW_RECORDS: usize = 7;

/// Writes journal batches with fresh node ids.
struct Stream {
    writer: BatchWriter,
    next: u32,
}

impl Stream {
    fn new() -> Self {
        Self {
            writer: BatchWriter::new(),
            next: 0,
        }
    }

    fn node(&mut self) -> u32 {
        self.next += 1;
        NodeId::new(self.next, 0).unwrap().raw()
    }

    fn atom(&mut self, kind: AtomKind, text: &str) -> u32 {
        self.writer.intern(kind, &s(text)).unwrap()
    }

    /// Defines every atom the rows use, so later rows carry no DEFINE_ATOM.
    fn atoms(&mut self) {
        for (kind, text) in [
            (AtomKind::Tag, "span"),
            (AtomKind::Tag, "div"),
            (AtomKind::Attribute, "class"),
            (AtomKind::Attribute, "data-testid"),
            (AtomKind::Attribute, "title"),
            (AtomKind::CssProperty, "color"),
        ] {
            self.atom(kind, text);
        }
    }

    fn rec(&mut self, op: Opcode, a: u32, b: u32, c: u32) {
        self.writer.record(op, 0, a, b, c).unwrap();
    }

    fn row_with(&mut self, label: &str, class: &str, testid: &str) -> u32 {
        let span_tag = self.atom(AtomKind::Tag, "span");
        let span = self.node();
        self.rec(Opcode::CreateElement, span, span_tag, 0);
        let text = self.node();
        self.writer
            .record(Opcode::CreateText, 0, text, label, 0u32)
            .unwrap();
        self.rec(Opcode::Insert, span, text, 0);
        let div_tag = self.atom(AtomKind::Tag, "div");
        let div = self.node();
        self.rec(Opcode::CreateElement, div, div_tag, 0);
        self.rec(Opcode::Insert, div, span, 0);
        let class_atom = self.atom(AtomKind::Attribute, "class");
        self.writer
            .record(Opcode::SetAttr, 0, div, class_atom, class)
            .unwrap();
        let testid_atom = self.atom(AtomKind::Attribute, "data-testid");
        self.writer
            .record(Opcode::SetAttr, 0, div, testid_atom, testid)
            .unwrap();
        div
    }

    fn row(&mut self, label: &str) -> u32 {
        self.row_with(label, "row even", "row")
    }

    fn container(&mut self) -> u32 {
        let tag = self.atom(AtomKind::Tag, "div");
        let id = self.node();
        self.rec(Opcode::CreateElement, id, tag, 0);
        id
    }

    fn end(&mut self) {
        self.writer.end_batch();
    }

    fn finish(self) -> Vec<Vec<u8>> {
        self.writer.finish()
    }
}

fn compare() -> ShadowConfig {
    ShadowConfig {
        mode: ShadowMode::Compare,
        ..ShadowConfig::default()
    }
}

fn session(module: &ValidModule) -> ShadowSession {
    ShadowSession::new(
        CompiledModule::new(module.clone()),
        compare(),
        NodeId::NONE,
        &[],
    )
    .unwrap()
}

/// Decodes a batch with a fresh decoder that has seen `before`.
fn records_of(before: &[Vec<u8>], bytes: &[u8]) -> Vec<Record> {
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    for b in before {
        decoder.validate(b).unwrap().commit();
    }
    decoder.validate(bytes).unwrap().records().collect()
}

#[test]
fn matches_rows_and_expands_to_the_same_records() {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    let rows: Vec<u32> = (0..5).map(|i| stream.row(&format!("label {i}"))).collect();
    for row in rows {
        stream.rec(Opcode::Insert, list, row, 0);
    }
    let batches = stream.finish();
    let mut session = session(&row_module());
    let outcome = session.batch(&batches[0]).expect("shadow ran");
    assert_eq!(outcome.instances, 5);
    assert_eq!(outcome.matched_records, 5 * ROW_RECORDS);
    assert!(outcome.compact.len() < batches[0].len());

    // The expansion is a valid batch with the same records, string
    // operands compared by text.
    let mut a = BatchDecoder::new(NodeId::NONE).unwrap();
    let mut b = BatchDecoder::new(NodeId::NONE).unwrap();
    let original = a.validate(&batches[0]).unwrap();
    let expanded = b.validate(&outcome.expanded).unwrap();
    let x: Vec<Record> = original.records().collect();
    let y: Vec<Record> = expanded.records().collect();
    assert_eq!(
        same_records(&x, original.strings(), &y, expanded.strings()),
        Ok(())
    );
    // Node, atom and numeric words are identical; only string indices move.
    for (p, q) in x.iter().zip(&y) {
        assert_eq!((p.op, p.flags, p.a), (q.op, q.flags, q.a));
    }
    let report = session.report();
    assert_eq!(report.stopped, None);
    assert_eq!(report.per_template, vec![5]);
}

#[test]
fn off_mode_does_no_work_and_never_changes_a_batch() {
    let mut stream = Stream::new();
    stream.atoms();
    stream.row("a");
    let batches = stream.finish();
    let mut off = ShadowSession::new(
        CompiledModule::new(row_module()),
        ShadowConfig::default(),
        NodeId::NONE,
        &[],
    )
    .unwrap();
    assert!(!off.matching());
    assert!(off.batch(&batches[0]).is_none());
    assert_eq!(off.report().batches, 0);
    assert_eq!(ShadowConfig::default().mode, ShadowMode::Off);
}

#[test]
fn a_constant_mismatch_forwards_ordinary_records() {
    let mut stream = Stream::new();
    stream.atoms();
    stream.row_with("a", "row", "other");
    stream.row("b");
    let batches = stream.finish();
    let outcome = session(&row_module()).batch(&batches[0]).unwrap();
    assert_eq!(outcome.instances, 1, "only the row whose constant agrees");
}

#[test]
fn an_atom_defined_inside_a_row_is_a_barrier() {
    // Without `atoms()`, the first row's DEFINE_ATOM records sit inside it.
    let mut stream = Stream::new();
    stream.row("first");
    stream.row("second");
    stream.row("third");
    let batches = stream.finish();
    let outcome = session(&row_module()).batch(&batches[0]).unwrap();
    assert_eq!(outcome.instances, 2);
}

#[test]
fn an_explicit_barrier_splits_a_row() {
    let mut stream = Stream::new();
    stream.atoms();
    stream.row("a");
    stream.row("b");
    let batches = stream.finish();
    let first_row = 6; // six DEFINE_ATOM records precede the rows
    let mut session = session(&row_module());
    let outcome = session
        .batch_with_barriers(&batches[0], &[first_row + ROW_RECORDS + 3])
        .unwrap();
    assert_eq!(outcome.instances, 1);
    // A barrier at the very start of a row does not split it.
    let mut other = self::session(&row_module());
    let outcome = other
        .batch_with_barriers(&batches[0], &[first_row, first_row + ROW_RECORDS])
        .unwrap();
    assert_eq!(outcome.instances, 2);
}

#[test]
fn matching_never_spans_two_flushes() {
    let mut stream = Stream::new();
    stream.atoms();
    stream.row("whole");
    // Split a row between two batches by hand.
    let span_tag = stream.atom(AtomKind::Tag, "span");
    let span = stream.node();
    stream.rec(Opcode::CreateElement, span, span_tag, 0);
    let text = stream.node();
    stream
        .writer
        .record(Opcode::CreateText, 0, text, "split", 0u32)
        .unwrap();
    stream.rec(Opcode::Insert, span, text, 0);
    stream.end();
    let div_tag = stream.atom(AtomKind::Tag, "div");
    let div = stream.node();
    stream.rec(Opcode::CreateElement, div, div_tag, 0);
    stream.rec(Opcode::Insert, div, span, 0);
    let class = stream.atom(AtomKind::Attribute, "class");
    stream
        .writer
        .record(Opcode::SetAttr, 0, div, class, "row even")
        .unwrap();
    let testid = stream.atom(AtomKind::Attribute, "data-testid");
    stream
        .writer
        .record(Opcode::SetAttr, 0, div, testid, "row")
        .unwrap();
    let batches = stream.finish();
    assert_eq!(batches.len(), 2);
    let mut session = session(&row_module());
    assert_eq!(session.batch(&batches[0]).unwrap().instances, 1);
    assert_eq!(session.batch(&batches[1]).unwrap().instances, 0);
    // A row cut off by the end of its batch does not match either.
    let records = records_of(&[], &batches[0]);
    assert_eq!(records.len(), 6 + ROW_RECORDS + 3);
}

#[test]
fn an_outside_node_slot_never_binds_a_node_the_instance_created() {
    use Operand::*;
    // CREATE div, CREATE span, INSERT $0 <- span: the parent is an outside slot.
    let module = Module {
        strings: vec![s("div"), s("span")],
        templates: vec![Template {
            id: 9,
            name: oxreact_types::uiir::NO_NAME,
            required_flags: 0,
            nodes: 2,
            slots: vec![SlotKind::Node],
            ops: vec![
                op(OpKind::CreateElement, Local(0), Atom(0), Zero),
                op(OpKind::CreateElement, Local(1), Atom(1), Zero),
                op(OpKind::Insert, Slot(0), Local(1), Zero),
            ],
        }],
        ..Module::default()
    }
    .validate()
    .unwrap();
    let mut stream = Stream::new();
    stream.atoms();
    let outside = stream.container();
    // The parent is the div the window itself created: no match.
    let div = stream.container();
    let span_tag = stream.atom(AtomKind::Tag, "span");
    let span = stream.node();
    stream.rec(Opcode::CreateElement, span, span_tag, 0);
    stream.rec(Opcode::Insert, div, span, 0);
    // The parent is a node from before the window: a match.
    let tag = stream.atom(AtomKind::Tag, "div");
    let div2 = stream.node();
    stream.rec(Opcode::CreateElement, div2, tag, 0);
    let span2 = stream.node();
    stream.rec(Opcode::CreateElement, span2, span_tag, 0);
    stream.rec(Opcode::Insert, outside, span2, 0);
    let batches = stream.finish();
    let outcome = session(&module).batch(&batches[0]).unwrap();
    assert_eq!(outcome.instances, 1);
}

#[test]
fn a_reused_text_slot_must_carry_the_same_text() {
    use Operand::*;
    let module = Module {
        strings: vec![s("span"), s("title")],
        templates: vec![Template {
            id: 3,
            name: oxreact_types::uiir::NO_NAME,
            required_flags: 0,
            nodes: 2,
            slots: vec![SlotKind::Text],
            ops: vec![
                op(OpKind::CreateElement, Local(0), Atom(0), Zero),
                op(OpKind::CreateText, Local(1), Slot(0), Zero),
                op(OpKind::Insert, Local(0), Local(1), Zero),
                op(OpKind::SetAttr, Local(0), Atom(1), Slot(0)),
            ],
        }],
        ..Module::default()
    }
    .validate()
    .unwrap();
    let mut stream = Stream::new();
    stream.atoms();
    for (text, title) in [("same", "same"), ("one", "two")] {
        let tag = stream.atom(AtomKind::Tag, "span");
        let span = stream.node();
        stream.rec(Opcode::CreateElement, span, tag, 0);
        let node = stream.node();
        stream
            .writer
            .record(Opcode::CreateText, 0, node, text, 0u32)
            .unwrap();
        stream.rec(Opcode::Insert, span, node, 0);
        let attr = stream.atom(AtomKind::Attribute, "title");
        stream
            .writer
            .record(Opcode::SetAttr, 0, span, attr, title)
            .unwrap();
    }
    let batches = stream.finish();
    assert_eq!(session(&module).batch(&batches[0]).unwrap().instances, 1);
}

#[test]
fn record_flags_must_equal_the_template_flags() {
    use Operand::*;
    let module = Module {
        strings: vec![s("span"), s("color")],
        templates: vec![Template {
            id: 4,
            name: oxreact_types::uiir::NO_NAME,
            required_flags: 0,
            nodes: 1,
            slots: vec![SlotKind::Text],
            ops: vec![
                op(OpKind::CreateElement, Local(0), Atom(0), Zero),
                op(OpKind::SetStyle, Local(0), Atom(1), Slot(0)),
            ],
        }],
        ..Module::default()
    }
    .validate()
    .unwrap();
    let mut stream = Stream::new();
    stream.atoms();
    for flags in [STYLE_IMPORTANT, 0] {
        let tag = stream.atom(AtomKind::Tag, "span");
        let span = stream.node();
        stream.rec(Opcode::CreateElement, span, tag, 0);
        let color = stream.atom(AtomKind::CssProperty, "color");
        stream
            .writer
            .record(Opcode::SetStyle, flags, span, color, "red")
            .unwrap();
    }
    let batches = stream.finish();
    assert_eq!(session(&module).batch(&batches[0]).unwrap().instances, 1);
}

#[test]
fn an_atom_text_defined_under_two_ids_disables_its_templates() {
    let mut writer = BatchWriter::new();
    // DEFINE_ATOM by hand: "span" twice as a tag, under ids 1 and 2.
    for (id, text, kind) in [
        (1, "span", AtomKind::Tag),
        (2, "span", AtomKind::Tag),
        (3, "div", AtomKind::Tag),
        (4, "class", AtomKind::Attribute),
        (5, "data-testid", AtomKind::Attribute),
    ] {
        writer
            .record(Opcode::DefineAtom, 0, id, text, kind as u32)
            .unwrap();
    }
    let ids = [10, 11, 12].map(|slot| NodeId::new(slot, 0).unwrap().raw());
    writer
        .record(Opcode::CreateElement, 0, ids[0], 1u32, 0u32)
        .unwrap();
    writer
        .record(Opcode::CreateText, 0, ids[1], "x", 0u32)
        .unwrap();
    writer
        .record(Opcode::Insert, 0, ids[0], ids[1], 0u32)
        .unwrap();
    writer
        .record(Opcode::CreateElement, 0, ids[2], 3u32, 0u32)
        .unwrap();
    writer
        .record(Opcode::Insert, 0, ids[2], ids[0], 0u32)
        .unwrap();
    writer
        .record(Opcode::SetAttr, 0, ids[2], 4u32, "row even")
        .unwrap();
    writer
        .record(Opcode::SetAttr, 0, ids[2], 5u32, "row")
        .unwrap();
    let batches = writer.finish();
    let outcome = session(&row_module()).batch(&batches[0]).unwrap();
    assert_eq!(outcome.instances, 0, "an ambiguous atom never matches");
}

#[test]
fn atoms_learned_in_a_rolled_back_batch_are_forgotten() {
    let module = CompiledModule::new(row_module());
    let mut stream = Stream::new();
    stream.atoms();
    stream.end();
    stream.row("after");
    let batches = stream.finish();
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    let mut matcher = Matcher::new(Arc::clone(&module));
    let first = decoder.validate(&batches[0]).unwrap();
    let records: Vec<Record> = first.records().collect();
    matcher.match_batch(&records, first.strings(), &[]);
    matcher.rollback();
    first.commit();
    let second = decoder.validate(&batches[1]).unwrap();
    let records: Vec<Record> = second.records().collect();
    let matches = matcher.match_batch(&records, second.strings(), &[]);
    assert_eq!(matches.instances, 0, "the atoms were never committed");

    let mut fresh = Matcher::new(module);
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    let first = decoder.validate(&batches[0]).unwrap();
    let records: Vec<Record> = first.records().collect();
    fresh.match_batch(&records, first.strings(), &[]);
    fresh.commit();
    first.commit();
    let second = decoder.validate(&batches[1]).unwrap();
    let records: Vec<Record> = second.records().collect();
    assert_eq!(
        fresh.match_batch(&records, second.strings(), &[]).instances,
        1
    );
}

#[test]
fn an_invalid_flush_stops_the_shadow_for_good() {
    let mut stream = Stream::new();
    stream.atoms();
    stream.row("a");
    let batches = stream.finish();
    let mut session = session(&row_module());
    let mut bad = batches[0].clone();
    bad[16] = 0xEE; // the first record's opcode
    assert!(session.batch(&bad).is_none());
    assert!(matches!(session.report().stopped, Some(Stop::Invalid(_))));
    assert!(session.batch(&batches[0]).is_none(), "fail closed");
}

#[test]
fn malformed_compact_batches_are_rejected_without_panicking() {
    let module = CompiledModule::new(row_module());
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    let row = stream.row("a");
    stream.rec(Opcode::Insert, list, row, 0);
    let batches = stream.finish();
    let outcome = session(&row_module()).batch(&batches[0]).unwrap();
    let compact = outcome.compact;
    let binding = || AtomBinding::new(Arc::clone(&module));

    assert!(expand_to_batch(&module, &mut binding(), &compact).is_ok());
    assert_eq!(
        expand_to_batch(&module, &mut binding(), &compact[..10]),
        Err(CompactError::Header)
    );
    let mut magic = compact.clone();
    magic[0] ^= 1;
    assert_eq!(
        expand_to_batch(&module, &mut binding(), &magic),
        Err(CompactError::Header)
    );
    // Every prefix and every single-bit flip fails cleanly or expands.
    for len in 0..compact.len() {
        let _ = expand_to_batch(&module, &mut binding(), &compact[..len]);
    }
    for index in 0..compact.len() {
        for bit in 0..8 {
            let mut copy = compact.clone();
            copy[index] ^= 1 << bit;
            if let Ok(expanded) = expand_to_batch(&module, &mut binding(), &copy) {
                // Whatever expands is still checked by the decoder.
                let _ = BatchDecoder::new(NodeId::NONE).unwrap().validate(&expanded);
            }
        }
    }
    // Hand-made segments.
    let with_body = |body: &[u32]| {
        let mut out = Vec::new();
        for word in [u32::from_le_bytes(*b"OXUC"), 1, body.len() as u32 * 4, 0, 0] {
            out.extend(word.to_le_bytes());
        }
        for word in body {
            out.extend(word.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes()); // empty string table
        out
    };
    assert_eq!(
        expand_to_batch(&module, &mut binding(), &with_body(&[3 << 24])),
        Err(CompactError::Segment(3 << 24))
    );
    assert_eq!(
        expand_to_batch(&module, &mut binding(), &with_body(&[(2 << 24) | 7])),
        Err(CompactError::Template(7))
    );
    assert_eq!(
        expand_to_batch(&module, &mut binding(), &with_body(&[2 << 24, 1, 2])),
        Err(CompactError::Truncated)
    );
    assert_eq!(
        expand_to_batch(&module, &mut binding(), &with_body(&[1 << 24])),
        Err(CompactError::Segment(1 << 24)),
        "an empty raw run"
    );
    assert_eq!(
        expand_to_batch(
            &module,
            &mut binding(),
            &with_body(&[(1 << 24) | 0xFF_FFFF])
        ),
        Err(CompactError::Truncated)
    );
    // An instance whose text slot names a string the table does not have.
    let values = [2 << 24, 1, 2, 3, 0, 9];
    assert_eq!(
        expand_to_batch(&module, &mut binding(), &with_body(&values)),
        Err(CompactError::StringIndex(0))
    );
    // An instance before its atoms are bound cannot expand.
    let mut strings_one = with_body(&values);
    let len = strings_one.len();
    strings_one.truncate(len - 4);
    strings_one[12..16].copy_from_slice(&1u32.to_le_bytes());
    strings_one[16..20].copy_from_slice(&1u32.to_le_bytes());
    strings_one.extend(0u32.to_le_bytes());
    strings_one.extend(1u32.to_le_bytes());
    strings_one.extend(b"x\0");
    let mut fixed = strings_one.clone();
    let body = COMPACT_HEADER_SIZE + 4 * 4;
    fixed[body..body + 4].copy_from_slice(&0u32.to_le_bytes());
    fixed[body + 4..body + 8].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        expand_to_batch(&module, &mut binding(), &fixed),
        Err(CompactError::Expand(_))
    ));
}

#[test]
fn inference_proposes_the_row_template_with_constants_and_slots() {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    let rows: Vec<u32> = (0..8)
        .map(|i| {
            stream.row_with(
                &format!("label {i}"),
                if i % 2 == 0 { "row even" } else { "row odd" },
                "row",
            )
        })
        .collect();
    for row in rows {
        stream.rec(Opcode::Insert, list, row, 0);
    }
    let batches = stream.finish();
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    let decoded = decoder.validate(&batches[0]).unwrap();
    let records: Vec<Record> = decoded.records().collect();
    let config = InferConfig::default();
    let mut inference = Inference::new();
    inference.add_batch(&records, decoded.strings(), &config);
    let (module, rejected) = inference.finish(&config);
    assert!(rejected.is_empty());
    let template = &module.templates()[0];
    assert_eq!(template.ops.len(), ROW_RECORDS);
    assert_eq!(template.slots, vec![SlotKind::Text, SlotKind::Text]);
    assert!(matches!(template.ops[6].c, Operand::String(i) if module.string(i) == s("row")));
    // The inferred module round-trips and matches every row.
    let module = ValidModule::decode(&module.encode()).unwrap();
    let outcome = session(&module).batch(&batches[0]).unwrap();
    assert_eq!(outcome.instances, 8);
    // Too few blocks propose nothing.
    let mut sparse = Inference::new();
    sparse.add_batch(&records[..6 + 3 * ROW_RECORDS], decoded.strings(), &config);
    assert!(sparse.finish(&config).0.templates().is_empty());
}

/// A document node slot the streams never allocate.
const DOCUMENT: NodeId = NodeId::from_raw(0x00F0_0000);

/// document.bin with the given initial batches.
fn document_bin(document: NodeId, batches: &[Vec<u8>]) -> Vec<u8> {
    let directory = DOCUMENT_HEADER_SIZE as u64;
    let mut data_at = directory + (batches.len() * BATCH_DIR_ENTRY_SIZE) as u64;
    let mut entries: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    for batch in batches {
        entries.extend(
            BatchDirEntry {
                offset: data_at,
                len: batch.len() as u64,
            }
            .encode(),
        );
        data.extend(batch);
        data_at += batch.len() as u64;
    }
    let header = DocumentHeader {
        quirks_mode: QuirksMode::Standards,
        document_node_id: document,
        batch_count: batches.len() as u32,
        batch_dir_offset: directory,
        script_strings_offset: data_at,
        script_strings_len: 0,
        script_count: 0,
        script_table_offset: data_at,
    };
    let mut out = header.encode().to_vec();
    out.extend(entries);
    out.extend(data);
    out
}

#[derive(Default)]
struct Recorder(Mutex<Vec<Vec<u8>>>);

impl JournalTap for Recorder {
    fn batch(&self, _: DocumentId, bytes: &[u8], _: &[(u32, &[u8])]) {
        self.0.lock().unwrap().push(bytes.to_vec());
    }
    fn frame(&self, _: TapFrame) {}
}

#[test]
fn the_shadow_tap_forwards_every_flush_unchanged_and_shadows_the_root() {
    let mut stream = Stream::new();
    stream.atoms();
    stream.end();
    let list = stream.container();
    let row = stream.row("a");
    stream.rec(Opcode::Insert, list, row, 0);
    let batches = stream.finish();
    let document = document_bin(DOCUMENT, &batches[..1]);
    assert_eq!(initial_batches(&document).unwrap().1.len(), 1);
    let module = CompiledModule::new(row_module());

    for mode in [ShadowMode::Off, ShadowMode::Compare] {
        let inner = Arc::new(Recorder::default());
        let tap = ShadowTap::new(
            Arc::clone(&module),
            ShadowConfig {
                mode,
                ..ShadowConfig::default()
            },
            Some(&document),
            Some(inner.clone() as Arc<dyn JournalTap>),
        )
        .unwrap();
        tap.batch(DocumentId::ROOT, &batches[1], &[]);
        assert_eq!(*inner.0.lock().unwrap(), vec![batches[1].clone()]);
        let reports = tap.reports();
        match mode {
            ShadowMode::Off => assert!(reports.is_empty()),
            ShadowMode::Compare => {
                let report = reports[0].1.as_ref().unwrap();
                assert_eq!((report.batches, report.instances), (1, 1));
            }
        }
    }
    assert!(ShadowTap::new(module, compare(), Some(&[0; 8]), None).is_err());
}

#[test]
fn a_recorded_tap_file_is_shadowed_in_order() {
    let mut stream = Stream::new();
    stream.atoms();
    stream.end();
    let list = stream.container();
    for i in 0..3 {
        let row = stream.row(&format!("{i}"));
        stream.rec(Opcode::Insert, list, row, 0);
        stream.end();
    }
    let batches = stream.finish();
    let document = document_bin(DOCUMENT, &batches[..1]);
    let mut writer = TapWriter::new(Vec::new(), &TapHeader::new("test", "test", 0, 0)).unwrap();
    writer
        .write(&TapEvent::Asset(Asset {
            path: DOCUMENT_PATH.to_owned(),
            mime: "application/octet-stream".to_owned(),
            bytes: document,
        }))
        .unwrap();
    for bytes in &batches[1..] {
        writer
            .write(&TapEvent::Batch(TapBatch {
                document: DocumentId::ROOT.0,
                bytes: bytes.clone(),
                staged: Vec::new(),
            }))
            .unwrap();
    }
    let file = writer.finish(0).unwrap();
    let mut seen = 0;
    let report = shadow_tap_file(
        file.as_slice(),
        CompiledModule::new(row_module()),
        compare(),
        |_, outcome| {
            seen += 1;
            assert_eq!(outcome.unwrap().instances, 1);
        },
    )
    .unwrap();
    assert_eq!(seen, 3);
    assert_eq!((report.batches, report.instances), (3, 3));
    assert!(report.compact_bytes < report.original_bytes);
}
