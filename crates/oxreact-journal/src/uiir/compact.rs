// SPDX-License-Identifier: MIT
//! The compact transport: a batch whose matched runs are replaced by a
//! template index and the instance's live ids and operands, and whose
//! strings may name a module string instead of carrying the text.
//!
//! It is data only: a receiver instantiates it back into an ordinary
//! version 1 batch ([`expand_to_batch`], or `BatchDecoder::validate_compact`,
//! which also validates). Nothing applies it unless a caller opts in.
//!
//! ```text
//! header   magic u32 "OXUC", version u32 (2), segment bytes u32,
//!          string count u32, inline code units u32, pooled count u32
//! segment  u32 word: kind (bits 24-31) and n (bits 0-23)
//!          kind 1, raw: n ordinary 16-byte records
//!          kind 2, instance: template index n, then the template's values
//! strings  count + 1 offsets and the inline UTF-16LE units. A pooled string
//!          has no inline units.
//! pooled   (string index u32, module string index u32) pairs, by index
//! ```
//!
//! Expansion appends each module constant an instance uses once per batch,
//! after the batch's own strings.

use oxreact_types::journal::{
    BATCH_HEADER_SIZE, BATCH_VERSION, BatchHeader, MAX_RECORD_BYTES, Opcode, RECORD_SIZE, Record,
};
use oxreact_types::uiir::SlotKind;

use super::matcher::string_operands;
use super::matcher::{AtomBinding, CompiledModule, Matches, Segment};
use crate::StringTable;

pub const COMPACT_MAGIC: u32 = u32::from_le_bytes(*b"OXUC");
pub const COMPACT_VERSION: u32 = 2;
pub const COMPACT_HEADER_SIZE: usize = 24;
const RAW: u32 = 1;
const INSTANCE: u32 = 2;
const MAX_RUN: u32 = (1 << 24) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactError {
    Header,
    Truncated,
    Segment(u32),
    Template(u32),
    TooManyRecords,
    StringIndex(u32),
    Strings,
    /// A pooled entry is out of order, out of range or carries inline text.
    Pooled(u32),
    Expand(super::ExpandError),
}

/// Why `BatchDecoder::validate_compact` refused a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactBatchError {
    /// The decoder has no installed plan.
    NoPlan,
    Compact(CompactError),
    Journal(crate::JournalError),
}

