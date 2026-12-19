// SPDX-License-Identifier: MIT
//! Planned validation (roadmap M6): the journal decoder recognises template
//! instances while it validates a batch, and checks each one with a single
//! per-instance proof in place of record-by-record checks.
//!
//! Planning happens once per module, in [`Plan::new`]. Each template op
//! becomes its four-byte record head (opcode, flags and the zero padding)
//! and three operand rules, and templates are indexed by the opcode of
//! their first op. A [`DocumentPlan`] binds the module's atom texts to one
//! document's atom ids. It does that lazily, from the decoder's own atom
//! table, the first time it validates a batch, and then learns each atom the
//! decoder accepts.
//!
//! The decoder still returns the same [`crate::DecodedBatch`]: the same
//! borrowed bytes and the same acknowledged state. An instance whose proof
//! fails is not an error. Its records go through ordinary validation, so a
//! batch that plain validation rejects is rejected at the same record with
//! the same error. See `BatchDecoder::install_plan`.

use std::sync::Arc;

use oxreact_types::journal::{AtomKind, Opcode, RECORD_SIZE};

use super::matcher::{Arg, AtomBinding, CompiledModule, Matches, Segment};
use crate::StringTable;

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

/// Guardrails for one document's planned validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanConfig {
    /// Records to validate before the cost guard may switch matching off.
    pub probation_records: u64,
    /// After probation, matching stays on only while at least this share of
    /// records, in percent, were validated through instance proofs.
    pub min_matched_percent: u8,
    /// Keep each batch's segments and instance values, for an encoder.
    pub capture: bool,
}

impl Default for PlanConfig {
    fn default() -> Self {
        Self {
            probation_records: 8192,
            min_matched_percent: 30,
            capture: false,
        }
    }
}

/// Counters of one document's planned validation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanStats {
    /// Batches validated while the plan was installed.
    pub batches: u64,
    /// Batches in which matching ran.
    pub planned_batches: u64,
    pub records: u64,
    /// Records validated through an instance proof.
    pub matched_records: u64,
    pub instances: u64,
    /// Template candidates tried.
    pub attempts: u64,
    /// Candidates whose heads and constant atoms matched, so the operands
    /// were compared.
    pub screened: u64,
    /// Structural matches whose proof failed. Their records were validated
    /// one by one.
    pub refuted: u64,
    /// The cost guard switched matching off for this document.
    pub disabled: bool,
}

/// One template op, planned.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlanOp {
    /// Opcode, flags and two zero padding bytes, as one little-endian word.
    pub head: u32,
    pub args: [Arg; 3],
}

#[derive(Clone, Debug)]
pub(crate) struct PlanTemplate {
    pub ops: Vec<PlanOp>,
    /// The record heads alone, checked before the operands.
    pub heads: Vec<u32>,
    /// Every constant atom operand as (record, operand, key), checked right
    /// after the heads: a tag or attribute name rejects most near misses
    /// before any scratch state is touched.
    pub atoms: Vec<(u16, u8, u32)>,
    /// How many of `atoms` are in the first record.
    pub first_atoms: usize,
    pub nodes: usize,
    pub width: usize,
    /// Locals in the order their creating ops run, and whether each is an
    /// HTML `template` element.
    pub defines: Vec<(u16, bool)>,
    /// Node slots, each once.
    pub node_slots: Vec<u16>,
}

/// A module planned for validation. Shared by every document.
#[derive(Debug)]
pub struct Plan {
    module: Arc<CompiledModule>,
    pub(crate) templates: Vec<PlanTemplate>,
    /// Candidate templates by first opcode, in module order, for opcodes
    /// without a dispatch operand.
    by_op: Vec<Vec<u16>>,
    /// For an opcode whose every template starts with a constant atom at
    /// the same operand (a tag, an attribute name), that operand: a record
    /// then tries only the templates of the atom it carries.
    dispatch_operand: Vec<Option<u8>>,
    /// (opcode, atom key, templates) for the dispatched opcodes.
    groups: Vec<(u8, u32, Vec<u16>)>,
    /// Whether any template starts with an opcode.
    starts: [bool; 256],
    /// Module strings as little-endian units, for byte comparison.
    strings_le: Vec<Box<[[u8; 2]]>>,
    shortest: usize,
}

