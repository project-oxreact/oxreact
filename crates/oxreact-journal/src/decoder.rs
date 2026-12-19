// SPDX-License-Identifier: MIT

use std::collections::HashMap;
use std::fmt;

use oxreact_types::NodeId;
use oxreact_types::journal::DocumentSelection as Selection;
use oxreact_types::journal::{
    AtomKind, DecodeError, ElementState, FOCUS_BLUR, FOCUS_PREVENT_SCROLL, FontFaceAction,
    ListenerFlags, NO_STRING, NodeType, Opcode, RECORD_SIZE, Record, SELECTION_BACKWARD,
    STYLE_IMPORTANT,
};

use crate::batch::{Batch, BatchError, StringTable};

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordError {
    Decode(DecodeError),
    Flags(u8),
    Operand(&'static str),
    StringIndex(u32),
    Atom(u32),
    Node(NodeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalError {
    DocumentId(NodeId),
    Batch(BatchError),
    Record { index: usize, error: RecordError },
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DocumentId(id) => write!(f, "invalid document id {}", id.raw()),
            Self::Batch(error) => write!(f, "invalid journal batch: {error:?}"),
            Self::Record { index, error } => write!(f, "invalid journal record {index}: {error:?}"),
        }
    }
}

impl std::error::Error for JournalError {}

#[derive(Debug)]
pub struct Atom {
    pub kind: AtomKind,
    pub text: Box<[u16]>,
}

#[derive(Clone, Copy, Debug)]
enum Slot {
    Live { generation: u8, template: bool },
    Released(u8),
}

#[derive(Debug, Default)]
struct State {
    atoms: HashMap<u32, Atom>,
    highest_atom: u32,
    slots: HashMap<u32, Slot>,
}

/// One decoder per document. Atom definitions and generations survive flushes.
#[derive(Debug)]
pub struct BatchDecoder {
    document: NodeId,
    state: State,
    /// UIIR planned validation, installed only by an explicit opt-in.
    #[cfg(feature = "uiir")]
    plan: Option<Box<crate::uiir::DocumentPlan>>,
}

impl BatchDecoder {
    /// Seeds the document node from document.bin's header. Pass NONE for a
    /// stream with no preexisting document node.
    pub fn new(document: NodeId) -> Result<Self, JournalError> {
        let mut state = State::default();
        if !document.is_none() {
            if document.slot() == 0 {
                return Err(JournalError::DocumentId(document));
            }
            state.slots.insert(
                document.slot(),
                Slot::Live {
                    generation: document.generation(),
                    template: false,
                },
            );
        }
        Ok(Self {
            document,
            state,
            #[cfg(feature = "uiir")]
            plan: None,
        })
    }

    /// Checks the complete wire batch before exposing any records. The mirror
    /// can then validate topology and resource dependencies and apply it.
    pub fn validate<'state, 'bytes>(
        &'state mut self,
        bytes: &'bytes [u8],
    ) -> Result<DecodedBatch<'state, 'bytes>, JournalError> {
        let batch = Batch::new(bytes).map_err(JournalError::Batch)?;
        // With a plan installed every batch takes the planned path while
        // matching runs or a capture must describe the batch. Once the cost
        // guard switched matching off, the plain loop below runs again.
        #[cfg(feature = "uiir")]
        if self.plan.as_ref().is_some_and(|plan| !plan.plain()) {
            return self.validate_planned(batch);
        }
        let mut changes = State {
            highest_atom: self.state.highest_atom,
            ..State::default()
        };
        for (index, bytes) in batch.records.iter().enumerate() {
            let result = Record::decode(bytes, index * RECORD_SIZE)
                .map_err(RecordError::Decode)
                .and_then(|record| self.validate_record(record, batch.strings, &mut changes));
            result.map_err(|error| JournalError::Record { index, error })?;
        }
        #[cfg(feature = "uiir")]
        if let Some(plan) = self.plan.as_deref_mut() {
            plan.passed_plainly(batch.records.len());
        }
        Ok(DecodedBatch {
            batch,
            decoder: self,
            changes,
        })
    }

    fn validate_record(
        &self,
        record: Record,
        strings: StringTable<'_>,
        changes: &mut State,
    ) -> Result<(), RecordError> {
        use Opcode::*;
        use RecordError::{Node, Operand};

        let Record { op, flags, a, b, c } = record;
        let flags_valid = match op {
            FontFace => FontFaceAction::from_raw(flags).is_some(),
            SetStyle => flags & !STYLE_IMPORTANT == 0,
            DocumentSelection => flags & !(Selection::CARET | Selection::UPSTREAM) == 0,
            SetSelection => flags & !SELECTION_BACKWARD == 0,
            _ => flags == 0,
        };
        if !flags_valid {
            return Err(RecordError::Flags(flags));
        }
        if matches!(
            op,
            CreateText
                | Remove
                | RemoveAttr
                | SetText
                | SetValue
                | SheetDelete
                | Focus
                | Release
                | Listeners
                | AttachShadow
                | AssignSlot
                | CreateSheet
                | AdoptSheet
        ) && c != 0
        {
            return Err(Operand("unused c"));
        }

        let string = |index| strings.get(index).ok_or(RecordError::StringIndex(index));
        let atom = |id, kinds: &[AtomKind]| {
            find_atom(changes, &self.state, id)
                .filter(|atom| kinds.contains(&atom.kind))
                .ok_or(RecordError::Atom(id))
        };
        let node = |raw| {
            let id = NodeId::from_raw(raw);
            match changes
                .slots
                .get(&id.slot())
                .or_else(|| self.state.slots.get(&id.slot()))
            {
                Some(Slot::Live {
                    generation,
                    template,
                }) if *generation == id.generation() => Ok((id, *template)),
                _ => Err(Node(id)),
            }
        };

        let mut template = false;
        match op {
            CreateElement => {
                let tag = atom(b, &[AtomKind::Tag])?;
                if c != 0 {
                    let namespace = atom(c, &[AtomKind::Namespace])?;
                    template = tag.text.iter().copied().eq("template".encode_utf16())
                        && namespace
                            .text
                            .iter()
                            .copied()
                            .eq(HTML_NAMESPACE.encode_utf16());
                }
            }
            CreateText => {
                string(b)?;
            }
            CreateNode => {
                let kind = NodeType::from_raw(b).ok_or(Operand("nodeType"))?;
                if kind.has_string() {
                    string(c)?;
                } else if kind == NodeType::DocumentFragment && c != NO_STRING {
                    let (_, is_template) = node(c)?;
                    if !is_template {
                        return Err(Operand(
                            "template fragment owner is not an HTML template element",
                        ));
                    }
                } else if c != NO_STRING {
                    return Err(Operand("missing NO_STRING sentinel"));
                }
            }
            DefineAtom => {
                let kind = AtomKind::from_raw(c).ok_or(Operand("atom kind"))?;
                let text = string(b)?;
                if a == 0 {
                    return Err(RecordError::Atom(a));
                }
                if let Some(defined) = find_atom(changes, &self.state, a) {
                    if kind != defined.kind || !text.units().eq(defined.text.iter().copied()) {
                        return Err(RecordError::Atom(a));
                    }
                } else {
                    if a <= changes.highest_atom {
                        return Err(RecordError::Atom(a));
                    }
                    if kind == AtomKind::QualifiedAttribute {
                        let mut units = text.units();
                        if !matches!(units.next(), Some(first) if first != 0)
                            || !units.any(|unit| unit == 0)
                            || !matches!(units.next(), Some(first) if first != 0)
                            || units.any(|unit| unit == 0)
                        {
                            return Err(Operand("qualified attribute name"));
                        }
                    }
                    changes.atoms.insert(
                        a,
                        Atom {
                            kind,
                            text: text.units().collect(),
                        },
                    );
                    changes.highest_atom = a;
                }
            }
            Insert | Remove => {
                node(a)?;
                node(b)?;
                if c != 0 {
                    node(c)?;
                }
            }
            SetAttr | RemoveAttr => {
                node(a)?;
                atom(b, &[AtomKind::Attribute, AtomKind::QualifiedAttribute])?;
                if op == SetAttr {
                    string(c)?;
                }
            }
            SetText | SetValue => {
                node(a)?;
                string(b)?;
            }
            SetSelection => {
                node(a)?;
                if b > c {
                    return Err(Operand("selection start exceeds end"));
                }
            }
            DocumentSelection => {
                let units = (c != NO_STRING)
                    .then(|| string(c))
                    .transpose()?
                    .map(|s| s.units());
                if let Some(selection) = Selection::decode(record, units).map_err(Operand)? {
                    node(a)?;
                    node(b)?;
                    if let Some(host) = selection.host {
                        node(host.raw())?;
                    }
                }
            }
            SetPreedit => {
                node(a)?;
                if c as usize > string(b)?.units().len() {
                    return Err(Operand("cursor exceeds preedit length"));
                }
            }
            SetStyle => {
                node(a)?;
                atom(b, &[AtomKind::CssProperty])?;
                string(c)?;
            }
            SetState => {
                node(a)?;
                ElementState::from_bits(b).ok_or(Operand("element state"))?;
                ElementState::from_bits(c).ok_or(Operand("element state mask"))?;
            }
            SheetInsert => {
                node(a)?;
                string(c)?;
            }
            SheetDelete => {
                node(a)?;
            }
            ScrollTo | CanvasSize => {
                node(a)?;
            }
            Focus => {
                node(a)?;
                if b & !(FOCUS_BLUR | FOCUS_PREVENT_SCROLL) != 0 {
                    return Err(Operand("focus flags"));
                }
            }
            Release => {
                let (id, _) = node(a)?;
                if b != 0 || id == self.document {
                    return Err(Operand("release"));
                }
                changes
                    .slots
                    .insert(id.slot(), Slot::Released(id.generation()));
            }
            CanvasSubmit => {
                node(a)?;
                // The engine checks the id and length against its staging store.
            }
            FontFace => {
                string(b)?;
                string(c)?;
            }
            Listeners => {
                if a != 0 {
                    node(a)?;
                }
                ListenerFlags::from_bits(b).ok_or(Operand("listener flags"))?;
            }
            AttachShadow => {
                node(b)?;
            }
            AssignSlot | AdoptSheet => {
                node(a)?;
                if b != 0 {
                    node(b)?;
                }
            }
            CreateSheet => {
                if b != NO_STRING {
                    string(b)?;
                }
            }
        }

        if matches!(
            op,
            CreateElement | CreateText | CreateNode | AttachShadow | CreateSheet
        ) {
            let id = NodeId::from_raw(a);
            // A release in this batch has not been acknowledged yet.
            if id.slot() == 0 || changes.slots.contains_key(&id.slot()) {
                return Err(Node(id));
            }
            let expected = match self.state.slots.get(&id.slot()) {
                None => Some(0),
                Some(Slot::Released(generation)) => generation.checked_add(1),
                Some(Slot::Live { .. }) => None,
            };
            if expected != Some(id.generation()) {
                return Err(Node(id));
            }
            changes.slots.insert(
                id.slot(),
                Slot::Live {
                    generation: id.generation(),
                    template,
                },
            );
        }
        Ok(())
    }
}

fn find_atom<'a>(changes: &'a State, state: &'a State, id: u32) -> Option<&'a Atom> {
    changes.atoms.get(&id).or_else(|| state.atoms.get(&id))
}

/// A validated view of the borrowed batch and its atom table. Dropping the
/// view leaves the decoder unchanged so a failed mirror application can retry.
#[derive(Debug)]
#[must_use = "apply the batch, then commit it to acknowledge the writes"]
pub struct DecodedBatch<'state, 'bytes> {
    batch: Batch<'bytes>,
    decoder: &'state mut BatchDecoder,
    changes: State,
}

impl<'bytes> DecodedBatch<'_, 'bytes> {
    /// The original validated record region, in wire order.
    pub fn record_bytes(&self) -> &'bytes [u8] {
        self.batch.records.as_flattened()
    }

    pub fn records(&self) -> impl ExactSizeIterator<Item = Record> + '_ {
        self.batch.records.iter().enumerate().map(|(index, bytes)| {
            Record::decode(bytes, index * RECORD_SIZE).expect("record was validated")
        })
    }

    pub fn strings(&self) -> StringTable<'bytes> {
        self.batch.strings
    }

    pub fn atom(&self, id: u32) -> Option<&Atom> {
        find_atom(&self.changes, &self.decoder.state, id)
    }

    /// The decoder's UIIR plan, whose capture describes this batch.
    #[cfg(feature = "uiir")]
    pub fn plan(&self) -> Option<&crate::uiir::DocumentPlan> {
        self.decoder.plan.as_deref()
    }

    /// Acknowledges the batch after a successful mirror application.
    pub fn commit(self) {
        #[cfg(feature = "uiir")]
        if let Some(plan) = self.decoder.plan.as_mut() {
            plan.commit();
        }
        let state = &mut self.decoder.state;
        state.atoms.extend(self.changes.atoms);
        state.highest_atom = self.changes.highest_atom;
        state.slots.extend(self.changes.slots);
    }
}

