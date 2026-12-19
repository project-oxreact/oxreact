// SPDX-License-Identifier: MIT
//! UIIR shadow matching on real wire batches (roadmap M6). Batches are
//! written with the journal's own `BatchWriter` and validated by the same
//! `BatchDecoder` the runtime uses.

use std::sync::{Arc, Mutex};

use oxreact_journal::uiir::{
    AtomBinding, COMPACT_HEADER_SIZE, CompactBatchError, CompactError, CompiledModule, CostModel,
    DocumentPlan, InferConfig, Inference, MAX_CANDIDATES, Matcher, Plan, PlanConfig, PlanStats,
    PoolCandidate, PoolCategories, PoolStats, PoolTrainer, ShadowConfig, ShadowMode, ShadowSession,
    ShadowTap, Stop, TemplateStats, add_pools, add_template_stats, encode_compact, expand_to_batch,
    initial_batches, pool_operand, replay_config, same_records, scan_svg_paths, select,
    shadow_tap_file,
};
use oxreact_journal::{
    Asset, BatchDecoder, BatchWriter, JournalTap, TapBatch, TapEvent, TapFrame, TapHeader,
    TapWriter,
};
use oxreact_types::journal::{AtomKind, NodeType, Opcode, Record, STYLE_IMPORTANT};
use oxreact_types::pack::{
    BATCH_DIR_ENTRY_SIZE, BatchDirEntry, DOCUMENT_HEADER_SIZE, DOCUMENT_PATH, DocumentHeader,
    QuirksMode,
};
use oxreact_types::uiir::{
    Module, Op, OpKind, Operand, PoolCategory, PoolKind, SlotKind, Template, ValidModule,
};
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
        for word in [
            u32::from_le_bytes(*b"OXUC"),
            2,
            body.len() as u32 * 4,
            0,
            0,
            0,
        ] {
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

// ---------------------------------------------------------------------------
// Planned validation: the decoder checks template instances with one proof.
// Every test compares it with plain validation of the same batches.

/// The row inserted into an outside list: the list is a node slot.
fn list_row_module() -> ValidModule {
    let mut module = row_module().into_module();
    let template = &mut module.templates[0];
    template.slots.push(SlotKind::Node);
    template.ops.push(op(
        OpKind::Insert,
        Operand::Slot(2),
        Operand::Local(2),
        Operand::Zero,
    ));
    module.validate().unwrap()
}

const LIST_ROW_RECORDS: usize = ROW_RECORDS + 1;

impl Stream {
    fn list_row(&mut self, list: u32, label: &str) -> u32 {
        let row = self.row(label);
        self.rec(Opcode::Insert, list, row, 0);
        row
    }
}

fn planned(module: &ValidModule, config: PlanConfig) -> BatchDecoder {
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    decoder.install_plan(DocumentPlan::new(
        Plan::new(CompiledModule::new(module.clone())),
        config,
    ));
    decoder
}

/// Validates `batches` with a plain and a planned decoder. Each result, the
/// accepted bytes and the acknowledged state must be the same.
fn assert_same_as_plain(
    module: &ValidModule,
    batches: &[Vec<u8>],
    config: PlanConfig,
) -> PlanStats {
    let mut plain = BatchDecoder::new(NodeId::NONE).unwrap();
    let mut fast = planned(module, config);
    for (index, bytes) in batches.iter().enumerate() {
        match (plain.validate(bytes), fast.validate(bytes)) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.record_bytes(), b.record_bytes());
                assert!(a.records().eq(b.records()), "batch {index}");
                a.commit();
                b.commit();
            }
            (Err(a), Err(b)) => assert_eq!(a, b, "batch {index}"),
            (a, b) => panic!(
                "batch {index}: plain {:?}, planned {:?}",
                a.map(|_| ()),
                b.map(|_| ())
            ),
        }
        assert_eq!(plain.snapshot(), fast.snapshot(), "batch {index}");
    }
    fast.plan().unwrap().stats()
}

fn list_rows(count: usize) -> Vec<Vec<u8>> {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    stream.end();
    for i in 0..count {
        stream.list_row(list, &format!("label {i}"));
    }
    stream.finish()
}

#[test]
fn planned_validation_proves_instances_and_equals_plain_validation() {
    let batches = list_rows(6);
    let stats = assert_same_as_plain(&list_row_module(), &batches, PlanConfig::default());
    assert_eq!(stats.instances, 6);
    assert_eq!(stats.matched_records, 6 * LIST_ROW_RECORDS as u64);
    assert_eq!(stats.refuted, 0);
    assert!(!stats.disabled);
    // The row module without the list slot matches the same rows.
    let stats = assert_same_as_plain(&row_module(), &batches, PlanConfig::default());
    assert_eq!(stats.instances, 6);
}

#[test]
fn every_single_bit_flip_gets_the_plain_result() {
    let batches = list_rows(3);
    let module = list_row_module();
    let records = 3 * LIST_ROW_RECORDS * 16;
    let mut refuted = 0;
    for byte in 0..16 + records + 8 {
        for bit in 0..8 {
            let mut copy = batches.clone();
            copy[1][byte] ^= 1 << bit;
            refuted += assert_same_as_plain(&module, &copy, PlanConfig::default()).refuted;
        }
    }
    assert!(refuted > 0, "some flips reach a proof and fail it");
}

