// SPDX-License-Identifier: MIT
//! Exact matching of UIIR templates against a validated journal batch, and
//! their expansion back into the same ordinary records.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use oxreact_types::journal::{AtomKind, NO_STRING, Opcode, Record};
use oxreact_types::uiir::{Operand, SlotKind, ValidModule};

use crate::StringTable;

/// A multiply-rotate hasher for atom texts, eight bytes at a time. The
/// tables it serves hold only module texts and never grow at runtime, so a
/// document's text can at worst probe a fixed chain: SipHash's resistance
/// to chosen keys buys nothing here, and costs a few nanoseconds for each
/// atom a document defines.
#[derive(Default)]
pub(crate) struct TextHasher(u64);

impl Hasher for TextHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x51_7c_c1_b7_27_22_0a_95;
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(K);
        }
        let mut tail = [0u8; 8];
        tail[..rest.len()].copy_from_slice(rest);
        self.0 =
            (self.0.rotate_left(5) ^ u64::from_le_bytes(tail) ^ rest.len() as u64).wrapping_mul(K);
    }

    fn write_usize(&mut self, n: usize) {
        self.write(&(n as u64).to_le_bytes());
    }
}

type TextMap<V> = HashMap<Box<[u16]>, V, BuildHasherDefault<TextHasher>>;

/// An operand after compilation: atoms point at a binding key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arg {
    Zero,
    /// A local this op creates.
    Define(u16),
    Local(u16),
    NodeSlot(u16),
    TextSlot(u16),
    /// A string pool index in the module.
    Text(u32),
    /// A binding key.
    Atom(u32),
}

#[derive(Clone, Debug)]
pub(crate) struct CompiledOp {
    pub op: Opcode,
    pub flags: u8,
    pub args: [Arg; 3],
}

#[derive(Clone, Debug)]
pub(crate) struct CompiledTemplate {
    pub id: u32,
    pub nodes: usize,
    pub slots: Vec<SlotKind>,
    pub ops: Vec<CompiledOp>,
    /// The values an instance carries: one per local, then one per slot.
    pub width: usize,
}

/// A validated module compiled for matching. Shared by matchers and
/// expanders of every document.
#[derive(Debug)]
pub struct CompiledModule {
    module: ValidModule,
    pub(crate) templates: Vec<CompiledTemplate>,
    /// (atom kind, text) for each binding key.
    pub(crate) keys: Vec<(AtomKind, u32)>,
    /// Text to binding keys, per raw atom kind.
    wanted: HashMap<u32, TextMap<Vec<u32>>>,
    /// Templates by the opcode of their first op.
    by_first: HashMap<u8, Vec<usize>>,
}

impl CompiledModule {
    pub fn new(module: ValidModule) -> Arc<Self> {
        let mut keys: Vec<(AtomKind, u32)> = Vec::new();
        let mut key_of: HashMap<(AtomKind, u32), u32> = HashMap::new();
        let mut templates = Vec::with_capacity(module.templates().len());
        for template in module.templates() {
            let mut defines = vec![false; usize::from(template.nodes)];
            let ops = template
                .ops
                .iter()
                .map(|op| {
                    let roles = op.atom_roles();
                    let mut args = [Arg::Zero; 3];
                    for (i, operand) in [op.a, op.b, op.c].into_iter().enumerate() {
                        args[i] = match operand {
                            Operand::Zero => Arg::Zero,
                            Operand::Local(l) if i == 0 && op.kind.defines_local() => {
                                defines[usize::from(l)] = true;
                                Arg::Define(l)
                            }
                            Operand::Local(l) => Arg::Local(l),
                            Operand::Slot(s) => match template.slots[usize::from(s)] {
                                SlotKind::Node => Arg::NodeSlot(s),
                                SlotKind::Text => Arg::TextSlot(s),
                            },
                            Operand::String(si) => Arg::Text(si),
                            Operand::Atom(si) => {
                                let kind = roles[i].expect("validated atom role").atom_kind();
                                let next = keys.len() as u32;
                                let key = *key_of.entry((kind, si)).or_insert(next);
                                if key == next {
                                    keys.push((kind, si));
                                }
                                Arg::Atom(key)
                            }
                        };
                    }
                    CompiledOp {
                        op: op.kind.opcode(),
                        flags: op.flags,
                        args,
                    }
                })
                .collect();
            templates.push(CompiledTemplate {
                id: template.id,
                nodes: usize::from(template.nodes),
                slots: template.slots.clone(),
                ops,
                width: usize::from(template.nodes) + template.slots.len(),
            });
        }
        let mut wanted: HashMap<u32, TextMap<Vec<u32>>> = HashMap::new();
        for (key, (kind, si)) in keys.iter().enumerate() {
            wanted
                .entry(*kind as u32)
                .or_default()
                .entry(module.string(*si).into())
                .or_default()
                .push(key as u32);
        }
        let mut by_first: HashMap<u8, Vec<usize>> = HashMap::new();
        for (index, template) in templates.iter().enumerate() {
            by_first
                .entry(template.ops[0].op as u8)
                .or_default()
                .push(index);
        }
        Arc::new(Self {
            module,
            templates,
            keys,
            wanted,
            by_first,
        })
    }