/// A decoder's acknowledged atoms and node slots; see
/// `BatchDecoder::snapshot`.
#[cfg(feature = "uiir")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderSnapshot {
    /// Id, raw atom kind and text.
    pub atoms: Vec<(u32, u32, Vec<u16>)>,
    pub highest_atom: u32,
    /// Slot, live, generation and whether it is an HTML template element.
    pub slots: Vec<(u32, bool, u8, bool)>,
}

/// UIIR planned validation (roadmap M6). Only a decoder with an installed
/// plan takes these paths; [`BatchDecoder::validate`] is otherwise unchanged.
#[cfg(feature = "uiir")]
impl BatchDecoder {
    /// Installs planned validation for this document. [`Self::validate`]
    /// then returns the same result as before, but checks each template
    /// instance it recognises with one proof instead of record by record.
    /// The plan learns this decoder's atoms the next time it validates.
    pub fn install_plan(&mut self, mut plan: crate::uiir::DocumentPlan) {
        plan.reset_binding();
        self.plan = Some(Box::new(plan));
    }

    pub fn plan(&self) -> Option<&crate::uiir::DocumentPlan> {
        self.plan.as_deref()
    }

    pub fn plan_mut(&mut self) -> Option<&mut crate::uiir::DocumentPlan> {
        self.plan.as_deref_mut()
    }