#[test]
fn a_failed_proof_falls_back_to_the_plain_error() {
    let module = list_row_module();
    // The outside list was released in an earlier batch.
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    stream.end();
    stream.rec(Opcode::Release, list, 0, 0);
    stream.end();
    stream.list_row(list, "late");
    let stats = assert_same_as_plain(&module, &stream.finish(), PlanConfig::default());
    assert_eq!((stats.instances, stats.refuted), (0, 1));

    // A row whose text node reuses a live node's id.
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    stream.end();
    let span = stream.atom(AtomKind::Tag, "span");
    let div = stream.atom(AtomKind::Tag, "div");
    let class = stream.atom(AtomKind::Attribute, "class");
    let testid = stream.atom(AtomKind::Attribute, "data-testid");
    let write_row = |stream: &mut Stream, ids: [u32; 3]| {
        let [s, t, d] = ids;
        stream.rec(Opcode::CreateElement, s, span, 0);
        stream
            .writer
            .record(Opcode::CreateText, 0, t, "x", 0u32)
            .unwrap();
        stream.rec(Opcode::Insert, s, t, 0);
        stream.rec(Opcode::CreateElement, d, div, 0);
        stream.rec(Opcode::Insert, d, s, 0);
        stream
            .writer
            .record(Opcode::SetAttr, 0, d, class, "c")
            .unwrap();
        stream
            .writer
            .record(Opcode::SetAttr, 0, d, testid, "row")
            .unwrap();
        stream.rec(Opcode::Insert, list, d, 0);
    };
    let fresh = [stream.node(), stream.node(), stream.node()];
    write_row(&mut stream, [fresh[0], list, fresh[2]]);
    stream.end();
    // Two locals with one id.
    write_row(&mut stream, [fresh[0], fresh[0], fresh[2]]);
    stream.end();
    // A generation that skips one.
    let next = NodeId::new(NodeId::from_raw(fresh[1]).slot(), 1)
        .unwrap()
        .raw();
    write_row(&mut stream, [fresh[0], next, fresh[2]]);
    stream.end();
    // The same row, valid, still proves.
    write_row(&mut stream, fresh);
    let batches = stream.finish();
    // All three match the row's shape and fail the proof. In the first, the
    // local that reuses the live list's id is not fresh. A capturing plan
    // applies the exact rules, under which an outside node may not be one
    // of the instance's own locals, so it rejects the first structurally.
    for (bad, refuted, exact) in [(1, 1, 0), (2, 1, 1), (3, 1, 1)] {
        let batches = [batches[0].clone(), batches[bad].clone()];
        let stats = assert_same_as_plain(&module, &batches, PlanConfig::default());
        assert_eq!(
            (stats.instances, stats.refuted),
            (0, refuted),
            "batch {bad}"
        );
        let capture = PlanConfig {
            capture: true,
            ..PlanConfig::default()
        };
        let stats = assert_same_as_plain(&module, &batches, capture);
        assert_eq!((stats.instances, stats.refuted), (0, exact), "batch {bad}");
    }
    let stats = assert_same_as_plain(
        &module,
        &[batches[0].clone(), batches[4].clone()],
        PlanConfig::default(),
    );
    assert_eq!(stats.instances, 1);
}

#[test]
fn a_template_element_local_keeps_its_template_flag() {
    use Operand::*;
    let html = "http://www.w3.org/1999/xhtml";
    let module = Module {
        strings: vec![s("template"), s(html), s("div"), s("class")],
        templates: vec![Template {
            id: 1,
            name: oxreact_types::uiir::NO_NAME,
            required_flags: 0,
            nodes: 2,
            slots: vec![SlotKind::Text],
            ops: vec![
                op(OpKind::CreateElement, Local(0), Atom(0), Atom(1)),
                op(OpKind::CreateElement, Local(1), Atom(2), Zero),
                op(OpKind::Insert, Local(1), Local(0), Zero),
                op(OpKind::SetAttr, Local(1), Atom(3), Slot(0)),
            ],
        }],
        ..Module::default()
    }
    .validate()
    .unwrap();
    for namespace in [true, false] {
        let mut stream = Stream::new();
        let template_tag = stream.atom(AtomKind::Tag, "template");
        let ns = stream.atom(AtomKind::Namespace, html);
        let div_tag = stream.atom(AtomKind::Tag, "div");
        let class = stream.atom(AtomKind::Attribute, "class");
        stream.end();
        let (t, d, fragment) = (stream.node(), stream.node(), stream.node());
        stream.rec(
            Opcode::CreateElement,
            t,
            template_tag,
            if namespace { ns } else { 0 },
        );
        stream.rec(Opcode::CreateElement, d, div_tag, 0);
        stream.rec(Opcode::Insert, d, t, 0);
        stream
            .writer
            .record(Opcode::SetAttr, 0, d, class, "c")
            .unwrap();
        // Template content names its owner, which must be an HTML template.
        stream.rec(
            Opcode::CreateNode,
            fragment,
            NodeType::DocumentFragment as u32,
            t,
        );
        let stats = assert_same_as_plain(&module, &stream.finish(), PlanConfig::default());
        // Without the namespace the template op does not match at all.
        assert_eq!(stats.instances, u64::from(namespace));
    }
}

#[test]
fn an_ambiguous_atom_disables_its_templates() {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    // "span" under a second id: the binding cannot choose.
    stream
        .writer
        .record(Opcode::DefineAtom, 0, 500, "span", AtomKind::Tag as u32)
        .unwrap();
    stream.end();
    stream.list_row(list, "a");
    let stats = assert_same_as_plain(&list_row_module(), &stream.finish(), PlanConfig::default());
    assert_eq!(stats.instances, 0);
}

#[test]
fn the_cost_guard_switches_matching_off() {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    let color = stream.atom(AtomKind::CssProperty, "color");
    stream.end();
    for i in 0..40 {
        stream
            .writer
            .record(
                Opcode::SetStyle,
                0,
                list,
                color,
                format!("#{i:06}").as_str(),
            )
            .unwrap();
        stream.end();
    }
    stream.list_row(list, "after");
    let config = PlanConfig {
        probation_records: 16,
        min_matched_percent: 50,
        capture: false,
        costs: None,
    };
    let stats = assert_same_as_plain(&list_row_module(), &stream.finish(), config);
    assert!(stats.disabled);
    assert_eq!(stats.instances, 0, "no matching after the guard tripped");
}

#[test]
fn a_barrier_keeps_an_instance_from_straddling_it() {
    let batches = list_rows(2);
    let mut decoder = planned(&list_row_module(), PlanConfig::default());
    decoder.validate(&batches[0]).unwrap().commit();
    decoder.plan_mut().unwrap().set_barriers(&[3]);
    decoder.validate(&batches[1]).unwrap().commit();
    assert_eq!(decoder.plan().unwrap().stats().instances, 1);
    // Barriers last one batch.
    let more = list_rows(2);
    let mut decoder = planned(&list_row_module(), PlanConfig::default());
    decoder.validate(&more[0]).unwrap().commit();
    decoder
        .plan_mut()
        .unwrap()
        .set_barriers(&[LIST_ROW_RECORDS]);
    decoder.validate(&more[1]).unwrap().commit();
    assert_eq!(
        decoder.plan().unwrap().stats().instances,
        2,
        "a barrier between rows"
    );
}

