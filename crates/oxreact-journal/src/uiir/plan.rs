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
//!
//! # Selection and the cost guard
//!
//! [`Plan::new`] orders the candidates of each record longest first, then by
//! module order, so a template that another one starts with is tried after
//! it. It drops a template whose ops repeat an earlier one's, and keeps at
//! most [`MAX_CANDIDATES`] per dispatch key. [`Plan::summary`] reports what
//! it kept.
//!
//! Each document weighs what matching saves against what it spends with a
//! [`CostModel`]: integer weights per counted event, never a clock. A
//! template that has cost more than it saved, beyond its allowance, is
//! retired for that document. The document switches matching off when its
//! running balance is spent, which bounds what matching can ever cost it,
//! or when no instance was proven in [`PlanConfig::probation_records`]. All of these decisions depend only on
//! the module and the batches, so the same journal gets the same instances,
//! the same retirements and the same capture on every run and every
//! machine. None of them changes what validation accepts.

use std::sync::Arc;

use oxreact_types::journal::{AtomKind, Opcode, RECORD_SIZE};

use super::matcher::{Arg, AtomBinding, CompiledModule, Matches, Segment};
use crate::StringTable;

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

/// The most templates a single record tries: candidates are kept per
/// dispatch key, longest first, up to this many.
pub const MAX_CANDIDATES: usize = 16;

/// Dispatch tables index atom ids below this bound. A record with a larger
/// id tries no template.
const MAX_ATOM: u32 = 1 << 20;

/// Records whose opcode and flags make up a head signature.
const SIGNATURE_RECORDS: usize = 8;

/// Weights of the cost guard, in work units of about a nanosecond on the
/// reference machine (see `docs/aot-uiir.md`). Only their ratios matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CostModel {
    /// Validating one record plainly.
    pub record: u32,
    /// Checking one record of a candidate whose heads and atoms agreed.
    pub screen_record: u32,
    /// Proving one node of an instance: an outside node or a local.
    pub proof_node: u32,
    /// Starting one candidate: comparing its head signature.
    pub attempt: u32,
    /// Comparing one record head of a candidate whose signature agreed.
    pub compare: u32,
    /// Looking up the candidates of a record that may start a template.
    pub lookup: u32,
    /// What the planned loop adds to every record of a matching batch.
    pub overhead: u32,
    /// How many instances' saving a template may lose before it is
    /// retired. Instances of one template often come together, when a
    /// dialog opens, long after the records that only tried it.
    pub template_allowance: u32,
    /// What a document may lose before matching switches off.
    pub document_allowance: u32,
}

impl Default for CostModel {
    /// Calibrated on the held-out recordings of `docs/aot-uiir.md`, release
    /// build, one performance core: `record` from virtual-list's measured
    /// saving per instance, `attempt` and `compare` from timed misses,
    /// `overhead` from Excalidraw's matching-off runs.
    fn default() -> Self {
        Self {
            record: 24,
            screen_record: 3,
            proof_node: 25,
            attempt: 2,
            compare: 1,
            lookup: 4,
            overhead: 1,
            template_allowance: 8,
            document_allowance: 16_384,
        }
    }
}

impl CostModel {
    /// What one instance of `template` saves: plain validation of its
    /// records minus the attempt, the structural check and the proof.
    fn saving(&self, template: &PlanTemplate) -> i64 {
        let len = template.ops.len() as i64;
        len * (i64::from(self.record) - i64::from(self.compare) - i64::from(self.screen_record))
            - i64::from(self.attempt)
            - template.proof_nodes() as i64 * i64::from(self.proof_node)
    }

    /// What a candidate that failed cost.
    fn miss(&self, template: &PlanTemplate, miss: Miss) -> i64 {
        let len = template.ops.len() as i64;
        let mut cost = i64::from(self.attempt);
        match miss {
            Miss::Screen(compared) => cost += compared as i64 * i64::from(self.compare),
            Miss::Structure | Miss::Proof => {
                cost += len * i64::from(self.compare + self.screen_record);
                if miss == Miss::Proof {
                    cost += template.proof_nodes() as i64 * i64::from(self.proof_node);
                }
            }
        }
        cost
    }
}