    pub fn take_plan(&mut self) -> Option<crate::uiir::DocumentPlan> {
        self.plan.take().map(|plan| *plan)
    }

    /// The acknowledged state, sorted, for differential tests: two decoders
    /// that accepted the same batches have equal snapshots.
    pub fn snapshot(&self) -> DecoderSnapshot {
        let mut atoms: Vec<_> = self
            .state
            .atoms
            .iter()
            .map(|(id, atom)| (*id, atom.kind as u32, atom.text.to_vec()))
            .collect();
        atoms.sort_unstable();
        let mut slots: Vec<_> = self
            .state
            .slots
            .iter()
            .map(|(slot, state)| match *state {
                Slot::Live {
                    generation,
                    template,
                } => (*slot, true, generation, template),
                Slot::Released(generation) => (*slot, false, generation, false),
            })
            .collect();
        slots.sort_unstable();
        DecoderSnapshot {
            atoms,
            highest_atom: self.state.highest_atom,
            slots,
        }
    }

    fn validate_planned<'state, 'bytes>(
        &'state mut self,
        batch: Batch<'bytes>,
    ) -> Result<DecodedBatch<'state, 'bytes>, JournalError> {
        let mut plan = self.plan.take().expect("validate checked the plan");
        let changes = self.planned_changes(&mut plan, &batch);
        self.plan = Some(plan);
        Ok(DecodedBatch {
            batch,
            decoder: self,
            changes: changes?,
        })
    }