#[test]
fn an_uncommitted_batch_forgets_its_atoms() {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    stream.list_row(list, "a");
    let batches = stream.finish();
    let module = list_row_module();
    let mut decoder = planned(&module, PlanConfig::default());
    drop(decoder.validate(&batches[0]).unwrap());
    // The same atoms are new again: the binding rolled back with the batch.
    decoder.validate(&batches[0]).unwrap().commit();
    assert_eq!(decoder.plan().unwrap().stats().instances, 2);
    let mut plain = BatchDecoder::new(NodeId::NONE).unwrap();
    plain.validate(&batches[0]).unwrap().commit();
    assert_eq!(plain.snapshot(), decoder.snapshot());
}

#[test]
fn a_plan_installed_later_binds_the_decoders_atoms() {
    let batches = list_rows(2);
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    decoder.validate(&batches[0]).unwrap().commit();
    decoder.install_plan(DocumentPlan::new(
        Plan::new(CompiledModule::new(list_row_module())),
        PlanConfig::default(),
    ));
    decoder.validate(&batches[1]).unwrap().commit();
    assert_eq!(decoder.plan().unwrap().stats().instances, 2);
}

/// A sender that encodes with a capturing plan, and the reference receiver:
/// expand with a binding, then validate plainly.
fn compact_stream(module: &ValidModule, batches: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let compiled = CompiledModule::new(module.clone());
    let mut sender = planned(
        module,
        PlanConfig {
            capture: true,
            ..PlanConfig::default()
        },
    );
    batches
        .iter()
        .map(|bytes| {
            let decoded = sender.validate(bytes).unwrap();
            let records: Vec<Record> = decoded.records().collect();
            let compact = encode_compact(
                &compiled,
                &records,
                decoded.strings(),
                decoded.plan().unwrap().matches(),
                &[],
            );
            decoded.commit();
            compact
        })
        .collect()
}

/// Receives `compact` with `validate_compact` and with the reference path.
/// Both must accept or refuse alike, with the same bytes and state.
fn assert_receives_like_reference(
    module: &ValidModule,
    before: &[Vec<u8>],
    compact: &[u8],
) -> bool {
    let compiled = CompiledModule::new(module.clone());
    let mut fast = planned(module, PlanConfig::default());
    let mut plain = BatchDecoder::new(NodeId::NONE).unwrap();
    let mut binding = AtomBinding::new(Arc::clone(&compiled));
    let mut buffer = Vec::new();
    for bytes in before {
        let previous = fast.validate_compact(bytes, &mut buffer).unwrap();
        previous.commit();
        let expanded = expand_to_batch(&compiled, &mut binding, bytes).unwrap();
        binding.commit();
        plain.validate(&expanded).unwrap().commit();
    }
    let reference = expand_to_batch(&compiled, &mut binding, compact);
    let received = fast.validate_compact(compact, &mut buffer);
    let accepted = match (received, &reference) {
        (Ok(batch), Ok(expanded)) => {
            let expected = plain
                .validate(expanded)
                .expect("the reference accepts it too");
            assert_eq!(batch.record_bytes(), expected.record_bytes());
            assert_eq!(batch.strings().len(), expected.strings().len());
            batch.commit();
            expected.commit();
            true
        }
        (Err(CompactBatchError::Compact(error)), Err(expected)) => {
            assert_eq!(error, *expected);
            false
        }
        (Err(CompactBatchError::Journal(error)), Ok(expanded)) => {
            assert_eq!(plain.validate(expanded).map(|_| ()), Err(error));
            false
        }
        (received, reference) => panic!(
            "validate_compact {:?}, reference {:?}",
            received.map(|_| ()),
            reference.as_ref().map(|_| ())
        ),
    };
    assert_eq!(fast.snapshot(), plain.snapshot());
    accepted
}

#[test]
fn validate_compact_equals_expansion_then_plain_validation() {
    let module = list_row_module();
    let batches = list_rows(4);
    let compact = compact_stream(&module, &batches);
    assert!(compact[1].len() < batches[1].len());
    assert!(assert_receives_like_reference(
        &module,
        &compact[..1],
        &compact[1]
    ));
    // The receiver proves the instances it instantiates.
    let mut receiver = planned(&module, PlanConfig::default());
    let mut buffer = Vec::new();
    for bytes in &compact {
        let decoded = receiver.validate_compact(bytes, &mut buffer).unwrap();
        decoded.commit();
    }
    let stats = receiver.plan().unwrap().stats();
    assert_eq!((stats.instances, stats.refuted), (4, 0));
    // The same records as the original, strings compared by text.
    let mut plain = BatchDecoder::new(NodeId::NONE).unwrap();
    let mut receiver = planned(&module, PlanConfig::default());
    for (bytes, compact) in batches.iter().zip(&compact) {
        let a = plain.validate(bytes).unwrap();
        let b = receiver.validate_compact(compact, &mut buffer).unwrap();
        let (ra, rb): (Vec<Record>, Vec<Record>) = (a.records().collect(), b.records().collect());
        assert_eq!(same_records(&rb, b.strings(), &ra, a.strings()), Ok(()));
        a.commit();
        b.commit();
    }
}

#[test]
fn every_single_bit_flip_of_a_compact_batch_is_received_like_the_reference() {
    let module = list_row_module();
    let batches = list_rows(2);
    let compact = compact_stream(&module, &batches);
    let mut accepted = 0;
    for byte in 0..compact[1].len() {
        for bit in 0..8 {
            let mut copy = compact[1].clone();
            copy[byte] ^= 1 << bit;
            accepted += usize::from(assert_receives_like_reference(
                &module,
                &compact[..1],
                &copy,
            ));
        }
    }
    assert!(
        accepted > 0,
        "flips of node ids and texts can still validate"
    );
    for len in 0..compact[1].len() {
        assert_receives_like_reference(&module, &compact[..1], &compact[1][..len]);
    }
}

