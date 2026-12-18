// SPDX-License-Identifier: MIT
//! Template candidates from recorded journal batches.
//!
//! This stands in for the compiler's template producer, which needs the
//! precalculation work of M5. It only proposes templates: every instance is
//! still matched exactly at runtime, so a wrong proposal can cost matching
//! time but cannot change what the mirror applies.
//!
//! A batch is split at every record a template cannot contain. Within a run,
//! the inserts between the nodes the run creates give each node a subtree;
//! a subtree whose records form one contiguous stretch, with no record about
//! anything else inside it, is a block. React's complete phase writes a
//! subtree that way: children first, then the parent and its attributes.
//! Blocks with the same shape (opcodes, flags, atoms and node structure) are
//! grouped; a text operand that is identical in every block of a group
//! becomes a constant, the rest become slots.

use std::collections::HashMap;

use oxreact_types::journal::{AtomKind, Opcode, Record};
use oxreact_types::uiir::{
    Module, NO_NAME, Op, OpKind, Operand, SlotKind, Template, UiirError, ValidModule,
};

use super::matcher::string_operands;
use crate::StringTable;

#[derive(Clone, Copy, Debug)]
pub struct InferConfig {
    /// Blocks a shape needs before it becomes a template.
    pub min_instances: usize,
    pub min_ops: usize,
    pub max_ops: usize,
    pub max_templates: usize,
}

impl Default for InferConfig {
    fn default() -> Self {
        Self {
            min_instances: 4,
            min_ops: 4,
            max_ops: 256,
            max_templates: 16,
        }
    }
}

/// A shape operand before constants are chosen.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ShapeArg {
    Zero,
    Local(u16),
    External(u16),
    /// The n-th text operand of the block.
    Text(u16),
    Atom(AtomKind, Box<[u16]>),
    Word(u32),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ShapeOp {
    op: u8,
    flags: u8,
    args: [ShapeArg; 3],
}

#[derive(Debug, Default)]
struct Group {
    count: usize,
    first_seen: usize,
    /// Per text position: the common text, or None once two blocks differ.
    texts: Vec<Option<Vec<u16>>>,
}

/// Collects block shapes across batches.
#[derive(Debug, Default)]
pub struct Inference {
    atoms: HashMap<u32, (AtomKind, Box<[u16]>)>,
    groups: HashMap<Vec<ShapeOp>, Group>,
    blocks: usize,
}

impl Inference {
    pub fn new() -> Self {
        Self::default()
    }

    /// Learns atoms without proposing blocks, for the pack's initial batches.
    pub fn observe_atoms(&mut self, records: &[Record], strings: StringTable<'_>) {
        for record in records {
            self.atom(record, strings);
        }
    }

    fn atom(&mut self, record: &Record, strings: StringTable<'_>) {
        if record.op == Opcode::DefineAtom
            && let (Some(kind), Some(text)) = (AtomKind::from_raw(record.c), strings.get(record.b))
        {
            self.atoms.insert(record.a, (kind, text.units().collect()));
        }
    }

    /// Adds one validated batch.
    pub fn add_batch(
        &mut self,
        records: &[Record],
        strings: StringTable<'_>,
        config: &InferConfig,
    ) {
        let mut start = 0;
        while start < records.len() {
            if !eligible(&records[start]) {
                self.atom(&records[start], strings);
                start += 1;
                continue;
            }
            let mut end = start;
            while end < records.len() && eligible(&records[end]) {
                end += 1;
            }
            self.add_run(&records[start..end], strings, config);
            start = end;
        }
    }