    fn planned_changes(
        &self,
        plan: &mut crate::uiir::DocumentPlan,
        batch: &Batch<'_>,
    ) -> Result<State, JournalError> {
        plan.begin(self.atoms());
        let mut changes = State {
            highest_atom: self.state.highest_atom,
            ..State::default()
        };
        let records = batch.records;
        let strings = batch.strings;
        if !plan.matching(records.len()) {
            self.plain_run(records, 0, records.len(), strings, &mut changes)?;
            plan.raw(0, records.len());
            // A batch too short for any template still teaches its atoms.
            if plan.is_active() {
                for bytes in records {
                    if bytes[0] == Opcode::DefineAtom as u8 {
                        self.observe_defined(plan, bytes, &changes);
                    }
                }
            }
            plan.finish(records.len());
            return Ok(changes);
        }
        let mut index = 0;
        while index < records.len() {
            // Records that can neither start an instance nor define an atom
            // run through a copy of the plain loop.
            let end = plan.next_stop(records, index);
            if end > index {
                self.plain_run(records, index, end, strings, &mut changes)?;
                plan.raw(index, end - index);
                index = end;
                continue;
            }
            if plan.starts(&records[index])
                && let Some(len) = plan.try_at(records, index, strings, |locals, outside| {
                    self.prove(&mut changes, locals, outside)
                })
            {
                index += len;
                continue;
            }
            self.ordinary_record(plan, records, index, strings, &mut changes)?;
            plan.raw(index, 1);
            index += 1;
        }
        plan.finish(records.len());
        Ok(changes)
    }