    pub fn module(&self) -> &ValidModule {
        &self.module
    }

    pub fn template_count(&self) -> usize {
        self.templates.len()
    }

    pub fn template_id(&self, index: usize) -> u32 {
        self.templates[index].id
    }

    /// The number of values (locals then slots) an instance of `index` carries.
    pub fn width(&self, index: usize) -> usize {
        self.templates[index].width
    }

    pub fn op_count(&self, index: usize) -> usize {
        self.templates[index].ops.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bound {
    Unbound,
    Id(u32),
    /// The same text was defined under two ids; expansion could not choose.
    Ambiguous,
}

/// The atom ids of a module's atom texts in one document, learned from
/// DEFINE_ATOM records in journal order. Changes made while a batch is
/// processed are kept apart until [`AtomBinding::commit`].
#[derive(Clone, Debug)]
pub struct AtomBinding {
    module: Arc<CompiledModule>,
    bound: Vec<Bound>,
    undo: Vec<(u32, Bound)>,
}

impl AtomBinding {
    pub fn new(module: Arc<CompiledModule>) -> Self {
        Self {
            bound: vec![Bound::Unbound; module.keys.len()],
            module,
            undo: Vec::new(),
        }
    }

    /// Learns from one record if it defines an atom.
    pub fn observe(&mut self, record: &Record, strings: StringTable<'_>) {
        if record.op != Opcode::DefineAtom || !self.module.wanted.contains_key(&record.c) {
            return;
        }
        let Some(text) = strings.get(record.b) else {
            return;
        };
        let units: Vec<u16> = text.units().collect();
        self.observe_atom(record.a, record.c, &units);
    }

    /// Learns one atom definition: id, raw [`AtomKind`] and text.
    pub fn observe_atom(&mut self, id: u32, kind: u32, text: &[u16]) {
        let Some(keys) = self
            .module
            .wanted
            .get(&kind)
            .and_then(|by_text| by_text.get(text))
        else {
            return;
        };
        for &key in keys {
            let previous = self.bound[key as usize];
            let next = match previous {
                Bound::Unbound => Bound::Id(id),
                Bound::Id(bound) if bound == id => continue,
                _ => Bound::Ambiguous,
            };
            self.undo.push((key, previous));
            self.bound[key as usize] = next;
        }
    }

    /// Whether a batch's provisional bindings are waiting for
    /// [`AtomBinding::commit`] or [`AtomBinding::rollback`].
    pub fn is_pending(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Provisional changes since the last commit: a cheap change counter.
    pub(crate) fn changes(&self) -> usize {
        self.undo.len()
    }

    /// The keys changed since [`Self::changes`] returned `mark`.
    pub(crate) fn changed_since(&self, mark: usize) -> impl Iterator<Item = u32> + '_ {
        self.undo[mark.min(self.undo.len())..]
            .iter()
            .map(|&(key, _)| key)
    }

    /// Whether a key was bound to a different id before it changed.
    pub(crate) fn was_bound(&self, mark: usize, key: u32) -> bool {
        self.undo[mark.min(self.undo.len())..]
            .iter()
            .any(|&(k, previous)| k == key && matches!(previous, Bound::Id(_)))
    }

    pub(crate) fn id(&self, key: u32) -> Option<u32> {
        match self.bound[key as usize] {
            Bound::Id(id) => Some(id),
            _ => None,
        }
    }

    pub fn commit(&mut self) {
        self.undo.clear();
    }

    pub fn rollback(&mut self) {
        while let Some((key, previous)) = self.undo.pop() {
            self.bound[key as usize] = previous;
        }
    }
}

/// One run of the batch: ordinary records, or one template instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Segment {
    Raw {
        start: u32,
        len: u32,
    },
    Instance {
        /// Index of the template in the module.
        template: u32,
        start: u32,
        /// Offset of this instance's values in [`Matches::values`].
        values: u32,
    },
}

/// The result of matching one batch: segments in journal order that cover
/// every record exactly once.
#[derive(Clone, Debug, Default)]
pub struct Matches {
    pub segments: Vec<Segment>,
    pub values: Vec<u32>,
    pub instances: usize,
    pub matched_records: usize,
}

impl Matches {
    pub(crate) fn clear(&mut self) {
        self.segments.clear();
        self.values.clear();
        self.instances = 0;
        self.matched_records = 0;
    }