    fn add_run(&mut self, run: &[Record], strings: StringTable<'_>, config: &InferConfig) {
        // The nodes this run creates and their parents within the run.
        let mut index: HashMap<u32, usize> = HashMap::new();
        let mut parent: Vec<Option<usize>> = Vec::new();
        // Which created node each record is about: the parent for an insert
        // under a created node, otherwise the subject. None for a record
        // about an outside node, which no block may contain.
        let mut owner: Vec<Option<usize>> = Vec::with_capacity(run.len());
        for record in run {
            if matches!(record.op, Opcode::CreateElement | Opcode::CreateText) {
                index.insert(record.a, parent.len());
                parent.push(None);
            }
            let about = match record.op {
                Opcode::Insert => match (index.get(&record.a), index.get(&record.b)) {
                    (Some(&p), Some(&c)) => {
                        parent[c] = Some(p);
                        Some(p)
                    }
                    _ => None,
                },
                _ => index.get(&record.a).copied(),
            };
            owner.push(about);
        }
        // Each node's subtree spans from its first to its last record.
        let mut span: Vec<(usize, usize)> = vec![(usize::MAX, 0); parent.len()];
        for (at, about) in owner.iter().enumerate() {
            let mut cursor = *about;
            let mut depth = 0;
            while let Some(node) = cursor {
                let (lo, hi) = &mut span[node];
                *lo = (*lo).min(at);
                *hi = (*hi).max(at);
                cursor = parent[node];
                depth += 1;
                if depth > parent.len() {
                    break;
                }
            }
        }
        let inside = |about: Option<usize>, root: usize| {
            let mut cursor = about;
            let mut depth = 0;
            while let Some(node) = cursor {
                if node == root {
                    return true;
                }
                cursor = parent[node];
                depth += 1;
                if depth > parent.len() {
                    return false;
                }
            }
            false
        };
        // A subtree is a block when its span holds only records about it.
        for (root, &(lo, hi)) in span.iter().enumerate() {
            if lo == usize::MAX {
                continue;
            }
            let len = hi - lo + 1;
            if len < config.min_ops || len > config.max_ops {
                continue;
            }
            if (lo..=hi).all(|at| inside(owner[at], root)) {
                self.add_block(&run[lo..=hi], strings);
            }
        }
    }

    fn add_block(&mut self, block: &[Record], strings: StringTable<'_>) {
        let mut locals: HashMap<u32, u16> = HashMap::new();
        let mut externals: HashMap<u32, u16> = HashMap::new();
        let mut texts: Vec<Vec<u16>> = Vec::new();
        let mut shape = Vec::with_capacity(block.len());
        for record in block {
            let is_string = string_operands(record);
            let mut args = [ShapeArg::Zero, ShapeArg::Zero, ShapeArg::Zero];
            for (i, word) in [record.a, record.b, record.c].into_iter().enumerate() {
                args[i] = if is_string[i] {
                    let Some(text) = strings.get(word) else {
                        return;
                    };
                    texts.push(text.units().collect());
                    ShapeArg::Text(texts.len() as u16 - 1)
                } else if i == 0 && matches!(record.op, Opcode::CreateElement | Opcode::CreateText)
                {
                    let next = locals.len() as u16;
                    ShapeArg::Local(*locals.entry(word).or_insert(next))
                } else if atom_operand(record.op, i) {
                    if word == 0 {
                        ShapeArg::Zero
                    } else {
                        let Some((kind, text)) = self.atoms.get(&word) else {
                            return;
                        };
                        ShapeArg::Atom(*kind, text.clone())
                    }
                } else if node_operand(record.op, i) {
                    if word == 0 {
                        ShapeArg::Zero
                    } else if let Some(&local) = locals.get(&word) {
                        ShapeArg::Local(local)
                    } else {
                        let next = externals.len() as u16;
                        ShapeArg::External(*externals.entry(word).or_insert(next))
                    }
                } else if word == 0 {
                    ShapeArg::Zero
                } else {
                    ShapeArg::Word(word)
                };
            }
            shape.push(ShapeOp {
                op: record.op as u8,
                flags: record.flags,
                args,
            });
        }
        self.blocks += 1;
        let order = self.groups.len();
        let group = self.groups.entry(shape).or_insert_with(|| Group {
            first_seen: order,
            ..Group::default()
        });
        if group.count == 0 {
            group.texts = texts.into_iter().map(Some).collect();
        } else {
            for (common, text) in group.texts.iter_mut().zip(texts) {
                if common.as_ref().is_some_and(|c| *c != text) {
                    *common = None;
                }
            }
        }
        group.count += 1;
    }