#[test]
fn validate_compact_needs_a_plan_and_checks_pooled_strings() {
    let module = list_row_module();
    let batches = list_rows(1);
    let compact = compact_stream(&module, &batches);
    let mut buffer = Vec::new();
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    assert!(matches!(
        decoder.validate_compact(&compact[0], &mut buffer),
        Err(CompactBatchError::NoPlan)
    ));

    // A string sent by reference to a module string with the same text.
    let compiled = CompiledModule::new(module.clone());
    let mut sender = BatchDecoder::new(NodeId::NONE).unwrap();
    sender.validate(&batches[0]).unwrap().commit();
    let decoded = sender.validate(&batches[1]).unwrap();
    let records: Vec<Record> = decoded.records().collect();
    let strings = decoded.strings();
    let row = (0..strings.len() as u32)
        .find(|&i| strings.get(i).unwrap().to_string_lossy() == "row")
        .unwrap();
    let all_raw = oxreact_journal::uiir::Matches {
        segments: vec![oxreact_journal::uiir::Segment::Raw {
            start: 0,
            len: records.len() as u32,
        }],
        ..Default::default()
    };
    let pooled = encode_compact(&compiled, &records, strings, &all_raw, &[(row, 4)]);
    let inline = encode_compact(&compiled, &records, strings, &all_raw, &[]);
    // Three units out, one eight-byte pair in: short strings are not worth it.
    assert_eq!(pooled.len(), inline.len() + 8 - 2 * 3);
    assert!(assert_receives_like_reference(
        &module,
        &compact[..1],
        &pooled
    ));

    // Pooled entries must be ordered, in range and carry no inline text.
    let count = u32::from_le_bytes(pooled[12..16].try_into().unwrap());
    let tail = pooled.len() - 8;
    let mut bad = pooled.clone();
    bad[tail + 4..].copy_from_slice(&99u32.to_le_bytes());
    let mut no_plan = planned(&module, PlanConfig::default());
    no_plan.validate(&batches[0]).unwrap().commit();
    assert!(matches!(
        no_plan.validate_compact(&bad, &mut buffer),
        Err(CompactBatchError::Compact(CompactError::Pooled(_)))
    ));
    let mut bad = pooled.clone();
    bad[tail..tail + 4].copy_from_slice(&count.to_le_bytes());
    assert!(matches!(
        no_plan.validate_compact(&bad, &mut buffer),
        Err(CompactBatchError::Compact(CompactError::Pooled(_)))
    ));
    let non_empty = (0..count)
        .find(|&i| i != row && strings.get(i).is_some_and(|t| t.units().len() > 0))
        .unwrap();
    let mut bad = pooled.clone();
    bad[tail..tail + 4].copy_from_slice(&non_empty.to_le_bytes());
    assert!(no_plan.validate_compact(&bad, &mut buffer).is_err());
}

// Typed pools: SVG paths, styles and resources sent by reference.

fn pooled_module() -> ValidModule {
    let entry = |kind, property: Option<&str>, text: &str| PoolCandidate {
        kind,
        property: property.map(s),
        text: s(text),
    };
    let entries = vec![
        entry(PoolKind::SvgPath, None, "M0 0L10 10Z"),
        entry(PoolKind::Declaration, Some("transform"), "translateY(40px)"),
        entry(PoolKind::DeclarationList, None, "top:0px;height:19px"),
        entry(PoolKind::Url, None, "/assets/logo.svg"),
        entry(PoolKind::StyleSheet, None, ".row{color:red}"),
        entry(
            PoolKind::FontFace,
            None,
            r#"{"source":{"css":"url(a.woff2)"}}"#,
        ),
    ];
    let (module, rejected) = add_pools(list_row_module(), &entries).unwrap();
    assert!(rejected.is_empty(), "{rejected:?}");
    module
}

/// A list, then one batch with pool candidates around a list row.
fn resource_batches() -> Vec<Vec<u8>> {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    stream.end();
    let path_tag = stream.atom(AtomKind::Tag, "path");
    let d = stream.atom(AtomKind::Attribute, "d");
    let data_d = stream.atom(AtomKind::Attribute, "data-d");
    let style = stream.atom(AtomKind::Attribute, "style");
    let src = stream.atom(AtomKind::Attribute, "src");
    let transform = stream.atom(AtomKind::CssProperty, "transform");
    let left = stream.atom(AtomKind::CssProperty, "left");
    let path = stream.node();
    stream.rec(Opcode::CreateElement, path, path_tag, 0);
    let w = &mut stream.writer;
    // Pooled: a path at `d`.
    w.record(Opcode::SetAttr, 0, path, d, "M0 0L10 10Z")
        .unwrap();
    // The same text at another attribute is not a path.
    w.record(Opcode::SetAttr, 0, path, data_d, "M0 0L10 10Z")
        .unwrap();
    // Too short to be worth a reference.
    w.record(Opcode::SetAttr, 0, path, d, "M1 1").unwrap();
    // Pooled: the entry's property. Not pooled: another property.
    w.record(Opcode::SetStyle, 0, path, transform, "translateY(40px)")
        .unwrap();
    w.record(Opcode::SetStyle, 0, path, left, "translateY(40px)")
        .unwrap();
    w.record(Opcode::SetAttr, 0, path, style, "top:0px;height:19px")
        .unwrap();
    w.record(Opcode::SetAttr, 0, path, src, "/assets/logo.svg")
        .unwrap();
    w.record(Opcode::SetAttr, 0, path, src, "/assets/other.svg")
        .unwrap();
    stream.rec(Opcode::Insert, list, path, 0);
    stream.list_row(list, "label");
    stream.end();
    stream.finish()
}

fn pooled_session(module: &ValidModule, pools: PoolCategories) -> ShadowSession {
    ShadowSession::new(
        CompiledModule::new(module.clone()),
        ShadowConfig { pools, ..compare() },
        NodeId::NONE,
        &[],
    )
    .unwrap()
}

fn shadow_all(
    module: &ValidModule,
    pools: PoolCategories,
    batches: &[Vec<u8>],
) -> (Vec<Vec<u8>>, PoolStats) {
    let mut session = pooled_session(module, pools);
    let compact = batches
        .iter()
        .map(|bytes| session.batch(bytes).expect("the shadow continues").compact)
        .collect();
    (compact, session.report().pools)
}