    pub(crate) fn raw(&mut self, index: usize) {
        self.raw_run(index, 1);
    }

    /// `count` ordinary records from `index`.
    pub(crate) fn raw_run(&mut self, index: usize, count: usize) {
        if count == 0 {
            return;
        }
        if let Some(Segment::Raw { start, len }) = self.segments.last_mut()
            && (*start + *len) as usize == index
        {
            *len += count as u32;
            return;
        }
        self.segments.push(Segment::Raw {
            start: index as u32,
            len: count as u32,
        });
    }
}

/// A per-document matcher. Matching never spans two batches: each call
/// sees exactly one flush, and `barriers` mark record indices inside the
/// batch that no instance may straddle.
#[derive(Clone, Debug)]
pub struct Matcher {
    module: Arc<CompiledModule>,
    binding: AtomBinding,
    scratch: Vec<u32>,
    set: Vec<bool>,
}

impl Matcher {
    pub fn new(module: Arc<CompiledModule>) -> Self {
        Self {
            binding: AtomBinding::new(Arc::clone(&module)),
            module,
            scratch: Vec::new(),
            set: Vec::new(),
        }
    }

    pub fn binding(&self) -> &AtomBinding {
        &self.binding
    }

    /// Teaches the binding the atoms of batches the matcher did not see, such
    /// as the pack's initial document batches.
    pub fn observe_batch(&mut self, records: &[Record], strings: StringTable<'_>) {
        for record in records {
            self.binding.observe(record, strings);
        }
    }