impl Plan {
    pub fn new(module: Arc<CompiledModule>) -> Arc<Self> {
        let text = |key: u32| {
            let (_, si) = module.keys[key as usize];
            module.module().string(si)
        };
        let is = |key: u32, value: &str| text(key).iter().copied().eq(value.encode_utf16());
        let mut by_op = vec![Vec::new(); 256];
        let mut templates = Vec::with_capacity(module.templates.len());
        for (index, compiled) in module.templates.iter().enumerate() {
            let mut defines = Vec::new();
            let mut node_slots = Vec::new();
            let ops = compiled
                .ops
                .iter()
                .map(|op| {
                    if let Arg::Define(local) = op.args[0] {
                        let template = op.op == Opcode::CreateElement
                            && matches!(op.args[1], Arg::Atom(tag) if is(tag, "template"))
                            && matches!(op.args[2], Arg::Atom(ns) if is(ns, HTML_NAMESPACE));
                        defines.push((local, template));
                    }
                    for arg in op.args {
                        if let Arg::NodeSlot(slot) = arg
                            && !node_slots.contains(&slot)
                        {
                            node_slots.push(slot);
                        }
                    }
                    PlanOp {
                        head: u32::from(op.op as u8) | (u32::from(op.flags) << 8),
                        args: op.args,
                    }
                })
                .collect::<Vec<_>>();
            by_op[ops[0].head as usize & 0xff].push(index as u16);
            let atoms: Vec<(u16, u8, u32)> = ops
                .iter()
                .enumerate()
                .flat_map(|(record, op)| {
                    op.args
                        .iter()
                        .enumerate()
                        .filter_map(move |(operand, arg)| match arg {
                            Arg::Atom(key) => Some((record as u16, operand as u8, *key)),
                            _ => None,
                        })
                })
                .collect();
            templates.push(PlanTemplate {
                heads: ops.iter().map(|op| op.head).collect(),
                first_atoms: atoms
                    .iter()
                    .take_while(|&&(record, _, _)| record == 0)
                    .count(),
                atoms,
                ops,
                nodes: compiled.nodes,
                width: compiled.width,
                defines,
                node_slots,
            });
        }
        let strings_le = module
            .module()
            .module()
            .strings
            .iter()
            .map(|s| s.iter().map(|u| u.to_le_bytes()).collect())
            .collect();
        let shortest = templates.iter().map(|t| t.ops.len()).min().unwrap_or(0);
        let mut starts = [false; 256];
        for (op, list) in by_op.iter().enumerate() {
            starts[op] = !list.is_empty();
        }
        // Dispatch an opcode on the first operand that holds a constant atom
        // in every template starting with it.
        let mut dispatch_operand = vec![None; 256];
        let mut groups: Vec<(u8, u32, Vec<u16>)> = Vec::new();
        for (op, list) in by_op.iter_mut().enumerate() {
            if list.is_empty() {
                continue;
            }
            let first =
                |t: u16, operand: usize| match templates[usize::from(t)].ops[0].args[operand] {
                    Arg::Atom(key) => Some(key),
                    _ => None,
                };
            let Some(operand) = [1, 2, 0]
                .into_iter()
                .find(|&operand| list.iter().all(|&t| first(t, operand).is_some()))
            else {
                continue;
            };
            dispatch_operand[op] = Some(operand as u8);
            for &t in list.iter() {
                let key = first(t, operand).expect("checked");
                match groups
                    .iter_mut()
                    .find(|(o, k, _)| usize::from(*o) == op && *k == key)
                {
                    Some((_, _, members)) => members.push(t),
                    None => groups.push((op as u8, key, vec![t])),
                }
            }
            list.clear();
        }
        Arc::new(Self {
            module,
            templates,
            by_op,
            dispatch_operand,
            groups,
            starts,
            strings_le,
            shortest,
        })
    }

    pub fn module(&self) -> &Arc<CompiledModule> {
        &self.module
    }

    /// The fewest records a template instance has.
    pub fn shortest(&self) -> usize {
        self.shortest
    }

    /// Module text by string pool index, as little-endian units.
    pub(crate) fn string_le(&self, index: u32) -> &[[u8; 2]] {
        &self.strings_le[index as usize]
    }
}