#[test]
fn pools_send_only_typed_operands_by_reference() {
    let module = pooled_module();
    let batches = resource_batches();
    let (compact, stats) = shadow_all(&module, PoolCategories::ALL, &batches);
    let counts = |category| {
        let c = stats.get(category);
        (c.candidates, c.pooled)
    };
    assert_eq!(counts(PoolCategory::SvgPaths), (1, 1));
    assert_eq!(counts(PoolCategory::Styles), (3, 2));
    assert_eq!(counts(PoolCategory::Resources), (2, 1));
    let (plain, none) = shadow_all(&module, PoolCategories::NONE, &batches);
    assert_eq!(none, PoolStats::default());
    let pooled_units = 11 + 16 + 19 + 16;
    assert_eq!(
        plain[1].len() - compact[1].len(),
        2 * pooled_units - 8 * 4,
        "each pooled string trades its units for an eight-byte pair"
    );
    // Received with validate_compact: the original records and state.
    assert!(assert_receives_like_reference(
        &module,
        &compact[..1],
        &compact[1]
    ));
    let mut receiver = planned(&module, PlanConfig::default());
    let mut original = BatchDecoder::new(NodeId::NONE).unwrap();
    let mut buffer = Vec::new();
    for (bytes, compact) in batches.iter().zip(&compact) {
        let a = original.validate(bytes).unwrap();
        let b = receiver.validate_compact(compact, &mut buffer).unwrap();
        let (ra, rb): (Vec<Record>, Vec<Record>) = (a.records().collect(), b.records().collect());
        assert_eq!(same_records(&rb, b.strings(), &ra, a.strings()), Ok(()));
        a.commit();
        b.commit();
    }
    assert_eq!(receiver.snapshot(), original.snapshot());
    assert_eq!(receiver.plan().unwrap().stats().instances, 1);
}

#[test]
fn each_pool_category_can_be_switched_on_alone() {
    let module = pooled_module();
    let batches = resource_batches();
    for category in [
        PoolCategory::SvgPaths,
        PoolCategory::Styles,
        PoolCategory::Resources,
    ] {
        let (_, stats) = shadow_all(&module, PoolCategories::only(category), &batches);
        for other in [
            PoolCategory::SvgPaths,
            PoolCategory::Styles,
            PoolCategory::Resources,
        ] {
            assert_eq!(
                stats.get(other).pooled > 0,
                other == category,
                "{category:?} alone, {other:?}"
            );
        }
    }
}

#[test]
fn every_single_bit_flip_of_a_pooled_batch_is_received_like_the_reference() {
    let module = pooled_module();
    let (compact, _) = shadow_all(&module, PoolCategories::ALL, &resource_batches());
    let mut accepted = 0;
    for byte in 0..compact[1].len() {
        for bit in 0..8 {
            let mut copy = compact[1].clone();
            copy[byte] ^= 1 << bit;
            accepted += usize::from(assert_receives_like_reference(
                &module,
                &compact[..1],
                &copy,
            ));
        }
    }
    assert!(accepted > 0);
    for len in 0..compact[1].len() {
        assert_receives_like_reference(&module, &compact[..1], &compact[1][..len]);
    }
}

#[test]
fn pool_operands_follow_the_record_kind() {
    let record = |op| Record {
        op,
        flags: 0,
        a: 1,
        b: 2,
        c: 3,
    };
    assert_eq!(
        pool_operand(&record(Opcode::SheetInsert), None),
        Some((2, PoolKind::StyleSheet))
    );
    assert_eq!(
        pool_operand(&record(Opcode::FontFace), None),
        Some((2, PoolKind::FontFace))
    );
    assert_eq!(
        pool_operand(&record(Opcode::SetStyle), Some(&s("color"))),
        Some((2, PoolKind::Declaration))
    );
    for (name, kind) in [
        ("d", Some(PoolKind::SvgPath)),
        ("style", Some(PoolKind::DeclarationList)),
        ("src", Some(PoolKind::Url)),
        ("srcset", Some(PoolKind::Url)),
        ("href", Some(PoolKind::Url)),
        ("poster", Some(PoolKind::Url)),
        ("xlink:href", Some(PoolKind::Url)),
        ("class", None),
        ("data-d", None),
    ] {
        assert_eq!(
            pool_operand(&record(Opcode::SetAttr), Some(&s(name))).map(|(_, k)| k),
            kind,
            "{name}"
        );
    }
    // A namespaced attribute atom: namespace, NUL, qualified name.
    let mut qualified = s("http://www.w3.org/1999/xlink");
    qualified.push(0);
    qualified.extend(s("xlink:href"));
    assert_eq!(
        pool_operand(&record(Opcode::SetAttr), Some(&qualified)).map(|(_, k)| k),
        Some(PoolKind::Url)
    );
    assert_eq!(pool_operand(&record(Opcode::CreateText), None), None);
}

#[test]
fn the_trainer_keeps_repeats_and_add_pools_rejects_bad_syntax() {
    let mut stream = Stream::new();
    let tag = stream.atom(AtomKind::Tag, "path");
    let d = stream.atom(AtomKind::Attribute, "d");
    for text in ["M0 0L5 5", "M0 0L5 5", "M9 9L1 1", "M0 0L", "M0 0L"] {
        let node = stream.node();
        stream.rec(Opcode::CreateElement, node, tag, 0);
        stream
            .writer
            .record(Opcode::SetAttr, 0, node, d, text)
            .unwrap();
        stream.end();
    }
    let mut trainer = PoolTrainer::new();
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    for bytes in stream.finish() {
        let decoded = decoder.validate(&bytes).unwrap();
        let records: Vec<Record> = decoded.records().collect();
        let atom = |id: u32| decoded.atom(id).map(|atom| (atom.kind, &*atom.text));
        trainer.add_batch(&records, decoded.strings(), &atom);
        decoded.commit();
    }
    trainer.add_static(PoolKind::SvgPath, &s("L1 1 2 2"), 2);
    let candidates = trainer.candidates(|_| 2, 1 << 20, PoolCategories::ALL);
    let texts: Vec<String> = candidates
        .iter()
        .map(|candidate| String::from_utf16_lossy(&candidate.text))
        .collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts.contains(&"M0 0L5 5".to_owned()) && !texts.contains(&"M9 9L1 1".to_owned()));
    assert!(
        trainer
            .candidates(|_| 2, 1 << 20, PoolCategories::NONE)
            .is_empty()
    );
    let (module, rejected) = add_pools(list_row_module(), &candidates).unwrap();
    assert_eq!(module.pools().len(), 1);
    let reasons: Vec<&str> = rejected.iter().map(|entry| entry.reason).collect();
    assert_eq!(reasons.len(), 2);
    assert!(reasons.contains(&"path data starts with a moveto"));
    assert!(reasons.contains(&"expected a number"));
    // The pools survive encoding and decoding, and the templates are kept.
    let decoded = ValidModule::decode(&module.encode()).unwrap();
    assert_eq!(decoded, module);
    assert_eq!(decoded.templates().len(), 1);
}