/// Guardrails for one document's planned validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanConfig {
    /// Records to validate before matching must have proven an instance.
    pub probation_records: u64,
    /// An extra rule, off at zero: after probation, matching stays on only
    /// while at least this share of records, in percent, were validated
    /// through instance proofs.
    pub min_matched_percent: u8,
    /// Keep each batch's segments and instance values, for an encoder.
    pub capture: bool,
    /// The cost guard. `None` tries every template for as long as the plan
    /// is installed, as a sender that puts bytes first does.
    pub costs: Option<CostModel>,
}

impl Default for PlanConfig {
    fn default() -> Self {
        Self {
            probation_records: 8192,
            min_matched_percent: 0,
            capture: false,
            costs: Some(CostModel::default()),
        }
    }
}

impl PlanConfig {
    /// A sender's configuration: capture on and every template tried, so
    /// the compact transport saves every byte the module allows.
    pub fn bytes_first() -> Self {
        Self {
            capture: true,
            costs: None,
            ..Self::default()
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
    /// Records that looked up their candidates.
    pub lookups: u64,
    /// Template candidates tried.
    pub attempts: u64,
    /// Candidates whose heads and constant atoms matched, so the operands
    /// were compared.
    pub screened: u64,
    /// Structural matches whose proof failed. Their records were validated
    /// one by one.
    pub refuted: u64,
    /// Templates retired in this document by the cost guard.
    pub retired: u64,
    /// Work saved minus work spent so far, in [`CostModel`] units. Zero
    /// without a cost guard.
    pub net_units: i64,
    /// The guard switched matching off for this document.
    pub disabled: bool,
}

/// Counters of one template in one document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TemplateStats {
    pub attempts: u64,
    pub screened: u64,
    pub refuted: u64,
    pub instances: u64,
    /// Work saved minus work spent, in [`CostModel`] units.
    pub net_units: i64,
    /// The cost guard stopped trying this template in this document.
    pub retired: bool,
}

/// What [`Plan::new`] kept of a module.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanSummary {
    pub templates: usize,
    /// Templates some record can try.
    pub dispatched: usize,
    /// Templates whose ops repeat an earlier template's: never tried.
    pub duplicates: usize,
    /// Templates beyond [`MAX_CANDIDATES`] for their dispatch key.
    pub over_limit: usize,
    /// The most candidates any record tries.
    pub max_candidates: usize,
    /// The most record heads one record's candidates compare.
    pub max_compared: usize,
}

/// One template op, planned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlanOp {
    /// Opcode, flags and two zero padding bytes, as one little-endian word.
    pub head: u32,
    pub args: [Arg; 3],
}

#[derive(Clone, Debug)]
pub(crate) struct PlanTemplate {
    pub ops: Vec<PlanOp>,
    /// The opcode and flags of the first [`SIGNATURE_RECORDS`] ops, 16 bits
    /// each, and the mask of the bits that count: the fast rejection.
    pub signature: u128,
    pub signature_mask: u128,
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

impl PlanTemplate {
    fn proof_nodes(&self) -> usize {
        self.defines.len() + self.node_slots.len()
    }