/// One document's binding, guard and scratch space. Install it on that
/// document's decoder with `BatchDecoder::install_plan`.
#[derive(Debug)]
pub struct DocumentPlan {
    plan: Arc<Plan>,
    config: PlanConfig,
    pub(crate) binding: AtomBinding,
    seeded: bool,
    stats: PlanStats,
    scratch: Vec<u32>,
    set: Vec<bool>,
    locals: Vec<(u32, bool)>,
    outside: Vec<u32>,
    matches: Matches,
    /// Record indices no instance may straddle, for the next batch only.
    barriers: Vec<usize>,
    /// The plan's dispatch groups under this document's binding: by
    /// opcode, a table from atom id to 1 + an index into `lists`.
    tables: Vec<Option<Vec<u32>>>,
    lists: Vec<Vec<u16>>,
    /// The binding changed since the tables were built.
    stale: bool,
}

impl DocumentPlan {
    pub fn new(plan: Arc<Plan>, config: PlanConfig) -> Self {
        Self {
            binding: AtomBinding::new(Arc::clone(&plan.module)),
            plan,
            config,
            seeded: false,
            stats: PlanStats::default(),
            scratch: Vec::new(),
            set: Vec::new(),
            locals: Vec::new(),
            outside: Vec::new(),
            matches: Matches::default(),
            barriers: Vec::new(),
            tables: Vec::new(),
            lists: Vec::new(),
            stale: true,
        }
    }

    /// Rebuilds the dispatch tables from the current binding.
    fn rebuild(&mut self) {
        const MAX_ATOM: u32 = 1 << 20;
        self.tables.clear();
        self.tables.resize(256, None);
        self.lists.clear();
        for (op, key, members) in &self.plan.groups {
            let Some(id) = self.binding.id(*key).filter(|&id| id < MAX_ATOM) else {
                continue;
            };
            let table = self.tables[usize::from(*op)].get_or_insert_with(Vec::new);
            if table.len() <= id as usize {
                table.resize(id as usize + 1, 0);
            }
            let at = &mut table[id as usize];
            if *at == 0 {
                self.lists.push(Vec::new());
                *at = self.lists.len() as u32;
            }
            let list = &mut self.lists[*at as usize - 1];
            list.extend_from_slice(members);
            list.sort_unstable();
        }
        self.stale = false;
    }

    /// Record indices of the next batch that no instance may straddle: a
    /// barrier at `i` separates records `i - 1` and `i`. A caller that knows
    /// of a reentrant callback or forced read inside one flush passes its
    /// position. Cleared after that batch.
    pub fn set_barriers(&mut self, barriers: &[usize]) {
        self.barriers.clear();
        self.barriers.extend_from_slice(barriers);
        self.barriers.sort_unstable();
    }

    pub fn plan(&self) -> &Arc<Plan> {
        &self.plan
    }

    pub fn config(&self) -> PlanConfig {
        self.config
    }

    pub fn stats(&self) -> PlanStats {
        self.stats
    }

    /// Whether matching still runs for this document.
    pub fn is_active(&self) -> bool {
        !self.stats.disabled
    }

    /// The last validated batch's segments and instance values, when
    /// [`PlanConfig::capture`] is set.
    pub fn matches(&self) -> &Matches {
        &self.matches
    }

    pub fn binding(&self) -> &AtomBinding {
        &self.binding
    }