#[test]
fn svg_path_literals_are_found_in_built_javascript() {
    let js = r#"
        const a = h("path", { d: "M12 2L2 7l10 5 10-5-10-5z" });
        const b = h("path", { d: 'M0 0h24v24H0z', fill: "none" });
        const c = `M${x} 0L10 10`;
        const d = "Medium weight";
        const e = "M10 10";
        const f = "M1 2 3";
        const g = `M4 4L8 8Z`;
        const h = "M5 5L6 6" + 'it\'s';
    "#;
    let found: Vec<String> = scan_svg_paths(js)
        .iter()
        .map(|units| String::from_utf16_lossy(units))
        .collect();
    assert_eq!(
        found,
        [
            "M0 0h24v24H0z",
            "M12 2L2 7l10 5 10-5-10-5z",
            "M4 4L8 8Z",
            "M5 5L6 6"
        ]
    );
}

#[test]
fn rows_after_atoms_defined_in_the_same_batch_are_planned() {
    // The dispatch tables follow the binding inside one batch.
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    for i in 0..3 {
        stream.list_row(list, &format!("label {i}"));
    }
    stream.end();
    let stats = assert_same_as_plain(&list_row_module(), &stream.finish(), PlanConfig::default());
    assert_eq!((stats.instances, stats.screened, stats.refuted), (3, 3, 0));
}

#[test]
fn a_receiver_plans_plain_batches_after_compact_ones() {
    // Atoms learned while instantiating a compact batch reach the dispatch
    // tables of a later plain batch on the same decoder.
    let module = list_row_module();
    let batches = list_rows(3);
    let compact = compact_stream(&module, &batches);
    let mut decoder = planned(&module, PlanConfig::default());
    let mut buffer = Vec::new();
    decoder
        .validate_compact(&compact[0], &mut buffer)
        .unwrap()
        .commit();
    // The second batch holds the three rows.
    decoder.validate(&batches[1]).unwrap().commit();
    assert_eq!(decoder.plan().unwrap().stats().instances, 3);
}

// Selection, fast rejection and the cost guard. None of them may change a
// validation result; each test compares with plain validation.

/// The guard settings every equivalence test runs under.
fn guard_settings() -> Vec<PlanConfig> {
    let tight = CostModel {
        template_allowance: 1,
        document_allowance: 40,
        ..CostModel::default()
    };
    vec![
        PlanConfig::default(),
        PlanConfig {
            costs: None,
            ..PlanConfig::default()
        },
        PlanConfig::bytes_first(),
        PlanConfig {
            probation_records: 0,
            ..PlanConfig::default()
        },
        PlanConfig {
            costs: Some(tight),
            ..PlanConfig::default()
        },
        PlanConfig {
            costs: Some(CostModel {
                document_allowance: 0,
                ..CostModel::default()
            }),
            ..PlanConfig::default()
        },
    ]
}

/// `<div>` followed by a style: tried by every `div`, matched by none.
fn never_module(base: ValidModule) -> ValidModule {
    use Operand::*;
    let mut module = base.into_module();
    let div = module.strings.iter().position(|t| *t == s("div")).unwrap() as u32;
    module.strings.push(s("color"));
    module.strings.push(s("red"));
    let color = module.strings.len() as u32 - 2;
    module.templates.push(Template {
        id: 2,
        name: div,
        required_flags: 0,
        nodes: 1,
        slots: vec![],
        ops: vec![
            op(OpKind::CreateElement, Local(0), Atom(div), Zero),
            op(OpKind::SetStyle, Local(0), Atom(color), String(color + 1)),
        ],
    });
    module.validate().unwrap()
}

/// Rows, divs that only try templates, releases and a bad batch.
fn mixed_stream() -> Vec<Vec<u8>> {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    stream.end();
    for batch in 0..12 {
        for i in 0..3 {
            stream.list_row(list, &format!("row {batch} {i}"));
            let div = stream.container();
            stream.rec(Opcode::Insert, list, div, 0);
            if i == 1 {
                stream.rec(Opcode::Release, div, 0, 0);
            }
        }
        stream.end();
    }
    stream.finish()
}

#[test]
fn every_guard_setting_gets_the_plain_result() {
    let base = mixed_stream();
    for module in [list_row_module(), never_module(list_row_module())] {
        for config in guard_settings() {
            let stats = assert_same_as_plain(&module, &base, config);
            assert!(stats.records > 0);
            // Flip one bit per batch: errors must name the same record.
            for (batch, bit) in [(3, 7), (5, 130), (8, 300), (11, 64)] {
                let mut copy = base.clone();
                let at = 16 + bit / 8 % (copy[batch].len() - 16);
                copy[batch][at] ^= 1 << (bit % 8);
                assert_same_as_plain(&module, &copy, config);
            }
        }
    }
}