    fn first_op(&self) -> usize {
        self.heads[0] as usize & 0xff
    }
}

/// A module planned for validation. Shared by every document.
#[derive(Debug)]
pub struct Plan {
    module: Arc<CompiledModule>,
    pub(crate) templates: Vec<PlanTemplate>,
    /// Each template's position in the try order: longest first, then
    /// module order.
    rank: Vec<u32>,
    /// Whether a record can try the template at all.
    dispatched: Vec<bool>,
    /// Candidate templates by first opcode, in try order, for opcodes
    /// without a dispatch operand.
    by_op: Vec<Vec<u16>>,
    /// For an opcode whose every template starts with a constant atom at
    /// the same operand (a tag, an attribute name), that operand: a record
    /// then tries only the templates of the atom it carries.
    dispatch_operand: Vec<Option<u8>>,
    /// (opcode, atom key, templates in try order) for the dispatched
    /// opcodes.
    groups: Vec<(u8, u32, Vec<u16>)>,
    /// Indices into `groups` by atom key.
    key_groups: Vec<Vec<u32>>,
    /// Module strings as little-endian units, for byte comparison.
    strings_le: Vec<Box<[[u8; 2]]>>,
    shortest: usize,
    summary: PlanSummary,
}

impl Plan {
    pub fn new(module: Arc<CompiledModule>) -> Arc<Self> {
        let text = |key: u32| {
            let (_, si) = module.keys[key as usize];
            module.module().string(si)
        };
        let is = |key: u32, value: &str| text(key).iter().copied().eq(value.encode_utf16());
        let mut templates = Vec::with_capacity(module.templates.len());
        for compiled in &module.templates {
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
            let (signature, signature_mask) = ops.iter().take(SIGNATURE_RECORDS).enumerate().fold(
                (0u128, 0u128),
                |(signature, mask), (k, op)| {
                    (
                        signature | (u128::from(op.head & 0xffff) << (16 * k)),
                        mask | (0xffff << (16 * k)),
                    )
                },
            );
            templates.push(PlanTemplate {
                signature,
                signature_mask,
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
        // The try order: longest first, so a template that another starts
        // with comes after it, then module order. A total order on indices,
        // so the plan is the same on every run.
        let mut order: Vec<u16> = (0..templates.len() as u16).collect();
        order.sort_by_key(|&t| (std::cmp::Reverse(templates[usize::from(t)].ops.len()), t));
        let mut rank = vec![0u32; templates.len()];
        for (position, &t) in order.iter().enumerate() {
            rank[usize::from(t)] = position as u32;
        }
        let mut summary = PlanSummary {
            templates: templates.len(),
            ..PlanSummary::default()
        };
        // A template with the same ops as one tried before it never
        // matches: the earlier one always wins.
        let mut dispatched = vec![true; templates.len()];
        for (i, &t) in order.iter().enumerate() {
            let ops = &templates[usize::from(t)].ops;
            if order[..i]
                .iter()
                .any(|&e| dispatched[usize::from(e)] && templates[usize::from(e)].ops == *ops)
            {
                dispatched[usize::from(t)] = false;
                summary.duplicates += 1;
            }
        }
        let mut by_op = vec![Vec::new(); 256];
        for &t in &order {
            if dispatched[usize::from(t)] {
                by_op[templates[usize::from(t)].first_op()].push(t);
            }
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
        // Bound the work of one record.
        let lists = by_op
            .iter_mut()
            .chain(groups.iter_mut().map(|(_, _, members)| members));
        for list in lists {
            for &t in list.iter().skip(MAX_CANDIDATES) {
                dispatched[usize::from(t)] = false;
                summary.over_limit += 1;
            }
            list.truncate(MAX_CANDIDATES);
            summary.max_candidates = summary.max_candidates.max(list.len());
            let compared = list
                .iter()
                .map(|&t| templates[usize::from(t)].ops.len())
                .sum();
            summary.max_compared = summary.max_compared.max(compared);
        }
        summary.dispatched = dispatched.iter().filter(|&&d| d).count();
        let mut key_groups = vec![Vec::new(); module.keys.len()];
        for (index, (_, key, _)) in groups.iter().enumerate() {
            key_groups[*key as usize].push(index as u32);
        }
        let strings_le = module
            .module()
            .module()
            .strings
            .iter()
            .map(|s| s.iter().map(|u| u.to_le_bytes()).collect())
            .collect();
        let shortest = templates.iter().map(|t| t.ops.len()).min().unwrap_or(0);
        Arc::new(Self {
            module,
            templates,
            rank,
            dispatched,
            by_op,
            dispatch_operand,
            groups,
            key_groups,
            strings_le,
            shortest,
            summary,
        })
    }

    pub fn module(&self) -> &Arc<CompiledModule> {
        &self.module
    }

    /// The fewest records a template instance has.
    pub fn shortest(&self) -> usize {
        self.shortest
    }

    /// What the plan kept of its module.
    pub fn summary(&self) -> PlanSummary {
        self.summary
    }

    /// Template indices in the order a record tries them.
    pub fn try_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.templates.len()).collect();
        order.sort_by_key(|&t| self.rank[t]);
        order
    }

    /// Whether some record can try template `index`.
    pub fn is_dispatched(&self, index: usize) -> bool {
        self.dispatched[index]
    }

    /// What one instance of template `index` saves under `costs`, in its
    /// units. A template that saves nothing is never tried under the guard.
    pub fn saving(&self, index: usize, costs: &CostModel) -> i64 {
        costs.saving(&self.templates[index])
    }

    /// Module text by string pool index, as little-endian units.
    pub(crate) fn string_le(&self, index: u32) -> &[[u8; 2]] {
        &self.strings_le[index as usize]
    }
}

/// Why a candidate failed, for its cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Miss {
    /// A head or constant atom differed after this many records.
    Screen(usize),
    Structure,
    Proof,
}

#[derive(Clone, Copy, Debug, Default)]
struct TemplateState {
    stats: TemplateStats,
    /// What the template may still lose before it is retired.
    credit: i64,
    saving: i64,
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
    templates: Vec<TemplateState>,
    /// Live templates by first opcode, and whether an opcode may start one.
    live_by_op: Vec<u32>,
    starts: [bool; 256],
    /// `starts`, and DEFINE_ATOM: where a plain run ends.
    stops: [bool; 256],
    /// What the document may still lose before matching switches off.
    balance: i64,
    retiring: Vec<u16>,
    scratch: Vec<u32>,
    set: Vec<bool>,
    locals: Vec<(u32, bool)>,
    outside: Vec<u32>,
    changed: Vec<u32>,
    matches: Matches,
    /// Record indices no instance may straddle, for the next batch only.
    barriers: Vec<usize>,
    /// The plan's dispatch groups under this document's binding: by
    /// opcode, a table from atom id to 1 + an index into `lists`.
    tables: Vec<Vec<u32>>,
    lists: Vec<Vec<u16>>,
    /// The binding changed in a way the tables did not follow.
    stale: bool,
}

impl DocumentPlan {
    pub fn new(plan: Arc<Plan>, config: PlanConfig) -> Self {
        let mut this = Self {
            binding: AtomBinding::new(Arc::clone(&plan.module)),
            templates: vec![TemplateState::default(); plan.templates.len()],
            live_by_op: vec![0; 256],
            starts: [false; 256],
            stops: [false; 256],
            balance: config.costs.map_or(0, |c| i64::from(c.document_allowance)),
            plan,
            config,
            seeded: false,
            stats: PlanStats::default(),
            retiring: Vec::new(),
            scratch: Vec::new(),
            set: Vec::new(),
            locals: Vec::new(),
            outside: Vec::new(),
            changed: Vec::new(),
            matches: Matches::default(),
            barriers: Vec::new(),
            tables: vec![Vec::new(); 256],
            lists: Vec::new(),
            stale: true,
        };
        for (index, state) in this.templates.iter_mut().enumerate() {
            let template = &this.plan.templates[index];
            if let Some(costs) = &config.costs {
                state.saving = costs.saving(template);
                state.credit = state.saving * i64::from(costs.template_allowance.max(1));
                // A template that cannot save anything is never tried.
                if state.saving <= 0 {
                    state.stats.retired = true;
                    this.stats.retired += 1;
                }
            }
            if this.plan.dispatched[index] && !state.stats.retired {
                this.live_by_op[template.first_op()] += 1;
            }
        }
        for (op, &live) in this.live_by_op.iter().enumerate() {
            this.starts[op] = live > 0;
        }
        this.stops = this.starts;
        this.stops[Opcode::DefineAtom as usize] = true;
        if this.live_by_op.iter().all(|&live| live == 0) {
            this.disable();
        }
        this
    }