    /// Starts one batch: forgets the bindings of a batch that was never
    /// committed, and binds the decoder's atoms the first time.
    pub(crate) fn begin<'a>(&mut self, atoms: impl Iterator<Item = (u32, AtomKind, &'a [u16])>) {
        if self.binding.is_pending() {
            self.stale = true;
        }
        self.binding.rollback();
        if !self.seeded {
            for (id, kind, text) in atoms {
                self.binding.observe_atom(id, kind as u32, text);
            }
            self.binding.commit();
            self.seeded = true;
            self.stale = true;
        }
        self.matches.clear();
        self.stats.batches += 1;
    }

    /// Whether to look for instances in a batch of `records` records.
    pub(crate) fn matching(&mut self, records: usize) -> bool {
        let on = !self.stats.disabled && self.plan.shortest > 0 && records >= self.plan.shortest;
        if on {
            self.stats.planned_batches += 1;
        }
        on
    }

    /// Learns an atom the decoder accepted in the current batch.
    pub(crate) fn observe_atom(&mut self, id: u32, kind: AtomKind, text: &[u16]) {
        let before = self.binding.changes();
        self.binding.observe_atom(id, kind as u32, text);
        if self.binding.changes() != before {
            self.stale = true;
        }
    }

    /// Whether a record with this first byte could start an instance.
    #[inline]
    pub(crate) fn starts(&self, record: &[u8; RECORD_SIZE]) -> bool {
        self.plan.starts[usize::from(record[0])]
    }

    /// Records one ordinary record for the capture.
    pub(crate) fn raw(&mut self, index: usize) {
        if self.config.capture {
            self.matches.raw(index);
        }
    }

    /// Ends one batch and applies the cost guard.
    pub(crate) fn finish(&mut self, records: usize) {
        self.barriers.clear();
        self.stats.records += records as u64;
        if !self.stats.disabled
            && self.stats.records >= self.config.probation_records
            && self.stats.matched_records * 100
                < u64::from(self.config.min_matched_percent) * self.stats.records
        {
            self.stats.disabled = true;
        }
    }

    pub(crate) fn commit(&mut self) {
        self.binding.commit();
    }

    /// Forgets every binding: the next batch binds the decoder's atoms anew.
    /// The binding was changed from outside, as compact expansion does.
    pub(crate) fn binding_changed(&mut self) {
        self.stale = true;
    }

    pub(crate) fn reset_binding(&mut self) {
        self.binding = AtomBinding::new(Arc::clone(&self.plan.module));
        self.seeded = false;
        self.stale = true;
    }

    pub(crate) fn take_matches(&mut self) -> Matches {
        std::mem::take(&mut self.matches)
    }

    pub(crate) fn put_matches(&mut self, matches: Matches) {
        self.matches = matches;
    }

    /// Values per instance and records per instance of a template.
    pub(crate) fn template_shape(&self, template: usize) -> (usize, usize) {
        let template = &self.plan.templates[template];
        (template.width, template.ops.len())
    }

    /// Tries every candidate template at `index`. `prove` checks the
    /// instance against the document (outside nodes live, locals fresh) and
    /// records the locals it creates when it succeeds. Returns the number of
    /// records the instance covers.
    pub(crate) fn try_at(
        &mut self,
        records: &[[u8; RECORD_SIZE]],
        index: usize,
        strings: StringTable<'_>,
        mut prove: impl FnMut(&[(u32, bool)], &[u32]) -> bool,
    ) -> Option<usize> {
        if self.stale {
            self.rebuild();
        }
        let Self {
            plan,
            binding,
            scratch,
            set,
            locals,
            outside,
            stats,
            matches,
            config,
            barriers,
            tables,
            lists,
            ..
        } = self;
        let op = usize::from(records[index][0]);
        let candidates: &[u16] = match plan.dispatch_operand[op] {
            Some(operand) => {
                let id = word(&records[index], 4 + usize::from(operand) * 4);
                match tables[op].as_ref().and_then(|table| table.get(id as usize)) {
                    Some(&at) if at != 0 => &lists[at as usize - 1],
                    _ => &[],
                }
            }
            None => &plan.by_op[op],
        };
        if candidates.is_empty() {
            return None;
        }
        // The end of the run this record starts: the next barrier after it.
        let limit = barriers
            .iter()
            .copied()
            .find(|&barrier| barrier > index)
            .unwrap_or(records.len());
        for &candidate in candidates {
            let template = &plan.templates[usize::from(candidate)];
            let len = template.ops.len();
            if index + len > limit {
                continue;
            }
            let window = &records[index..index + len];
            stats.attempts += 1;
            // Opcodes and flags first: most candidates fail here, before
            // any scratch state is touched.
            let atom = |&(record, operand, key): &(u16, u8, u32)| {
                binding.id(key)
                    == Some(word(
                        &window[usize::from(record)],
                        4 + usize::from(operand) * 4,
                    ))
            };
            // The first record's atoms (a tag, an attribute name), then the
            // heads, then the other atoms.
            let first = template.first_atoms;
            if !template.atoms[..first].iter().all(atom)
                || !template
                    .heads
                    .iter()
                    .zip(window)
                    .all(|(head, record)| word(record, 0) == *head)
                || !template.atoms[first..].iter().all(atom)
            {
                continue;
            }
            stats.screened += 1;
            if !structural(plan, template, binding, scratch, set, window, strings) {
                continue;
            }
            locals.clear();
            locals.extend(
                template
                    .defines
                    .iter()
                    .map(|&(local, flag)| (scratch[usize::from(local)], flag)),
            );
            outside.clear();
            outside.extend(
                template
                    .node_slots
                    .iter()
                    .map(|&slot| scratch[template.nodes + usize::from(slot)]),
            );
            if !prove(locals, outside) {
                stats.refuted += 1;
                continue;
            }
            stats.instances += 1;
            stats.matched_records += len as u64;
            if config.capture {
                matches.segments.push(Segment::Instance {
                    template: u32::from(candidate),
                    start: index as u32,
                    values: matches.values.len() as u32,
                });
                matches.values.extend_from_slice(scratch);
                matches.instances += 1;
                matches.matched_records += len;
            }
            return Some(len);
        }
        None
    }

    /// The locals and outside nodes of an instance whose values are known,
    /// for a receiver that expanded it.
    pub(crate) fn instance_nodes(
        &mut self,
        template: usize,
        values: &[u32],
    ) -> (&[(u32, bool)], &[u32]) {
        let template = &self.plan.templates[template];
        self.locals.clear();
        self.locals.extend(
            template
                .defines
                .iter()
                .map(|&(local, flag)| (values[usize::from(local)], flag)),
        );
        self.outside.clear();
        self.outside.extend(
            template
                .node_slots
                .iter()
                .map(|&slot| values[template.nodes + usize::from(slot)]),
        );
        (&self.locals, &self.outside)
    }

    pub(crate) fn note_instance(&mut self, records: usize, proved: bool) {
        if proved {
            self.stats.instances += 1;
            self.stats.matched_records += records as u64;
        } else {
            self.stats.refuted += 1;
        }
    }
}