    /// Matches templates greedily, left to right. `barriers` must be sorted;
    /// a barrier at index `i` separates records `i - 1` and `i`.
    pub fn match_batch(
        &mut self,
        records: &[Record],
        strings: StringTable<'_>,
        barriers: &[usize],
    ) -> Matches {
        let mut out = Matches::default();
        let mut index = 0;
        let mut barrier = 0;
        let module = Arc::clone(&self.module);
        while index < records.len() {
            let record = &records[index];
            if record.op == Opcode::DefineAtom {
                self.binding.observe(record, strings);
            }
            while barrier < barriers.len() && barriers[barrier] <= index {
                barrier += 1;
            }
            let limit = barriers.get(barrier).copied().unwrap_or(records.len());
            let mut matched = false;
            if let Some(candidates) = module.by_first.get(&(record.op as u8)) {
                for &template in candidates {
                    let compiled = &module.templates[template];
                    let end = index + compiled.ops.len();
                    if end > limit {
                        continue;
                    }
                    if self.try_match(compiled, &records[index..end], strings) {
                        out.segments.push(Segment::Instance {
                            template: template as u32,
                            start: index as u32,
                            values: out.values.len() as u32,
                        });
                        out.values.extend_from_slice(&self.scratch);
                        out.instances += 1;
                        out.matched_records += compiled.ops.len();
                        index = end;
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                out.raw(index);
                index += 1;
            }
        }
        out
    }

    fn try_match(
        &mut self,
        template: &CompiledTemplate,
        window: &[Record],
        strings: StringTable<'_>,
    ) -> bool {
        self.scratch.clear();
        self.scratch.resize(template.width, 0);
        self.set.clear();
        self.set.resize(template.width, false);
        let nodes = template.nodes;
        for (op, record) in template.ops.iter().zip(window) {
            if record.op != op.op || record.flags != op.flags {
                return false;
            }
            for (arg, word) in op.args.iter().zip([record.a, record.b, record.c]) {
                let ok = match *arg {
                    Arg::Zero => word == 0,
                    Arg::Define(local) => {
                        let local = usize::from(local);
                        self.scratch[local] = word;
                        self.set[local] = true;
                        true
                    }
                    Arg::Local(local) => {
                        let local = usize::from(local);
                        self.set[local] && self.scratch[local] == word
                    }
                    Arg::NodeSlot(slot) => {
                        let at = nodes + usize::from(slot);
                        // An outside node is never one the instance created.
                        let external = word != 0
                            && !(0..nodes).any(|l| self.set[l] && self.scratch[l] == word);
                        if !external {
                            false
                        } else if self.set[at] {
                            self.scratch[at] == word
                        } else {
                            self.scratch[at] = word;
                            self.set[at] = true;
                            true
                        }
                    }
                    Arg::TextSlot(slot) => {
                        let at = nodes + usize::from(slot);
                        match strings.get(word) {
                            None => false,
                            Some(_) if !self.set[at] => {
                                self.scratch[at] = word;
                                self.set[at] = true;
                                true
                            }
                            Some(text) => strings
                                .get(self.scratch[at])
                                .is_some_and(|first| first.units().eq(text.units())),
                        }
                    }
                    Arg::Text(si) => strings.get(word).is_some_and(|text| {
                        text.units()
                            .eq(self.module.module().string(si).iter().copied())
                    }),
                    Arg::Atom(key) => self.binding.id(key) == Some(word),
                };
                if !ok {
                    return false;
                }
            }
        }
        true
    }

    pub fn commit(&mut self) {
        self.binding.commit();
    }

    pub fn rollback(&mut self) {
        self.binding.rollback();
    }
}

/// An operand of an expanded record: a word, or constant text from the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Value(u32),
    Text(u32),
}

/// An expanded record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expanded {
    pub op: Opcode,
    pub flags: u8,
    pub words: [Word; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpandError {
    Template(u32),
    Values,
    /// The binding has no single id for this atom.
    Unbound(u32),
}

/// Expands one instance into its records in template order.
pub fn expand(
    module: &CompiledModule,
    binding: &AtomBinding,
    template: usize,
    values: &[u32],
    out: &mut Vec<Expanded>,
) -> Result<(), ExpandError> {
    let compiled = module
        .templates
        .get(template)
        .ok_or(ExpandError::Template(template as u32))?;
    if values.len() != compiled.width {
        return Err(ExpandError::Values);
    }
    let nodes = compiled.nodes;
    for op in &compiled.ops {
        let mut words = [Word::Value(0); 3];
        for (word, arg) in words.iter_mut().zip(op.args) {
            *word = match arg {
                Arg::Zero => Word::Value(0),
                Arg::Define(l) | Arg::Local(l) => Word::Value(values[usize::from(l)]),
                Arg::NodeSlot(s) | Arg::TextSlot(s) => Word::Value(values[nodes + usize::from(s)]),
                Arg::Text(si) => Word::Text(si),
                Arg::Atom(key) => Word::Value(binding.id(key).ok_or(ExpandError::Unbound(key))?),
            };
        }
        out.push(Expanded {
            op: op.op,
            flags: op.flags,
            words,
        });
    }
    Ok(())
}

/// Which operands of an ordinary record are string table indices.
pub fn string_operands(record: &Record) -> [bool; 3] {
    use oxreact_types::journal::NodeType;
    match record.op {
        Opcode::CreateText | Opcode::SetText | Opcode::SetValue | Opcode::DefineAtom => {
            [false, true, false]
        }
        Opcode::SetPreedit => [false, true, false],
        Opcode::SetAttr | Opcode::SetStyle | Opcode::SheetInsert => [false, false, true],
        Opcode::FontFace => [false, true, true],
        Opcode::CreateNode => [
            false,
            false,
            NodeType::from_raw(record.b).is_some_and(NodeType::has_string),
        ],
        Opcode::CreateSheet => [false, record.b != NO_STRING, false],
        Opcode::DocumentSelection => [false, false, record.c != NO_STRING],
        _ => [false; 3],
    }
}

/// Where an expansion first differs from the original records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divergence {
    pub record: usize,
    pub operand: Option<usize>,
}

/// Compares expanded records with the original ones, resolving string
/// operands to their text. Atom, node and numeric words must be identical.
pub fn compare(
    module: &CompiledModule,
    expanded: &[Expanded],
    expanded_strings: StringTable<'_>,
    original: &[Record],
    original_strings: StringTable<'_>,
    first: usize,
) -> Result<(), Divergence> {
    if expanded.len() != original.len() {
        return Err(Divergence {
            record: first + expanded.len().min(original.len()),
            operand: None,
        });
    }
    for (index, (e, o)) in expanded.iter().zip(original).enumerate() {
        let at = first + index;
        if e.op != o.op || e.flags != o.flags {
            return Err(Divergence {
                record: at,
                operand: None,
            });
        }
        let strings = string_operands(o);
        for (i, (word, raw)) in e.words.iter().zip([o.a, o.b, o.c]).enumerate() {
            let same = match *word {
                Word::Value(value) if strings[i] => {
                    match (expanded_strings.get(value), original_strings.get(raw)) {
                        (Some(a), Some(b)) => a.units().eq(b.units()),
                        _ => false,
                    }
                }
                Word::Value(value) => value == raw,
                Word::Text(si) => {
                    strings[i]
                        && original_strings.get(raw).is_some_and(|text| {
                            text.units().eq(module.module().string(si).iter().copied())
                        })
                }
            };
            if !same {
                return Err(Divergence {
                    record: at,
                    operand: Some(i),
                });
            }
        }
    }
    Ok(())
}