    /// Switches matching off for this document, for good.
    fn disable(&mut self) {
        self.stats.disabled = true;
        self.starts = [false; 256];
        self.stops = [false; 256];
        self.stops[Opcode::DefineAtom as usize] = true;
    }

    /// Rebuilds the dispatch tables from the current binding.
    fn rebuild(&mut self) {
        for table in &mut self.tables {
            table.clear();
        }
        for list in &mut self.lists {
            list.clear();
        }
        let mut used = 0;
        for index in 0..self.plan.groups.len() {
            let key = self.plan.groups[index].1;
            if let Some(id) = self.binding.id(key) {
                used = self.add_group(index, id, used);
            }
        }
        self.lists.truncate(used);
        self.stale = false;
    }

    /// Adds one dispatch group under atom `id`. `used` lists are in use;
    /// returns the new count.
    fn add_group(&mut self, group: usize, id: u32, mut used: usize) -> usize {
        if id >= MAX_ATOM {
            return used;
        }
        let (op, _, members) = &self.plan.groups[group];
        let table = &mut self.tables[usize::from(*op)];
        if table.len() <= id as usize {
            table.resize(id as usize + 1, 0);
        }
        let at = &mut table[id as usize];
        if *at == 0 {
            if used == self.lists.len() {
                self.lists.push(Vec::new());
            }
            self.lists[used].clear();
            used += 1;
            *at = used as u32;
        }
        let list = &mut self.lists[*at as usize - 1];
        let templates = &self.templates;
        list.extend(
            members
                .iter()
                .filter(|&&t| !templates[usize::from(t)].stats.retired),
        );
        let rank = &self.plan.rank;
        list.sort_unstable_by_key(|&t| rank[usize::from(t)]);
        list.dedup();
        list.truncate(MAX_CANDIDATES);
        used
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

    /// Counters per template, by module index.
    pub fn template_stats(&self) -> impl ExactSizeIterator<Item = TemplateStats> + '_ {
        self.templates.iter().map(|state| state.stats)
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

    /// Whether the decoder can validate plainly: matching is off and
    /// nothing is captured.
    #[inline]
    pub(crate) fn plain(&self) -> bool {
        self.stats.disabled && !self.config.capture
    }

    /// Counts a batch validated plainly, and drops the binding, which the
    /// plain path does not keep up to date. A later compact batch binds the
    /// decoder's atoms anew.
    pub(crate) fn passed_plainly(&mut self, records: usize) {
        self.stats.batches += 1;
        self.stats.records += records as u64;
        self.matches.clear();
        self.barriers.clear();
        if self.seeded {
            self.reset_binding();
        }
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
            if let Some(costs) = self.config.costs {
                self.spend(records as i64 * i64::from(costs.overhead));
            }
        }
        on
    }