#[test]
fn the_same_journal_gets_the_same_decisions_every_time() {
    let module = never_module(list_row_module());
    let batches = mixed_stream();
    let config = PlanConfig {
        capture: true,
        costs: Some(CostModel {
            template_allowance: 1,
            ..CostModel::default()
        }),
        ..PlanConfig::default()
    };
    let run = || {
        // Each decoder's hash maps have their own random seeds, so this also
        // varies the order in which the plan learns the decoder's atoms.
        let mut decoder = planned(&module, config);
        let mut segments = Vec::new();
        for bytes in &batches {
            let decoded = decoder.validate(bytes).unwrap();
            let matches = decoded.plan().unwrap().matches();
            segments.push((matches.segments.clone(), matches.values.clone()));
            decoded.commit();
        }
        let plan = decoder.plan().unwrap();
        let templates: Vec<TemplateStats> = plan.template_stats().collect();
        (plan.stats(), templates, segments)
    };
    let first = run();
    assert!(
        first.0.instances > 0 && first.0.retired == 1,
        "{:?}",
        first.0
    );
    for _ in 0..4 {
        assert_eq!(run(), first);
    }
    let a = Plan::new(CompiledModule::new(module.clone()));
    let b = Plan::new(CompiledModule::new(module));
    assert_eq!(a.try_order(), b.try_order());
    assert_eq!(a.summary(), b.summary());
}

#[test]
fn a_longer_template_is_tried_before_one_it_starts_with() {
    // The row alone comes first in the module, the row with its list
    // insertion second.
    let mut module = row_module().into_module();
    let mut longer = list_row_module().into_module().templates.remove(0);
    longer.id = 2;
    module.templates.push(longer);
    let module = module.validate().unwrap();
    let plan = Plan::new(CompiledModule::new(module.clone()));
    assert_eq!(plan.try_order(), vec![1, 0]);
    let stats = assert_same_as_plain(&module, &list_rows(4), PlanConfig::default());
    assert_eq!(stats.instances, 4);
    assert_eq!(stats.matched_records, 4 * LIST_ROW_RECORDS as u64);
}

#[test]
fn duplicate_and_excess_templates_are_never_tried() {
    use Operand::*;
    let mut module = list_row_module().into_module();
    let mut twin = module.templates[0].clone();
    twin.id = 2;
    module.templates.push(twin);
    let plan = Plan::new(CompiledModule::new(module.clone().validate().unwrap()));
    let summary = plan.summary();
    assert_eq!((summary.duplicates, summary.dispatched), (1, 1));
    assert!(plan.is_dispatched(0) && !plan.is_dispatched(1));
    let stats = assert_same_as_plain(
        &module.clone().validate().unwrap(),
        &list_rows(2),
        PlanConfig::default(),
    );
    assert_eq!(stats.instances, 2);

    // Twenty templates on one dispatch key: the sixteen longest stay.
    let mut module = list_row_module().into_module();
    module.templates.clear();
    let div = module.strings.iter().position(|t| *t == s("div")).unwrap() as u32;
    let class = module
        .strings
        .iter()
        .position(|t| *t == s("class"))
        .unwrap() as u32;
    for i in 0..20u32 {
        module.strings.push(s(&format!("c{i}")));
        let value = module.strings.len() as u32 - 1;
        let mut ops = vec![op(OpKind::CreateElement, Local(0), Atom(div), Zero)];
        for _ in 0..=i % 5 {
            ops.push(op(OpKind::SetAttr, Local(0), Atom(class), String(value)));
        }
        module.templates.push(Template {
            id: i + 1,
            name: value,
            required_flags: 0,
            nodes: 1,
            slots: vec![],
            ops,
        });
    }
    let module = module.validate().unwrap();
    let plan = Plan::new(CompiledModule::new(module.clone()));
    let summary = plan.summary();
    assert_eq!(
        (summary.over_limit, summary.max_candidates),
        (4, MAX_CANDIDATES)
    );
    // The four left out are the shortest, two ops each.
    for (index, template) in module.templates().iter().enumerate() {
        if !plan.is_dispatched(index) {
            assert_eq!(template.ops.len(), 2);
        }
    }
    assert_same_as_plain(&module, &mixed_stream(), PlanConfig::default());
}

#[test]
fn a_template_that_never_pays_is_retired_and_losses_are_bounded() {
    let module = never_module(list_row_module());
    let batches = mixed_stream();
    let config = PlanConfig {
        costs: Some(CostModel {
            template_allowance: 1,
            ..CostModel::default()
        }),
        ..PlanConfig::default()
    };
    let mut decoder = planned(&module, config);
    for bytes in &batches {
        decoder.validate(bytes).unwrap().commit();
    }
    let plan = decoder.plan().unwrap();
    let templates: Vec<TemplateStats> = plan.template_stats().collect();
    assert!(templates[1].retired && templates[1].instances == 0);
    assert!(templates[1].net_units < 0);
    assert!(!templates[0].retired && templates[0].instances == 36);
    assert!(plan.is_active());
    assert_eq!(plan.stats().retired, 1);
    // Retired, it is no longer tried. Each of the 36 rows and 36 list
    // items starts with a `div` it would otherwise be tried on.
    let attempts = templates[1].attempts;
    assert!(attempts > 0 && attempts < 72 / 4, "{attempts} attempts");

    // A document that may lose nothing stops at its first spending.
    let config = PlanConfig {
        costs: Some(CostModel {
            document_allowance: 0,
            ..CostModel::default()
        }),
        ..PlanConfig::default()
    };
    let stats = assert_same_as_plain(&module, &batches, config);
    assert!(stats.disabled);
    assert!(stats.net_units < 0);
    assert_eq!(stats.planned_batches, 1);
}

/// `count` batches of one style each on a container, after the row atoms.
fn style_batches(count: usize) -> (Stream, u32) {
    let mut stream = Stream::new();
    let list = stream.container();
    let color = stream.atom(AtomKind::CssProperty, "color");
    stream.end();
    for i in 0..count {
        stream
            .writer
            .record(
                Opcode::SetStyle,
                0,
                list,
                color,
                format!("#{i:06}").as_str(),
            )
            .unwrap();
        stream.end();
    }
    (stream, list)
}

#[test]
fn an_idle_document_switches_off_and_then_validates_plainly() {
    let (mut stream, _) = style_batches(40);
    stream.atoms();
    stream.end();
    let batches = stream.finish();
    let config = PlanConfig {
        probation_records: 16,
        ..PlanConfig::default()
    };
    let stats = assert_same_as_plain(&list_row_module(), &batches, config);
    assert!(stats.disabled);
    assert_eq!(stats.instances, 0);
    // Every batch is still counted. The one-record batches are too short
    // for any template, so none was planned.
    let mut plain = BatchDecoder::new(NodeId::NONE).unwrap();
    let records: u64 = batches
        .iter()
        .map(|bytes| {
            let decoded = plain.validate(bytes).unwrap();
            let count = decoded.records().count() as u64;
            decoded.commit();
            count
        })
        .sum();
    assert_eq!(stats.batches, batches.len() as u64);
    assert_eq!(stats.records, records);
    assert_eq!(stats.planned_batches, 0);
}

