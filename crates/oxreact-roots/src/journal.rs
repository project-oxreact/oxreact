// SPDX-License-Identifier: MIT
//! Version 1 journal output for a compiled root. Unlike
//! `oxreact_journal::BatchWriter`, it continues an existing document's atom
//! table and node id space, so its batches follow the host's own.

use std::collections::HashMap;

use oxreact_types::NodeId;
use oxreact_types::journal::{
    AtomKind, BATCH_HEADER_SIZE, BATCH_VERSION, BatchHeader, MAX_RECORD_BYTES, Opcode, RECORD_SIZE,
    Record,
};

pub const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

/// What the host already sent for this document.
#[derive(Clone, Debug, Default)]
pub struct HostSeed {
    /// Atoms the decoder already knows, by id.
    pub atoms: Vec<(u32, AtomKind, String)>,
    pub highest_atom: u32,
    /// The first slot of the range this root may allocate. The host keeps
    /// its own allocations below it.
    pub first_slot: u32,
    /// One past the last slot of that range.
    pub end_slot: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum Operand<'a> {
    Word(u32),
    Str(&'a str),
}

impl From<u32> for Operand<'_> {
    fn from(w: u32) -> Self {
        Operand::Word(w)
    }
}

impl<'a> From<&'a str> for Operand<'a> {
    fn from(s: &'a str) -> Self {
        Operand::Str(s)
    }
}

#[derive(Debug)]
pub struct JournalOut {
    atoms: HashMap<(u32, String), u32>,
    highest_atom: u32,
    records: Vec<[u8; RECORD_SIZE]>,
    offsets: Vec<u32>,
    units: Vec<u16>,
    batches: Vec<Vec<u8>>,
    pub records_written: u64,
}

impl JournalOut {
    pub fn new(seed: &HostSeed) -> Self {
        let atoms = seed
            .atoms
            .iter()
            .map(|(id, kind, text)| ((*kind as u32, text.clone()), *id))
            .collect();
        Self {
            atoms,
            highest_atom: seed.highest_atom,
            records: Vec::new(),
            offsets: Vec::new(),
            units: Vec::new(),
            batches: Vec::new(),
            records_written: 0,
        }
    }

    pub fn intern(&mut self, kind: AtomKind, text: &str) -> u32 {
        if let Some(id) = self.atoms.get(&(kind as u32, text.to_string())) {
            return *id;
        }
        let id = self.highest_atom + 1;
        self.record(Opcode::DefineAtom, 0, id, text, kind as u32);
        self.highest_atom = id;
        self.atoms.insert((kind as u32, text.to_string()), id);
        id
    }

    pub fn record<'b, 'c>(
        &mut self,
        op: Opcode,
        flags: u8,
        a: u32,
        b: impl Into<Operand<'b>>,
        c: impl Into<Operand<'c>>,
    ) {
        if self.records.len() == MAX_RECORD_BYTES / RECORD_SIZE {
            self.end_batch();
        }
        let b = self.operand(b.into());
        let c = self.operand(c.into());
        self.records.push(Record { op, flags, a, b, c }.encode());
        self.records_written += 1;
    }

    fn operand(&mut self, o: Operand<'_>) -> u32 {
        match o {
            Operand::Word(w) => w,
            Operand::Str(s) => {
                self.units.extend(s.encode_utf16());
                let index = self.offsets.len() as u32;
                self.offsets.push(self.units.len() as u32);
                index
            }
        }
    }

    pub fn end_batch(&mut self) {
        if self.records.is_empty() {
            return;
        }
        let record_bytes = self.records.len() * RECORD_SIZE;
        let header = BatchHeader {
            record_bytes: record_bytes as u32,
            string_count: self.offsets.len() as u32,
            string_code_units: self.units.len() as u32,
            version: BATCH_VERSION,
        };
        let mut bytes = Vec::with_capacity(
            BATCH_HEADER_SIZE + record_bytes + (self.offsets.len() + 1) * 4 + self.units.len() * 2,
        );
        bytes.extend(header.encode());
        bytes.extend(self.records.drain(..).flatten());
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(self.offsets.drain(..).flat_map(u32::to_le_bytes));
        bytes.extend(self.units.drain(..).flat_map(u16::to_le_bytes));
        self.batches.push(bytes);
    }

    /// Ends the open batch and hands over everything written since the
    /// last call.
    pub fn take(&mut self) -> Vec<Vec<u8>> {
        self.end_batch();
        std::mem::take(&mut self.batches)
    }
}

/// Node ids in the root's reserved slot range. A released slot comes back
/// with the next generation once the host acknowledged the batch that
/// released it, as oxreact-dom's journal does.
#[derive(Debug)]
pub struct NodeIds {
    next: u32,
    end: u32,
    free: Vec<NodeId>,
    released: Vec<NodeId>,
    pub live: usize,
}

impl NodeIds {
    pub fn new(seed: &HostSeed) -> Self {
        Self {
            next: seed.first_slot.max(1),
            end: seed.end_slot.min(NodeId::MAX_SLOT + 1),
            free: Vec::new(),
            released: Vec::new(),
            live: 0,
        }
    }

    pub fn allocate(&mut self) -> Option<NodeId> {
        let id = if let Some(id) = self.free.pop() {
            id
        } else {
            if self.next >= self.end {
                return None;
            }
            self.next += 1;
            NodeId::new(self.next - 1, 0)?
        };
        self.live += 1;
        Some(id)
    }

    pub fn release(&mut self, id: NodeId) {
        self.live -= 1;
        self.released.push(id);
    }

    pub fn acknowledge(&mut self) {
        for id in self.released.drain(..) {
            // A slot whose generation is exhausted is never reused.
            if let Some(next) = id.generation().checked_add(1) {
                self.free
                    .push(NodeId::new(id.slot(), next).expect("slot was valid"));
            }
        }
    }
}