    /// Learns an atom the decoder accepted in the current batch, and adds
    /// the dispatch groups of each module atom it binds.
    pub(crate) fn observe_atom(&mut self, id: u32, kind: AtomKind, text: &[u16]) {
        let before = self.binding.changes();
        self.binding.observe_atom(id, kind as u32, text);
        if self.binding.changes() == before || self.stale {
            return;
        }
        let mut changed = std::mem::take(&mut self.changed);
        changed.clear();
        changed.extend(self.binding.changed_since(before));
        for &key in &changed {
            // A key that was bound before, or is now ambiguous, takes a
            // rebuild: rare, and simpler than removing entries.
            match self.binding.id(key) {
                Some(id) if !self.binding.was_bound(before, key) => {
                    let mut used = self.lists.len();
                    for g in 0..self.plan.key_groups[key as usize].len() {
                        let group = self.plan.key_groups[key as usize][g] as usize;
                        used = self.add_group(group, id, used);
                    }
                }
                _ => self.stale = true,
            }
        }
        self.changed = changed;
    }

    /// Whether a record with this first byte could start an instance.
    /// Measured: checking the dispatch table here as well costs more than
    /// the calls it saves.
    #[inline]
    pub(crate) fn starts(&self, record: &[u8; RECORD_SIZE]) -> bool {
        self.starts[usize::from(record[0])]
    }

    /// The first record from `index` on that may start an instance or
    /// defines an atom, or the batch's length.
    #[inline]
    pub(crate) fn next_stop(&self, records: &[[u8; RECORD_SIZE]], index: usize) -> usize {
        records[index..]
            .iter()
            .position(|record| self.stops[usize::from(record[0])])
            .map_or(records.len(), |at| index + at)
    }

    /// Records `count` ordinary records from `index` for the capture.
    #[inline]
    pub(crate) fn raw(&mut self, index: usize, count: usize) {
        if self.config.capture {
            self.matches.raw_run(index, count);
        }
    }

    /// Spends from the document's balance. Matching switches off when it
    /// is gone.
    fn spend(&mut self, units: i64) {
        self.stats.net_units -= units;
        self.balance -= units;
        if self.balance < 0 && !self.stats.disabled {
            self.disable();
        }
    }