    /// Validates one record with the same steps as [`Self::validate`]'s
    /// loop, then teaches the plan the atom a DEFINE_ATOM record defined or
    /// repeated: a repeat must have the same kind and text, so learning it
    /// again changes nothing.
    #[inline(always)]
    fn ordinary_record(
        &self,
        plan: &mut crate::uiir::DocumentPlan,
        records: &[[u8; RECORD_SIZE]],
        index: usize,
        strings: StringTable<'_>,
        changes: &mut State,
    ) -> Result<(), JournalError> {
        let bytes = &records[index];
        let result = Record::decode(bytes, index * RECORD_SIZE)
            .map_err(RecordError::Decode)
            .and_then(|record| self.validate_record(record, strings, changes));
        result.map_err(|error| JournalError::Record { index, error })?;
        if bytes[0] == Opcode::DefineAtom as u8 {
            self.observe_defined(plan, bytes, changes);
        }
        Ok(())
    }

    /// Records `start..end`, validated exactly as [`Self::validate`]'s
    /// loop does.
    #[inline(always)]
    fn plain_run(
        &self,
        records: &[[u8; RECORD_SIZE]],
        start: usize,
        end: usize,
        strings: StringTable<'_>,
        changes: &mut State,
    ) -> Result<(), JournalError> {
        for (index, bytes) in records.iter().enumerate().take(end).skip(start) {
            let result = Record::decode(bytes, index * RECORD_SIZE)
                .map_err(RecordError::Decode)
                .and_then(|record| self.validate_record(record, strings, changes));
            result.map_err(|error| JournalError::Record { index, error })?;
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn observe_defined(
        &self,
        plan: &mut crate::uiir::DocumentPlan,
        bytes: &[u8; RECORD_SIZE],
        changes: &State,
    ) {
        let id = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if let Some(atom) = find_atom(changes, &self.state, id) {
            plan.observe_atom(id, atom.kind, &atom.text);
        }
    }

    /// Validates one record as plain validation does. Returns the id of an
    /// atom it newly defined.
    fn planned_record(
        &self,
        bytes: &[u8; RECORD_SIZE],
        index: usize,
        strings: StringTable<'_>,
        changes: &mut State,
    ) -> Result<Option<u32>, JournalError> {
        let record =
            Record::decode(bytes, index * RECORD_SIZE).map_err(|error| JournalError::Record {
                index,
                error: RecordError::Decode(error),
            })?;
        let fresh =
            record.op == Opcode::DefineAtom && find_atom(changes, &self.state, record.a).is_none();
        self.validate_record(record, strings, changes)
            .map_err(|error| JournalError::Record { index, error })?;
        Ok(fresh.then_some(record.a))
    }

    fn atoms(&self) -> impl Iterator<Item = (u32, AtomKind, &[u16])> {
        self.state
            .atoms
            .iter()
            .map(|(id, atom)| (*id, atom.kind, &*atom.text))
    }

    /// The per-instance proof. The structural match already showed that
    /// every record is a template op with the template's flags, zero words,
    /// constants and bound atoms, so plain validation would accept the
    /// records if every outside node is live now and every local is a fresh
    /// node id. Records each local as created, exactly as plain validation
    /// would, or changes nothing and returns false.
    ///
    /// Outside nodes are checked before the locals are created. A local
    /// cannot reuse an outside node's slot: the outside node is live, so the
    /// creation fails, as plain validation would fail at one of the two
    /// records in either order.
    fn prove(&self, changes: &mut State, locals: &[(u32, bool)], outside: &[u32]) -> bool {
        use std::collections::hash_map::Entry;
        for &raw in outside {
            let id = NodeId::from_raw(raw);
            match changes
                .slots
                .get(&id.slot())
                .or_else(|| self.state.slots.get(&id.slot()))
            {
                Some(Slot::Live { generation, .. }) if *generation == id.generation() => {}
                _ => return false,
            }
        }
        for (done, &(raw, template)) in locals.iter().enumerate() {
            let id = NodeId::from_raw(raw);
            let created = id.slot() != 0
                && match changes.slots.entry(id.slot()) {
                    Entry::Occupied(_) => false,
                    Entry::Vacant(entry) => {
                        let expected = match self.state.slots.get(&id.slot()) {
                            None => Some(0),
                            Some(Slot::Released(generation)) => generation.checked_add(1),
                            Some(Slot::Live { .. }) => None,
                        };
                        expected == Some(id.generation()) && {
                            entry.insert(Slot::Live {
                                generation: id.generation(),
                                template,
                            });
                            true
                        }
                    }
                };
            if !created {
                for &(raw, _) in &locals[..done] {
                    changes.slots.remove(&NodeId::from_raw(raw).slot());
                }
                return false;
            }
        }
        true
    }

    /// Receives a compact batch (see [`crate::uiir::encode_compact`]):
    /// instantiates its templates into an ordinary version 1 batch in `out`
    /// and validates it. Instances are checked with the per-instance proof;
    /// raw runs, and any instance whose proof fails, record by record. The
    /// result equals [`crate::uiir::expand_to_batch`] followed by
    /// [`Self::validate`]. Needs an installed plan for the module the
    /// sender used.
    pub fn validate_compact<'state, 'bytes>(
        &'state mut self,
        compact: &[u8],
        out: &'bytes mut Vec<u8>,
    ) -> Result<DecodedBatch<'state, 'bytes>, crate::uiir::CompactBatchError> {
        let Some(mut plan) = self.plan.take() else {
            return Err(crate::uiir::CompactBatchError::NoPlan);
        };
        let result = self.compact_changes(&mut plan, compact, out);
        self.plan = Some(plan);
        let (batch, changes) = result?;
        Ok(DecodedBatch {
            batch,
            decoder: self,
            changes,
        })
    }

    fn compact_changes<'bytes>(
        &self,
        plan: &mut crate::uiir::DocumentPlan,
        compact: &[u8],
        out: &'bytes mut Vec<u8>,
    ) -> Result<(Batch<'bytes>, State), crate::uiir::CompactBatchError> {
        use crate::uiir::{CompactBatchError, Segment};
        plan.begin(self.atoms());
        let mut segments = plan.take_matches();
        let expanded = crate::uiir::expand_into(plan, compact, out, &mut segments);
        let result = expanded.map_err(CompactBatchError::Compact).and_then(|()| {
            let out: &'bytes Vec<u8> = out;
            let batch = Batch::new(out)
                .map_err(|error| CompactBatchError::Journal(JournalError::Batch(error)))?;
            let mut changes = State {
                highest_atom: self.state.highest_atom,
                ..State::default()
            };
            let records = batch.records;
            let strings = batch.strings;
            let plain = |range: std::ops::Range<usize>, changes: &mut State| {
                range.into_iter().try_for_each(|index| {
                    self.planned_record(&records[index], index, strings, changes)
                        .map(|_| ())
                        .map_err(CompactBatchError::Journal)
                })
            };
            for segment in &segments.segments {
                match *segment {
                    Segment::Raw { start, len } => {
                        plain(start as usize..(start + len) as usize, &mut changes)?;
                    }
                    Segment::Instance {
                        template,
                        start,
                        values,
                    } => {
                        let template = template as usize;
                        let (width, len) = plan.template_shape(template);
                        let values = &segments.values[values as usize..][..width];
                        let (locals, outside) = plan.instance_nodes(template, values);
                        let proved = self.prove(&mut changes, locals, outside);
                        plan.note_instance(template, len, proved);
                        if !proved {
                            plain(start as usize..start as usize + len, &mut changes)?;
                        }
                    }
                }
            }
            plan.finish(records.len());
            Ok((batch, changes))
        });
        plan.put_matches(segments);
        result
    }
}
