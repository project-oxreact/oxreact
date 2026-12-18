// SPDX-License-Identifier: MIT
//! The shadow transport: a batch whose matched runs are replaced by a
//! template index and the instance's live ids and operands.
//!
//! This encoding exists only to measure what template matching would save
//! and to prove that expansion restores the original records. The runtime
//! never sends it to the mirror.
//!
//! ```text
//! header   magic u32 "OXUC", version u32, segment bytes u32,
//!          string count u32, string code units u32
//! segment  u32 word: kind (bits 24-31) and n (bits 0-23)
//!          kind 1, raw: n ordinary 16-byte records
//!          kind 2, instance: template index n, then the template's values
//! strings  the journal's offsets and UTF-16LE units, without the strings
//!          that only template constants used
//! ```

use oxreact_types::journal::{
    BATCH_HEADER_SIZE, BATCH_VERSION, BatchHeader, MAX_RECORD_BYTES, Opcode, RECORD_SIZE, Record,
};

use super::matcher::string_operands;
use super::matcher::{AtomBinding, CompiledModule, Expanded, Matches, Segment, Word, expand};
use crate::StringTable;

pub const COMPACT_MAGIC: u32 = u32::from_le_bytes(*b"OXUC");
pub const COMPACT_VERSION: u32 = 1;
pub const COMPACT_HEADER_SIZE: usize = 20;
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
    Expand(super::ExpandError),
}

/// Encodes `matches` over the original batch. Strings that only matched
/// constant operands are left out and the rest renumbered.
pub fn encode(
    module: &CompiledModule,
    records: &[Record],
    strings: StringTable<'_>,
    matches: &Matches,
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
                    if *kind == oxreact_types::uiir::SlotKind::Text {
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
                        let [a, b, c] = [record.a, record.b, record.c]
                            .into_iter()
                            .zip(strings)
                            .map(|(word, s)| if s { map(word) } else { word })
                            .collect::<Vec<_>>()
                            .try_into()
                            .expect("three operands");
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
                        && compiled.slots[index - compiled.nodes]
                            == oxreact_types::uiir::SlotKind::Text;
                    let value = if is_text { map(*value) } else { *value };
                    body.extend(value.to_le_bytes());
                }
            }
        }
    }

    let mut out = Vec::with_capacity(COMPACT_HEADER_SIZE + body.len() + 4 * strings.len());
    let mut units = Vec::new();
    let mut offsets = vec![0u32];
    for (index, keep) in keep.iter().enumerate() {
        if *keep {
            let text = strings.get(index as u32).expect("in range");
            units.extend(text.le_units().iter().copied());
            offsets.push(units.len() as u32);
        }
    }
    for word in [
        COMPACT_MAGIC,
        COMPACT_VERSION,
        body.len() as u32,
        offsets.len() as u32 - 1,
        units.len() as u32,
    ] {
        out.extend(word.to_le_bytes());
    }
    out.extend(body);
    out.extend(offsets.iter().flat_map(|o| o.to_le_bytes()));
    out.extend(units.into_iter().flatten());
    out
}

/// Expands a compact batch into an ordinary version 1 batch. Constant
/// strings are appended to the string table. `binding` must have seen every
/// earlier batch; it learns this batch's atoms as it goes.
pub fn expand_to_batch(
    module: &CompiledModule,
    binding: &mut AtomBinding,
    bytes: &[u8],
) -> Result<Vec<u8>, CompactError> {
    let (header, rest) = bytes
        .split_first_chunk::<COMPACT_HEADER_SIZE>()
        .ok_or(CompactError::Header)?;
    let word = |i: usize| u32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().expect("four"));
    if word(0) != COMPACT_MAGIC || word(1) != COMPACT_VERSION {
        return Err(CompactError::Header);
    }
    let body_len = word(2) as usize;
    let (body, string_bytes) = rest
        .split_at_checked(body_len)
        .ok_or(CompactError::Truncated)?;
    let strings =
        StringTable::new(string_bytes, word(3), word(4)).map_err(|_| CompactError::Strings)?;

    let max_records = MAX_RECORD_BYTES / RECORD_SIZE;
    let mut records: Vec<Record> = Vec::new();
    let mut constants: Vec<u32> = Vec::new();
    let mut expanded: Vec<Expanded> = Vec::new();
    let (words, tail) = body.as_chunks::<4>();
    if !tail.is_empty() {
        return Err(CompactError::Truncated);
    }
    let mut at = 0;
    let check = |index: u32| {
        if (index as usize) < strings.len() {
            Ok(())
        } else {
            Err(CompactError::StringIndex(index))
        }
    };
    while at < words.len() {
        let head = u32::from_le_bytes(words[at]);
        at += 1;
        let (kind, n) = (head >> 24, head & MAX_RUN);
        match kind {
            RAW if n > 0 => {
                let need = n as usize * 4;
                let raw = words.get(at..at + need).ok_or(CompactError::Truncated)?;
                at += need;
                if records.len() + n as usize > max_records {
                    return Err(CompactError::TooManyRecords);
                }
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
                    binding.observe(&record, strings);
                    records.push(record);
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
                if records.len() + compiled.ops.len() > max_records {
                    return Err(CompactError::TooManyRecords);
                }
                let values: Vec<u32> = raw.iter().map(|w| u32::from_le_bytes(*w)).collect();
                for (slot, kind) in compiled.slots.iter().enumerate() {
                    if *kind == oxreact_types::uiir::SlotKind::Text {
                        check(values[compiled.nodes + slot])?;
                    }
                }
                expanded.clear();
                expand(module, binding, n as usize, &values, &mut expanded)
                    .map_err(CompactError::Expand)?;
                for e in &expanded {
                    let mut operands = [0u32; 3];
                    for (operand, word) in operands.iter_mut().zip(e.words) {
                        *operand = match word {
                            Word::Value(value) => value,
                            Word::Text(si) => {
                                constants.push(si);
                                strings.len() as u32 + constants.len() as u32 - 1
                            }
                        };
                    }
                    records.push(Record {
                        op: e.op,
                        flags: e.flags,
                        a: operands[0],
                        b: operands[1],
                        c: operands[2],
                    });
                }
            }
            _ => return Err(CompactError::Segment(head)),
        }
    }

    let record_bytes = records.len() * RECORD_SIZE;
    let mut units: Vec<[u8; 2]> = Vec::new();
    let mut offsets = vec![0u32];
    for index in 0..strings.len() {
        units.extend_from_slice(strings.get(index as u32).expect("in range").le_units());
        offsets.push(units.len() as u32);
    }
    for si in &constants {
        units.extend(module.module().string(*si).iter().map(|u| u.to_le_bytes()));
        offsets.push(units.len() as u32);
    }
    let mut out =
        Vec::with_capacity(BATCH_HEADER_SIZE + record_bytes + offsets.len() * 4 + units.len() * 2);
    out.extend(
        BatchHeader {
            record_bytes: record_bytes as u32,
            string_count: offsets.len() as u32 - 1,
            string_code_units: units.len() as u32,
            version: BATCH_VERSION,
        }
        .encode(),
    );
    for record in &records {
        out.extend(record.encode());
    }
    out.extend(offsets.iter().flat_map(|o| o.to_le_bytes()));
    out.extend(units.into_iter().flatten());
    Ok(out)
}

/// Ordinary records the opcode list allows in a template.
pub fn template_opcode(op: Opcode) -> bool {
    oxreact_types::uiir::OpKind::from_opcode(op).is_some()
}