    /// Ends one batch and applies the guard.
    pub(crate) fn finish(&mut self, records: usize) {
        self.barriers.clear();
        self.stats.records += records as u64;
        if self.stats.disabled || self.stats.records < self.config.probation_records {
            return;
        }
        // After probation the module must have shown that it applies to
        // this document at all. What matching costs meanwhile is bounded by
        // the balance, at any time.
        let idle = self.config.costs.is_some() && self.stats.instances == 0;
        let rare = self.stats.matched_records * 100
            < u64::from(self.config.min_matched_percent) * self.stats.records;
        if idle || rare {
            self.disable();
        }
    }

    pub(crate) fn commit(&mut self) {
        self.binding.commit();
    }

    /// The binding was changed from outside, as compact expansion does.
    pub(crate) fn binding_changed(&mut self) {
        self.stale = true;
    }

    /// Forgets every binding: the next batch binds the decoder's atoms anew.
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

    /// Retires the templates the last candidate loop gave up on.
    fn retire_pending(&mut self) {
        while let Some(t) = self.retiring.pop() {
            for list in &mut self.lists {
                list.retain(|&m| m != t);
            }
            let op = self.plan.templates[usize::from(t)].first_op();
            if self.plan.dispatched[usize::from(t)] {
                self.live_by_op[op] -= 1;
            }
            if self.live_by_op[op] == 0 {
                self.starts[op] = false;
                self.stops[op] = op == Opcode::DefineAtom as usize;
            }
        }
        if !self.stats.disabled && self.live_by_op.iter().all(|&live| live == 0) {
            self.disable();
        }
    }

    /// Tries every candidate template at `index`, in the plan's order.
    /// `prove` checks the instance against the document (outside nodes
    /// live, locals fresh) and records the locals it creates when it
    /// succeeds. Returns the number of records the instance covers.
    pub(crate) fn try_at(
        &mut self,
        records: &[[u8; RECORD_SIZE]],
        index: usize,
        strings: StringTable<'_>,
        prove: impl FnMut(&[(u32, bool)], &[u32]) -> bool,
    ) -> Option<usize> {
        if self.stale {
            self.rebuild();
        }
        let (found, spent) = self.candidates_at(records, index, strings, prove);
        if !self.retiring.is_empty() {
            self.retire_pending();
        }
        if let Some(costs) = self.config.costs {
            self.spend(spent);
            let cap = 4 * i64::from(costs.document_allowance);
            self.balance = self.balance.min(cap);
        }
        found
    }

    /// The candidate loop. Returns the instance's length, if one was
    /// proven, and the units spent, net of the instance's saving.
    fn candidates_at(
        &mut self,
        records: &[[u8; RECORD_SIZE]],
        index: usize,
        strings: StringTable<'_>,
        mut prove: impl FnMut(&[(u32, bool)], &[u32]) -> bool,
    ) -> (Option<usize>, i64) {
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
            templates,
            retiring,
            ..
        } = self;
        let costs = config.costs;
        stats.lookups += 1;
        let mut spent = costs.map_or(0, |c| i64::from(c.lookup));
        let op = usize::from(records[index][0]);
        let candidates: &[u16] = match plan.dispatch_operand[op] {
            Some(operand) => {
                let id = word(&records[index], 4 + usize::from(operand) * 4);
                match tables[op].get(id as usize) {
                    Some(&at) if at != 0 => &lists[at as usize - 1],
                    _ => &[],
                }
            }
            None => &plan.by_op[op],
        };
        // The end of the run this record starts: the next barrier after it.
        let limit = if barriers.is_empty() {
            records.len()
        } else {
            barriers
                .iter()
                .copied()
                .find(|&barrier| barrier > index)
                .unwrap_or(records.len())
        };
        if candidates.is_empty() {
            return (None, spent);
        }
        // The opcode and flags of the next records, for the signatures.
        let signature = records[index..limit.min(index + SIGNATURE_RECORDS)]
            .iter()
            .enumerate()
            .fold(0u128, |signature, (k, record)| {
                signature | (u128::from(u16::from_le_bytes([record[0], record[1]])) << (16 * k))
            });
        for &candidate in candidates {
            let state = &mut templates[usize::from(candidate)];
            if state.stats.retired {
                continue;
            }
            let template = &plan.templates[usize::from(candidate)];
            let len = template.ops.len();
            if index + len > limit {
                continue;
            }
            let window = &records[index..index + len];
            stats.attempts += 1;
            state.stats.attempts += 1;
            let miss = if signature & template.signature_mask != template.signature {
                Miss::Screen(0)
            } else if let Some(compared) = screen(template, binding, window) {
                Miss::Screen(compared)
            } else {
                stats.screened += 1;
                state.stats.screened += 1;
                let exact = config.capture;
                if !structural(
                    plan, template, binding, scratch, set, window, strings, exact,
                ) {
                    Miss::Structure
                } else {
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
                    if prove(locals, outside) {
                        stats.instances += 1;
                        stats.matched_records += len as u64;
                        state.stats.instances += 1;
                        if let Some(c) = &costs {
                            let allowance = state.saving * i64::from(c.template_allowance.max(1));
                            state.credit = (state.credit + state.saving).min(2 * allowance);
                            state.stats.net_units += state.saving;
                            spent -= state.saving;
                        }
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
                        return (Some(len), spent);
                    }
                    stats.refuted += 1;
                    state.stats.refuted += 1;
                    Miss::Proof
                }
            };
            if let Some(c) = &costs {
                let cost = c.miss(template, miss);
                spent += cost;
                state.stats.net_units -= cost;
                state.credit -= cost;
                if state.credit < 0 {
                    state.stats.retired = true;
                    stats.retired += 1;
                    retiring.push(candidate);
                }
            }
        }
        (None, spent)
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