    /// Blocks seen in total.
    pub fn blocks(&self) -> usize {
        self.blocks
    }

    /// Builds and validates a module from the most frequent shapes. A shape
    /// that does not validate is left out and listed in the second value.
    pub fn finish(self, config: &InferConfig) -> (ValidModule, Vec<UiirError>) {
        let mut groups: Vec<_> = self
            .groups
            .into_iter()
            .filter(|(_, group)| group.count >= config.min_instances)
            .collect();
        groups.sort_by(|a, b| {
            (b.1.count * b.0.len())
                .cmp(&(a.1.count * a.0.len()))
                .then(a.1.first_seen.cmp(&b.1.first_seen))
        });
        let mut module = Module::default();
        let mut strings: HashMap<Vec<u16>, u32> = HashMap::new();
        let mut rejected = Vec::new();
        for (shape, group) in groups {
            if module.templates.len() == config.max_templates {
                break;
            }
            let mut candidate = module.clone();
            let mut intern = |text: &[u16]| -> u32 {
                if let Some(&index) = strings.get(text) {
                    return index;
                }
                let index = candidate.strings.len() as u32;
                candidate.strings.push(text.to_vec());
                index
            };
            let mut slots = Vec::new();
            let mut external_slot: HashMap<u16, u16> = HashMap::new();
            let mut nodes = 0u16;
            let mut ops = Vec::with_capacity(shape.len());
            let mut fits = true;
            for shape_op in &shape {
                let Some(kind) = OpKind::from_raw(shape_op.op) else {
                    fits = false;
                    break;
                };
                let mut operands = [Operand::Zero; 3];
                for (operand, arg) in operands.iter_mut().zip(&shape_op.args) {
                    *operand = match arg {
                        ShapeArg::Zero => Operand::Zero,
                        ShapeArg::Local(l) => {
                            nodes = nodes.max(l + 1);
                            Operand::Local(*l)
                        }
                        ShapeArg::External(e) => {
                            let next = slots.len() as u16;
                            let slot = *external_slot.entry(*e).or_insert(next);
                            if slot == next {
                                slots.push(SlotKind::Node);
                            }
                            Operand::Slot(slot)
                        }
                        ShapeArg::Text(t) => match &group.texts[usize::from(*t)] {
                            Some(text) => Operand::String(intern(text)),
                            None => {
                                slots.push(SlotKind::Text);
                                Operand::Slot(slots.len() as u16 - 1)
                            }
                        },
                        ShapeArg::Atom(_, text) => Operand::Atom(intern(text)),
                        ShapeArg::Word(_) => {
                            fits = false;
                            Operand::Zero
                        }
                    };
                }
                ops.push(Op {
                    kind,
                    flags: shape_op.flags,
                    a: operands[0],
                    b: operands[1],
                    c: operands[2],
                });
            }
            if !fits {
                continue;
            }
            candidate.templates.push(Template {
                id: module.templates.len() as u32 + 1,
                name: NO_NAME,
                required_flags: 0,
                nodes,
                slots,
                ops,
            });
            match candidate.clone().validate() {
                Ok(_) => {
                    for (index, text) in candidate.strings.iter().enumerate() {
                        strings.entry(text.clone()).or_insert(index as u32);
                    }
                    module = candidate;
                }
                Err(error) => rejected.push(error),
            }
        }
        (
            module
                .validate()
                .expect("every accepted template validated"),
            rejected,
        )
    }
}

fn eligible(record: &Record) -> bool {
    OpKind::from_opcode(record.op).is_some()
}

fn atom_operand(op: Opcode, index: usize) -> bool {
    matches!(
        (op, index),
        (Opcode::CreateElement, 1 | 2) | (Opcode::SetAttr, 1) | (Opcode::SetStyle, 1)
    )
}

fn node_operand(op: Opcode, index: usize) -> bool {
    matches!(
        (op, index),
        (Opcode::Insert, 0..=2) | (Opcode::SetAttr | Opcode::SetStyle | Opcode::SetText, 0)
    )
}