fn word(record: &[u8; RECORD_SIZE], at: usize) -> u32 {
    u32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]])
}

/// The same exact-match rules as [`super::Matcher`], on raw record bytes:
/// heads, zero words, constants, bound atoms, consistent locals and slots,
/// and outside nodes that the instance did not create.
fn structural(
    plan: &Plan,
    template: &PlanTemplate,
    binding: &AtomBinding,
    scratch: &mut Vec<u32>,
    set: &mut Vec<bool>,
    window: &[[u8; RECORD_SIZE]],
    strings: StringTable<'_>,
) -> bool {
    scratch.clear();
    scratch.resize(template.width, 0);
    set.clear();
    set.resize(template.width, false);
    let nodes = template.nodes;
    // The caller compared the heads.
    for (op, record) in template.ops.iter().zip(window) {
        for (i, arg) in op.args.iter().enumerate() {
            let value = word(record, 4 + i * 4);
            let ok = match *arg {
                Arg::Zero => value == 0,
                Arg::Define(local) => {
                    let local = usize::from(local);
                    scratch[local] = value;
                    set[local] = true;
                    true
                }
                Arg::Local(local) => {
                    let local = usize::from(local);
                    set[local] && scratch[local] == value
                }
                Arg::NodeSlot(slot) => {
                    let at = nodes + usize::from(slot);
                    let external = value != 0 && !(0..nodes).any(|l| set[l] && scratch[l] == value);
                    if !external {
                        false
                    } else if set[at] {
                        scratch[at] == value
                    } else {
                        scratch[at] = value;
                        set[at] = true;
                        true
                    }
                }
                Arg::TextSlot(slot) => {
                    let at = nodes + usize::from(slot);
                    match strings.get(value) {
                        None => false,
                        Some(_) if !set[at] => {
                            scratch[at] = value;
                            set[at] = true;
                            true
                        }
                        Some(text) => strings
                            .get(scratch[at])
                            .is_some_and(|first| first.le_units() == text.le_units()),
                    }
                }
                Arg::Text(si) => strings
                    .get(value)
                    .is_some_and(|text| text.le_units() == plan.string_le(si)),
                Arg::Atom(key) => binding.id(key) == Some(value),
            };
            if !ok {
                return false;
            }
        }
    }
    true
}