#[test]
fn a_compact_batch_after_plain_ones_binds_the_atoms_again() {
    // The receiver's guard trips on plain batches, which then leave the
    // binding alone. The row's atoms are defined during that time, and the
    // compact batch after them must still find every one.
    let (mut stream, list) = style_batches(30);
    stream.atoms();
    stream.end();
    stream.list_row(list, "late");
    let batches = stream.finish();
    let module = list_row_module();
    let compact = compact_stream(&module, &batches);
    let mut receiver = planned(
        &module,
        PlanConfig {
            probation_records: 4,
            ..PlanConfig::default()
        },
    );
    for bytes in &batches[..batches.len() - 1] {
        receiver.validate(bytes).unwrap().commit();
    }
    assert!(!receiver.plan().unwrap().is_active());
    let mut buffer = Vec::new();
    let decoded = receiver
        .validate_compact(compact.last().unwrap(), &mut buffer)
        .unwrap();
    assert_eq!(decoded.records().count(), LIST_ROW_RECORDS);
    decoded.commit();
    assert_eq!(receiver.plan().unwrap().stats().instances, 1);
    let mut plain = BatchDecoder::new(NodeId::NONE).unwrap();
    for bytes in &batches {
        plain.validate(bytes).unwrap().commit();
    }
    assert_eq!(plain.snapshot(), receiver.snapshot());
}

#[test]
fn validation_matching_ignores_constant_text_and_a_capture_does_not() {
    let mut stream = Stream::new();
    stream.atoms();
    let list = stream.container();
    stream.end();
    for i in 0..5 {
        // The template's data-testid is "row".
        let row = stream.row_with(&format!("label {i}"), "row", &format!("item-{i}"));
        stream.rec(Opcode::Insert, list, row, 0);
    }
    let batches = stream.finish();
    let module = list_row_module();
    let stats = assert_same_as_plain(&module, &batches, PlanConfig::default());
    assert_eq!(stats.instances, 5);
    let capture = PlanConfig {
        capture: true,
        ..PlanConfig::default()
    };
    let stats = assert_same_as_plain(&module, &batches, capture);
    assert_eq!(stats.instances, 0);
    // A string index outside the table fails both ways, as plainly.
    let mut bad = batches.clone();
    let records = (bad[1].len() - 16) / 16;
    let at = 16 + (records - 2) * 16 + 12;
    bad[1][at..at + 4].copy_from_slice(&999u32.to_le_bytes());
    for config in [PlanConfig::default(), capture] {
        assert_same_as_plain(&module, &bad, config);
    }
}

#[test]
fn a_head_past_the_signature_still_decides() {
    use Operand::*;
    // Ten styles: the tenth is beyond the eight heads in the signature.
    let mut module = list_row_module().into_module();
    let div = module.strings.iter().position(|t| *t == s("div")).unwrap() as u32;
    module.strings.push(s("color"));
    let color = module.strings.len() as u32 - 1;
    let mut ops = vec![op(OpKind::CreateElement, Local(0), Atom(div), Zero)];
    for _ in 0..10 {
        ops.push(op(OpKind::SetStyle, Local(0), Atom(color), Slot(0)));
    }
    module.templates = vec![Template {
        id: 1,
        name: div,
        required_flags: 0,
        nodes: 1,
        slots: vec![SlotKind::Text],
        ops,
    }];
    let module = module.validate().unwrap();
    let write = |important_at: Option<usize>| {
        let mut stream = Stream::new();
        stream.atoms();
        let color = stream.atom(AtomKind::CssProperty, "color");
        let node = stream.container();
        for i in 0..10 {
            let flags = if Some(i) == important_at {
                STYLE_IMPORTANT
            } else {
                0
            };
            stream
                .writer
                .record(Opcode::SetStyle, flags, node, color, "red")
                .unwrap();
        }
        stream.finish()
    };
    let stats = assert_same_as_plain(&module, &write(None), PlanConfig::default());
    assert_eq!(stats.instances, 1);
    for at in [0, 6, 9] {
        let stats = assert_same_as_plain(&module, &write(Some(at)), PlanConfig::default());
        assert_eq!(stats.instances, 0, "important at {at}");
    }
}

/// Validates `batches` with a fresh decoder per call and returns the
/// template counters, as a build would replay its training journals.
fn replay_stats(batches: &[Vec<u8>], plan: Arc<Plan>, config: PlanConfig) -> Vec<TemplateStats> {
    let mut decoder = BatchDecoder::new(NodeId::NONE).unwrap();
    decoder.install_plan(DocumentPlan::new(plan, config));
    for bytes in batches {
        decoder.validate(bytes).unwrap().commit();
    }
    let mut total = Vec::new();
    add_template_stats(&mut total, decoder.plan().unwrap().template_stats());
    total
}

#[test]
fn selection_keeps_the_templates_that_pay_and_is_deterministic() {
    let module = never_module(list_row_module());
    let training = mixed_stream();
    let select_once = || {
        select(module.clone(), CostModel::default(), |plan, config| {
            assert_eq!(config, replay_config(CostModel::default()));
            replay_stats(&training, plan, config)
        })
        .unwrap()
    };
    let (selected, report) = select_once();
    assert_eq!(report.kept, vec![1]);
    assert_eq!(report.dropped, vec![2]);
    assert_eq!(report.rounds, 2);
    assert!(report.stats[0].net_units > 0);
    assert_eq!(selected.templates().len(), 1);
    assert_eq!(select_once(), (selected.clone(), report));
    // The selected module still validates everything as plainly.
    assert_same_as_plain(&selected, &mixed_stream(), PlanConfig::default());
    // A module whose templates all pay is kept whole, in one replay.
    let (whole, report) = select(list_row_module(), CostModel::default(), |plan, config| {
        replay_stats(&training, plan, config)
    })
    .unwrap();
    assert_eq!((report.rounds, report.dropped.len()), (1, 0));
    assert_eq!(whole, list_row_module());
}