    /// Counts an instance a receiver expanded and proved, or refuted.
    pub(crate) fn note_instance(&mut self, template: usize, records: usize, proved: bool) {
        let state = &mut self.templates[template];
        if proved {
            self.stats.instances += 1;
            self.stats.matched_records += records as u64;
            state.stats.instances += 1;
            if self.config.costs.is_some() {
                state.stats.net_units += state.saving;
                self.stats.net_units += state.saving;
            }
        } else {
            self.stats.refuted += 1;
            state.stats.refuted += 1;
        }
    }
}

fn word(record: &[u8; RECORD_SIZE], at: usize) -> u32 {
    u32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]])
}

/// The fast rejection: the first record's constant atoms (a tag, an
/// attribute name), then every record head, then the other atoms. Returns
/// how many records were looked at before a difference, or `None` when all
/// agree.
#[inline]
fn screen(
    template: &PlanTemplate,
    binding: &AtomBinding,
    window: &[[u8; RECORD_SIZE]],
) -> Option<usize> {
    let atom = |&(record, operand, key): &(u16, u8, u32)| {
        binding.id(key)
            == Some(word(
                &window[usize::from(record)],
                4 + usize::from(operand) * 4,
            ))
    };
    let first = template.first_atoms;
    if !template.atoms[..first].iter().all(atom) {
        return Some(1);
    }
    if let Some(at) = template
        .heads
        .iter()
        .zip(window)
        .position(|(head, record)| word(record, 0) != *head)
    {
        return Some(at + 1);
    }
    if !template.atoms[first..].iter().all(atom) {
        return Some(window.len());
    }
    None
}

/// The operand rules, on raw record bytes: zero words, bound atoms,
/// consistent locals and node slots.
///
/// With `exact`, as a capture for the compact encoder needs, these are the
/// same rules as [`super::Matcher`]: constant strings equal the module's, a
/// text slot used twice carries the same text both times, and an outside
/// node is none of the instance's own locals. Without it, as validation
/// alone needs, a string operand only has to name a string of the batch:
/// plain validation of these opcodes checks no more, and never reads the
/// text. An outside node that is one of the locals cannot pass the proof,
/// which wants it live before the run and every local fresh.
#[allow(clippy::too_many_arguments)]
fn structural(
    plan: &Plan,
    template: &PlanTemplate,
    binding: &AtomBinding,
    scratch: &mut Vec<u32>,
    set: &mut Vec<bool>,
    window: &[[u8; RECORD_SIZE]],
    strings: StringTable<'_>,
    exact: bool,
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
                    let external = value != 0
                        && (!exact || !(0..nodes).any(|l| set[l] && scratch[l] == value));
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
                Arg::TextSlot(_) | Arg::Text(_) if !exact => strings.get(value).is_some(),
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