impl std::fmt::Display for CompactBatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPlan => f.write_str("no UIIR plan is installed"),
            Self::Compact(error) => write!(f, "invalid compact batch: {error:?}"),
            Self::Journal(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for CompactBatchError {}

/// Encodes `matches` over the original batch. Strings that only matched
/// constant operands are left out and the rest renumbered. `pooled` names
/// batch strings, by original index in ascending order, whose text equals a
/// module string; they are sent by reference.
pub fn encode(
    module: &CompiledModule,
    records: &[Record],
    strings: StringTable<'_>,
    matches: &Matches,
    pooled: &[(u32, u32)],
) -> Vec<u8> {
    // Which strings something other than a template constant still needs.
    let mut keep = vec![false; strings.len()];
    let mut mark = |index: u32| {
        if let Some(slot) = keep.get_mut(index as usize) {
            *slot = true;
        }
    };
    for segment in &matches.segments {
        match *segment {
            Segment::Raw { start, len } => {
                for record in &records[start as usize..(start + len) as usize] {
                    for (is_string, word) in string_operands(record)
                        .into_iter()
                        .zip([record.a, record.b, record.c])
                    {
                        if is_string {
                            mark(word);
                        }
                    }
                }
            }
            Segment::Instance {
                template, values, ..
            } => {
                let compiled = &module.templates[template as usize];
                let values = &matches.values[values as usize..][..compiled.width];
                for (slot, kind) in compiled.slots.iter().enumerate() {
                    if *kind == SlotKind::Text {
                        mark(values[compiled.nodes + slot]);
                    }
                }
            }
        }
    }
    // A string no known operand references is kept, to stay conservative.
    let mut referenced = vec![false; strings.len()];
    for record in records {
        for (is_string, word) in string_operands(record)
            .into_iter()
            .zip([record.a, record.b, record.c])
        {
            if is_string && let Some(slot) = referenced.get_mut(word as usize) {
                *slot = true;
            }
        }
    }
    for (keep, referenced) in keep.iter_mut().zip(&referenced) {
        *keep |= !referenced;
    }
    let mut renumber = vec![u32::MAX; strings.len()];
    let mut next = 0u32;
    for (index, keep) in keep.iter().enumerate() {
        if *keep {
            renumber[index] = next;
            next += 1;
        }
    }
    let map = |word: u32| renumber.get(word as usize).copied().unwrap_or(word);

    let mut body = Vec::new();
    for segment in &matches.segments {
        match *segment {
            Segment::Raw { start, len } => {
                // Split long runs so the count fits its 24 bits.
                let mut start = start as usize;
                let end = start + len as usize;
                while start < end {
                    let n = (end - start).min(MAX_RUN as usize);
                    body.extend(((RAW << 24) | n as u32).to_le_bytes());
                    for record in &records[start..start + n] {
                        let strings = string_operands(record);
                        let mut words = [record.a, record.b, record.c];
                        for (word, is_string) in words.iter_mut().zip(strings) {
                            if is_string {
                                *word = map(*word);
                            }
                        }
                        let [a, b, c] = words;
                        body.extend(
                            Record {
                                op: record.op,
                                flags: record.flags,
                                a,
                                b,
                                c,
                            }
                            .encode(),
                        );
                    }
                    start += n;
                }
            }
            Segment::Instance {
                template, values, ..
            } => {
                let compiled = &module.templates[template as usize];
                body.extend(((INSTANCE << 24) | template).to_le_bytes());
                let values = &matches.values[values as usize..][..compiled.width];
                for (index, value) in values.iter().enumerate() {
                    let is_text = index >= compiled.nodes
                        && compiled.slots[index - compiled.nodes] == SlotKind::Text;
                    let value = if is_text { map(*value) } else { *value };
                    body.extend(value.to_le_bytes());
                }
            }
        }
    }

    let mut units = Vec::new();
    let mut offsets = vec![0u32];
    let mut refs: Vec<(u32, u32)> = Vec::new();
    let mut pooled = pooled.iter().peekable();
    for (index, keep) in keep.iter().enumerate() {
        while pooled.next_if(|(at, _)| (*at as usize) < index).is_some() {}
        let pool = pooled
            .next_if(|(at, _)| *at as usize == index)
            .map(|(_, si)| *si);
        if *keep {
            match pool {
                Some(si) => refs.push((renumber[index], si)),
                None => {
                    let text = strings.get(index as u32).expect("in range");
                    units.extend(text.le_units().iter().copied());
                }
            }
            offsets.push(units.len() as u32);
        }
    }
    let mut out = Vec::with_capacity(
        COMPACT_HEADER_SIZE + body.len() + 4 * offsets.len() + 2 * units.len() + 8 * refs.len(),
    );
    for word in [
        COMPACT_MAGIC,
        COMPACT_VERSION,
        body.len() as u32,
        offsets.len() as u32 - 1,
        units.len() as u32,
        refs.len() as u32,
    ] {
        out.extend(word.to_le_bytes());
    }
    out.extend(body);
    out.extend(offsets.iter().flat_map(|o| o.to_le_bytes()));
    out.extend(units.into_iter().flatten());
    for (index, si) in refs {
        out.extend(index.to_le_bytes());
        out.extend(si.to_le_bytes());
    }
    out
}

/// Expands a compact batch into an ordinary version 1 batch. `binding` must
/// have seen every earlier batch; it learns this batch's atoms as it goes.
pub fn expand_to_batch(
    module: &CompiledModule,
    binding: &mut AtomBinding,
    bytes: &[u8],
) -> Result<Vec<u8>, CompactError> {
    let mut out = Vec::new();
    let mut segments = Matches::default();
    expand(module, binding, bytes, &mut out, &mut segments)?;
    Ok(out)
}

/// [`expand_to_batch`] with a document plan's binding, for the decoder.
pub(crate) fn expand_into(
    plan: &mut super::DocumentPlan,
    bytes: &[u8],
    out: &mut Vec<u8>,
    segments: &mut Matches,
) -> Result<(), CompactError> {
    let module = std::sync::Arc::clone(plan.plan().module());
    let result = expand(&module, &mut plan.binding, bytes, out, segments);
    plan.binding_changed();
    result
}

/// The shared expansion. Writes the batch into `out` and the segments, in
/// record indices of the expanded batch, into `segments`.
fn expand(
    module: &CompiledModule,
    binding: &mut AtomBinding,
    bytes: &[u8],
    out: &mut Vec<u8>,
    segments: &mut Matches,
) -> Result<(), CompactError> {
    out.clear();
    segments.clear();
    let (header, rest) = bytes
        .split_first_chunk::<COMPACT_HEADER_SIZE>()
        .ok_or(CompactError::Header)?;
    let word = |i: usize| u32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().expect("four"));
    if word(0) != COMPACT_MAGIC || word(1) != COMPACT_VERSION {
        return Err(CompactError::Header);
    }
    let body_len = word(2) as usize;
    let (body, rest) = rest
        .split_at_checked(body_len)
        .ok_or(CompactError::Truncated)?;
    let count = word(3);
    let pooled_count = word(5) as usize;
    let table_len = (count as usize + 1)
        .checked_mul(4)
        .and_then(|n| n.checked_add(word(4) as usize * 2))
        .ok_or(CompactError::Strings)?;
    let (string_bytes, pooled_bytes) = rest
        .split_at_checked(table_len)
        .ok_or(CompactError::Truncated)?;
    if pooled_bytes.len() != pooled_count.checked_mul(8).ok_or(CompactError::Strings)? {
        return Err(CompactError::Truncated);
    }
    let strings =
        StringTable::new(string_bytes, count, word(4)).map_err(|_| CompactError::Strings)?;
    let module_strings = &module.module().module().strings;
    // Pooled entries: strictly ascending, in range, with no inline text.
    let mut pooled: Vec<(u32, u32)> = Vec::with_capacity(pooled_count);
    for pair in pooled_bytes.as_chunks::<8>().0 {
        let index = u32::from_le_bytes(pair[..4].try_into().expect("four"));
        let si = u32::from_le_bytes(pair[4..].try_into().expect("four"));
        let ordered = pooled.last().is_none_or(|(last, _)| *last < index);
        let empty = strings
            .get(index)
            .is_some_and(|text| text.le_units().is_empty());
        if !ordered || !empty || si as usize >= module_strings.len() {
            return Err(CompactError::Pooled(index));
        }
        pooled.push((index, si));
    }

    let max_records = MAX_RECORD_BYTES / RECORD_SIZE;
    out.resize(BATCH_HEADER_SIZE, 0);
    let mut records = 0usize;
    // Module constants this batch uses, in first-use order, and the batch
    // string index each one gets.
    let mut constants: Vec<u32> = Vec::new();
    let mut constant_index: std::collections::HashMap<u32, u32> = Default::default();
    let (words, tail) = body.as_chunks::<4>();
    if !tail.is_empty() {
        return Err(CompactError::Truncated);
    }
    let check = |index: u32| {
        if (index as usize) < strings.len() {
            Ok(())
        } else {
            Err(CompactError::StringIndex(index))
        }
    };
    // Atom texts come from the expanded string table, pooled ones included.
    let text_of = |index: u32| -> Option<Vec<u16>> {
        match pooled.binary_search_by_key(&index, |(at, _)| *at) {
            Ok(at) => Some(module_strings[pooled[at].1 as usize].clone()),
            Err(_) => strings.get(index).map(|text| text.units().collect()),
        }
    };
    let mut values: Vec<u32> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let head = u32::from_le_bytes(words[at]);
        at += 1;
        let (kind, n) = (head >> 24, head & MAX_RUN);
        match kind {
            RAW if n > 0 => {
                let need = n as usize * 4;
                let raw = words.get(at..at + need).ok_or(CompactError::Truncated)?;
                at += need;
                if records + n as usize > max_records {
                    return Err(CompactError::TooManyRecords);
                }
                segments.segments.push(Segment::Raw {
                    start: records as u32,
                    len: n,
                });
                for chunk in raw.as_flattened().as_chunks::<RECORD_SIZE>().0 {
                    let record =
                        Record::decode(chunk, 0).map_err(|_| CompactError::Segment(head))?;
                    for (is_string, word) in string_operands(&record)
                        .into_iter()
                        .zip([record.a, record.b, record.c])
                    {
                        if is_string {
                            check(word)?;
                        }
                    }
                    if record.op == Opcode::DefineAtom
                        && let Some(text) = text_of(record.b)
                    {
                        binding.observe_atom(record.a, record.c, &text);
                    }
                    out.extend_from_slice(chunk);
                    records += 1;
                }
            }
            INSTANCE => {
                let compiled = module
                    .templates
                    .get(n as usize)
                    .ok_or(CompactError::Template(n))?;
                let raw = words
                    .get(at..at + compiled.width)
                    .ok_or(CompactError::Truncated)?;
                at += compiled.width;
                if records + compiled.ops.len() > max_records {
                    return Err(CompactError::TooManyRecords);
                }
                values.clear();
                values.extend(raw.iter().map(|w| u32::from_le_bytes(*w)));
                for (slot, kind) in compiled.slots.iter().enumerate() {
                    if *kind == SlotKind::Text {
                        check(values[compiled.nodes + slot])?;
                    }
                }
                segments.segments.push(Segment::Instance {
                    template: n,
                    start: records as u32,
                    values: segments.values.len() as u32,
                });
                segments.values.extend_from_slice(&values);
                segments.instances += 1;
                segments.matched_records += compiled.ops.len();
                let nodes = compiled.nodes;
                for op in &compiled.ops {
                    let mut operands = [0u32; 3];
                    for (operand, arg) in operands.iter_mut().zip(op.args) {
                        use super::matcher::Arg;
                        *operand = match arg {
                            Arg::Zero => 0,
                            Arg::Define(l) | Arg::Local(l) => values[usize::from(l)],
                            Arg::NodeSlot(s) | Arg::TextSlot(s) => values[nodes + usize::from(s)],
                            Arg::Text(si) => {
                                let next = count + constants.len() as u32;
                                *constant_index.entry(si).or_insert_with(|| {
                                    constants.push(si);
                                    next
                                })
                            }
                            Arg::Atom(key) => binding
                                .id(key)
                                .ok_or(CompactError::Expand(super::ExpandError::Unbound(key)))?,
                        };
                    }
                    out.extend(
                        Record {
                            op: op.op,
                            flags: op.flags,
                            a: operands[0],
                            b: operands[1],
                            c: operands[2],
                        }
                        .encode(),
                    );
                    records += 1;
                }
            }
            _ => return Err(CompactError::Segment(head)),
        }
    }

    let record_bytes = records * RECORD_SIZE;
    let total = count as usize + constants.len();
    let mut units = 0usize;
    let mut offsets = Vec::with_capacity(total + 1);
    offsets.push(0u32);
    let mut pool = pooled.iter().peekable();
    let mut table: Vec<&[u16]> = Vec::new();
    let mut inline: Vec<&[[u8; 2]]> = Vec::new();
    for index in 0..count {
        if let Some((_, si)) = pool.next_if(|(at, _)| *at == index) {
            let text = &module_strings[*si as usize];
            units += text.len();
            table.push(text);
            inline.push(&[]);
        } else {
            let text = strings.get(index).expect("in range").le_units();
            units += text.len();
            table.push(&[]);
            inline.push(text);
        }
        offsets.push(units as u32);
    }
    for si in &constants {
        let text = &module_strings[*si as usize];
        units += text.len();
        table.push(text);
        inline.push(&[]);
        offsets.push(units as u32);
    }
    let header = BatchHeader {
        record_bytes: record_bytes as u32,
        string_count: total as u32,
        string_code_units: units as u32,
        version: BATCH_VERSION,
    };
    out[..BATCH_HEADER_SIZE].copy_from_slice(&header.encode());
    out.reserve(offsets.len() * 4 + units * 2);
    out.extend(offsets.iter().flat_map(|o| o.to_le_bytes()));
    for (module_text, inline_text) in table.iter().zip(&inline) {
        out.extend(module_text.iter().flat_map(|u| u.to_le_bytes()));
        out.extend(inline_text.iter().flatten());
    }
    Ok(())
}

/// Ordinary records the opcode list allows in a template.
pub fn template_opcode(op: Opcode) -> bool {
    oxreact_types::uiir::OpKind::from_opcode(op).is_some()
}
