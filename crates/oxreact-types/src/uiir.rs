// SPDX-License-Identifier: MIT
//! UIIR version 1: portable UI templates for React-owned roots (roadmap M6).
//!
//! A module holds a constant UTF-16 string pool and templates. A template is
//! an ordered list of journal operations that creates one detached subtree:
//! the nodes it creates are *locals*, and everything that changes from one
//! instance to the next (text, attribute values, outside parents) is a
//! *slot*. Atom operands (tag, attribute, CSS property and namespace names)
//! are carried as text, never as a document's atom id, so a template does not
//! depend on the order in which a document defined its atoms.
//!
//! The semantic layer is the only layer in version 1. Style, layout and paint
//! templates are future sections; a reader rejects any unknown section whose
//! required bit is set, and skips an optional one.
//!
//! # Wire format
//!
//! Everything is little-endian with explicit widths.
//!
//! ```text
//! header   magic "OXUIIR\0\x01" (8), version u16, required flags u16,
//!          optional flags u16, section count u16
//! section  kind u16, flags u16 (bit 0: required), byte length u32, payload
//! strings  (kind 1) count u32, then per string: unit count u32, UTF-16LE units
//! templates (kind 2) count u32, then per template:
//!          id u32, name u32 (string index or NO_NAME), required flags u16,
//!          node count u16, slot count u16, op count u16,
//!          slot kinds (one u8 each, padded with zeros to a multiple of 4),
//!          ops (16 bytes each): kind u8, flags u8, operand tags u16
//!          (a: bits 0-3, b: bits 4-7, c: bits 8-11, bits 12-15 zero),
//!          a u32, b u32, c u32
//! ```
//!
//! Decoding checks every count against the bytes that remain before it
//! allocates, so a hostile count cannot request more memory than the input
//! holds.

use std::collections::HashSet;
use std::fmt;

use crate::journal::{Opcode, STYLE_IMPORTANT};

pub const MAGIC: [u8; 8] = *b"OXUIIR\0\x01";
pub const VERSION: u16 = 1;
pub const HEADER_SIZE: usize = 16;
pub const SECTION_HEADER_SIZE: usize = 8;
pub const OP_SIZE: usize = 16;
pub const TEMPLATE_HEADER_SIZE: usize = 16;
/// A template has no display name.
pub const NO_NAME: u32 = u32::MAX;
/// Section flag: a reader that does not know this section must reject the module.
pub const SECTION_REQUIRED: u16 = 1 << 0;

pub const SECTION_STRINGS: u16 = 1;
pub const SECTION_TEMPLATES: u16 = 2;

/// Upper bounds a reader enforces before allocating.
pub mod limits {
    pub const MODULE_BYTES: usize = 16 << 20;
    pub const SECTIONS: usize = 16;
    pub const STRINGS: usize = 65_536;
    pub const STRING_UNITS: usize = 1 << 20;
    pub const TEMPLATES: usize = 4096;
    pub const NODES: usize = 1024;
    pub const SLOTS: usize = 256;
    pub const OPS: usize = 4096;
}

/// What an external slot carries at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SlotKind {
    /// A live node that the template did not create, such as an outside parent.
    Node = 1,
    /// A UTF-16 string from the batch's string table.
    Text = 2,
}

impl SlotKind {
    pub const fn from_raw(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Node),
            2 => Some(Self::Text),
            _ => None,
        }
    }
}

/// The journal operations a version 1 template may contain. Their values
/// are the journal opcodes, so a matcher compares them directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum OpKind {
    CreateElement = Opcode::CreateElement as u8,
    CreateText = Opcode::CreateText as u8,
    Insert = Opcode::Insert as u8,
    SetAttr = Opcode::SetAttr as u8,
    SetText = Opcode::SetText as u8,
    SetStyle = Opcode::SetStyle as u8,
}

impl OpKind {
    pub const fn from_raw(value: u8) -> Option<Self> {
        Some(match value {
            0x01 => Self::CreateElement,
            0x02 => Self::CreateText,
            0x03 => Self::Insert,
            0x05 => Self::SetAttr,
            0x07 => Self::SetText,
            0x08 => Self::SetStyle,
            _ => return None,
        })
    }

    pub const fn opcode(self) -> Opcode {
        match self {
            Self::CreateElement => Opcode::CreateElement,
            Self::CreateText => Opcode::CreateText,
            Self::Insert => Opcode::Insert,
            Self::SetAttr => Opcode::SetAttr,
            Self::SetText => Opcode::SetText,
            Self::SetStyle => Opcode::SetStyle,
        }
    }

    pub fn from_opcode(op: Opcode) -> Option<Self> {
        Self::from_raw(op as u8)
    }

    /// Whether this op creates the local named by operand `a`.
    pub const fn defines_local(self) -> bool {
        matches!(self, Self::CreateElement | Self::CreateText)
    }
}

/// Which name table an [`Operand::Atom`] is looked up in. Mirrors
/// [`crate::journal::AtomKind`] for the kinds a template may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AtomRole {
    Tag,
    Namespace,
    Attribute,
    CssProperty,
}

impl AtomRole {
    pub const fn atom_kind(self) -> crate::journal::AtomKind {
        use crate::journal::AtomKind;
        match self {
            Self::Tag => AtomKind::Tag,
            Self::Namespace => AtomKind::Namespace,
            Self::Attribute => AtomKind::Attribute,
            Self::CssProperty => AtomKind::CssProperty,
        }
    }
}

/// One operand of a template op.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operand {
    /// The literal word zero.
    Zero,
    /// A node the template creates, by local index.
    Local(u16),
    /// An external value, by slot index.
    Slot(u16),
    /// Constant text, by string pool index.
    String(u32),
    /// An atom whose text is this string pool entry.
    Atom(u32),
}

impl Operand {
    const fn tag(self) -> u16 {
        match self {
            Self::Zero => 0,
            Self::Local(_) => 1,
            Self::Slot(_) => 2,
            Self::String(_) => 3,
            Self::Atom(_) => 4,
        }
    }

    const fn value(self) -> u32 {
        match self {
            Self::Zero => 0,
            Self::Local(v) | Self::Slot(v) => v as u32,
            Self::String(v) | Self::Atom(v) => v,
        }
    }

    fn from_parts(tag: u16, value: u32) -> Result<Self, &'static str> {
        let small = || u16::try_from(value).map_err(|_| "index exceeds u16");
        Ok(match tag {
            0 if value == 0 => Self::Zero,
            0 => return Err("zero operand carries a value"),
            1 => Self::Local(small()?),
            2 => Self::Slot(small()?),
            3 => Self::String(value),
            4 => Self::Atom(value),
            _ => return Err("unknown operand tag"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Op {
    pub kind: OpKind,
    pub flags: u8,
    pub a: Operand,
    pub b: Operand,
    pub c: Operand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    /// Non-zero and unique within the module.
    pub id: u32,
    /// A string pool index for diagnostics, or [`NO_NAME`].
    pub name: u32,
    pub required_flags: u16,
    pub nodes: u16,
    pub slots: Vec<SlotKind>,
    pub ops: Vec<Op>,
}

impl Template {
    /// The locals that no op inserts under another local, in definition order.
    pub fn roots(&self) -> Vec<u16> {
        let mut inserted = vec![false; usize::from(self.nodes)];
        for op in &self.ops {
            if let (OpKind::Insert, Operand::Local(_), Operand::Local(child)) =
                (op.kind, op.a, op.b)
            {
                inserted[usize::from(child)] = true;
            }
        }
        (0..self.nodes)
            .filter(|&local| !inserted[usize::from(local)])
            .collect()
    }

    /// Bytes this template's ops would take as ordinary journal records.
    pub fn record_bytes(&self) -> usize {
        self.ops.len() * crate::journal::RECORD_SIZE
    }
}

/// An unvalidated module. Build one in a producer, then call
/// [`Module::validate`] to get a [`ValidModule`] a consumer accepts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Module {
    pub required_flags: u16,
    pub optional_flags: u16,
    pub strings: Vec<Vec<u16>>,
    pub templates: Vec<Template>,
}

/// A module that passed every check in [`Module::validate`]. Only this type
/// is accepted by the journal matcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidModule(Module);

/// Where a template failed validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    pub template: usize,
    pub op: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiirError {
    /// The input ends before `needed` bytes at `offset`.
    Truncated {
        offset: usize,
        needed: usize,
    },
    Magic,
    Version(u16),
    /// Bits a version 1 reader does not understand were marked required.
    RequiredFlags(u16),
    UnknownRequiredSection(u16),
    DuplicateSection(u16),
    /// Bytes after the last section, or inside a section after its content.
    TrailingBytes {
        offset: usize,
    },
    /// A count or size exceeds [`limits`] or the bytes that remain.
    Limit(&'static str),
    /// A nonzero padding or reserved bit.
    Reserved {
        offset: usize,
    },
    TemplateId {
        template: usize,
        id: u32,
    },
    DuplicateTemplateId(u32),
    StringIndex {
        at: At,
        index: u32,
    },
    SlotKind {
        template: usize,
        slot: usize,
    },
    UnknownOp {
        at: At,
        kind: u8,
    },
    Operand {
        at: At,
        reason: &'static str,
    },
    Flags {
        at: At,
        flags: u8,
    },
    /// A local is used before the op that creates it, or never created.
    UndefinedLocal {
        at: At,
        local: u16,
    },
    RedefinedLocal {
        at: At,
        local: u16,
    },
    /// The insert would make a node its own ancestor.
    ParentCycle {
        at: At,
        local: u16,
    },
    /// A local is inserted under a parent more than once.
    InsertedTwice {
        at: At,
        local: u16,
    },
    /// A slot is never used, or used where its kind does not fit.
    Slot {
        at: At,
        slot: u16,
        reason: &'static str,
    },
    Empty {
        template: usize,
    },
}

impl fmt::Display for UiirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid UIIR module: {self:?}")
    }
}

impl std::error::Error for UiirError {}

/// The operand roles an op kind allows.
#[derive(Clone, Copy)]
enum Role {
    /// Must be zero.
    Zero,
    /// A local this op creates.
    Define,
    /// An element or text local of the given kind, or any local.
    Local(LocalKind),
    /// A local or a node slot.
    Node { or_zero: bool },
    /// Constant or slot text.
    Text,
    /// Constant atom text.
    Atom(AtomRole),
    /// Zero or a namespace atom.
    Namespace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalKind {
    Any,
    Element,
    Text,
}

fn roles(kind: OpKind) -> [Role; 3] {
    use Role::*;
    match kind {
        OpKind::CreateElement => [Define, Atom(AtomRole::Tag), Namespace],
        OpKind::CreateText => [Define, Text, Zero],
        OpKind::Insert => [
            Node { or_zero: false },
            Local(LocalKind::Any),
            Node { or_zero: true },
        ],
        OpKind::SetAttr => [Local(LocalKind::Element), Atom(AtomRole::Attribute), Text],
        OpKind::SetText => [Local(LocalKind::Text), Text, Zero],
        OpKind::SetStyle => [Local(LocalKind::Element), Atom(AtomRole::CssProperty), Text],
    }
}

impl Op {
    /// The atom role of operand `b` or `c`, when it names an atom.
    pub fn atom_roles(&self) -> [Option<AtomRole>; 3] {
        roles(self.kind).map(|role| match role {
            Role::Atom(role) => Some(role),
            Role::Namespace => Some(AtomRole::Namespace),
            _ => None,
        })
    }
}

impl Module {
    /// Checks every structural rule and returns the module a consumer accepts.
    pub fn validate(self) -> Result<ValidModule, UiirError> {
        if self.required_flags != 0 {
            return Err(UiirError::RequiredFlags(self.required_flags));
        }
        if self.strings.len() > limits::STRINGS {
            return Err(UiirError::Limit("string count"));
        }
        if self.strings.iter().map(Vec::len).sum::<usize>() > limits::STRING_UNITS {
            return Err(UiirError::Limit("string units"));
        }
        if self.templates.len() > limits::TEMPLATES {
            return Err(UiirError::Limit("template count"));
        }
        let mut ids = HashSet::with_capacity(self.templates.len());
        for (index, template) in self.templates.iter().enumerate() {
            if template.id == 0 {
                return Err(UiirError::TemplateId {
                    template: index,
                    id: 0,
                });
            }
            if !ids.insert(template.id) {
                return Err(UiirError::DuplicateTemplateId(template.id));
            }
            self.validate_template(index, template)?;
        }
        Ok(ValidModule(self))
    }

    fn validate_template(&self, index: usize, template: &Template) -> Result<(), UiirError> {
        let at = |op| At {
            template: index,
            op,
        };
        if template.required_flags != 0 {
            return Err(UiirError::RequiredFlags(template.required_flags));
        }
        if usize::from(template.nodes) > limits::NODES {
            return Err(UiirError::Limit("template nodes"));
        }
        if template.slots.len() > limits::SLOTS {
            return Err(UiirError::Limit("template slots"));
        }
        if template.ops.len() > limits::OPS {
            return Err(UiirError::Limit("template ops"));
        }
        if template.ops.is_empty() || template.nodes == 0 {
            return Err(UiirError::Empty { template: index });
        }
        if template.name != NO_NAME && template.name as usize >= self.strings.len() {
            return Err(UiirError::StringIndex {
                at: at(None),
                index: template.name,
            });
        }

        let nodes = usize::from(template.nodes);
        // Kind of each defined local; None until its creating op.
        let mut defined: Vec<Option<LocalKind>> = vec![None; nodes];
        let mut parent: Vec<Option<u16>> = vec![None; nodes];
        let mut inserted = vec![false; nodes];
        let mut slot_used = vec![false; template.slots.len()];

        for (op_index, op) in template.ops.iter().enumerate() {
            let at = at(Some(op_index));
            let flags_ok = match op.kind {
                OpKind::SetStyle => op.flags & !STYLE_IMPORTANT == 0,
                _ => op.flags == 0,
            };
            if !flags_ok {
                return Err(UiirError::Flags {
                    at,
                    flags: op.flags,
                });
            }
            let local = |local: u16| -> Result<LocalKind, UiirError> {
                defined
                    .get(usize::from(local))
                    .copied()
                    .flatten()
                    .ok_or(UiirError::UndefinedLocal { at, local })
            };
            let mut slot = |slot: u16, want: SlotKind| -> Result<(), UiirError> {
                let kind = template
                    .slots
                    .get(usize::from(slot))
                    .ok_or(UiirError::Slot {
                        at,
                        slot,
                        reason: "slot index out of range",
                    })?;
                if *kind != want {
                    return Err(UiirError::Slot {
                        at,
                        slot,
                        reason: "slot kind does not fit the operand",
                    });
                }
                slot_used[usize::from(slot)] = true;
                Ok(())
            };
            let string = |index: u32| -> Result<(), UiirError> {
                if (index as usize) < self.strings.len() {
                    Ok(())
                } else {
                    Err(UiirError::StringIndex { at, index })
                }
            };
            let bad = |reason| UiirError::Operand { at, reason };

            for (role, operand) in roles(op.kind).into_iter().zip([op.a, op.b, op.c]) {
                match (role, operand) {
                    (Role::Zero, Operand::Zero) => {}
                    (Role::Define, Operand::Local(l)) => {
                        if usize::from(l) >= nodes {
                            return Err(UiirError::UndefinedLocal { at, local: l });
                        }
                        // Checked after the other operands, which cannot name it.
                    }
                    (Role::Local(want), Operand::Local(l)) => {
                        let kind = local(l)?;
                        if want != LocalKind::Any && kind != want {
                            return Err(bad("local has the wrong node kind"));
                        }
                    }
                    (Role::Node { .. }, Operand::Local(l)) => {
                        if local(l)? != LocalKind::Element {
                            return Err(bad("only an element local can be a parent"));
                        }
                    }
                    (Role::Node { .. }, Operand::Slot(s)) => slot(s, SlotKind::Node)?,
                    (Role::Node { or_zero: true }, Operand::Zero) => {}
                    (Role::Text, Operand::String(i)) => string(i)?,
                    (Role::Text, Operand::Slot(s)) => slot(s, SlotKind::Text)?,
                    (Role::Atom(_), Operand::Atom(i)) => string(i)?,
                    (Role::Namespace, Operand::Zero) => {}
                    (Role::Namespace, Operand::Atom(i)) => string(i)?,
                    _ => return Err(bad("operand tag not allowed here")),
                }
                if let Operand::Atom(i) = operand
                    && self.strings[i as usize].is_empty()
                {
                    return Err(bad("empty atom text"));
                }
            }

            match op.kind {
                OpKind::CreateElement | OpKind::CreateText => {
                    let Operand::Local(l) = op.a else {
                        unreachable!("roles checked")
                    };
                    let slot = &mut defined[usize::from(l)];
                    if slot.is_some() {
                        return Err(UiirError::RedefinedLocal { at, local: l });
                    }
                    *slot = Some(if op.kind == OpKind::CreateElement {
                        LocalKind::Element
                    } else {
                        LocalKind::Text
                    });
                }
                OpKind::Insert => {
                    let Operand::Local(child) = op.b else {
                        unreachable!("roles checked")
                    };
                    if inserted[usize::from(child)] {
                        return Err(UiirError::InsertedTwice { at, local: child });
                    }
                    inserted[usize::from(child)] = true;
                    if let Operand::Local(p) = op.a {
                        // Walk up from the new parent: reaching the child is a cycle.
                        let mut cursor = Some(p);
                        let mut steps = 0;
                        while let Some(node) = cursor {
                            if node == child || steps > nodes {
                                return Err(UiirError::ParentCycle { at, local: child });
                            }
                            cursor = parent[usize::from(node)];
                            steps += 1;
                        }
                        parent[usize::from(child)] = Some(p);
                    }
                    // A reference sibling must already be a child of that parent.
                    match (op.a, op.c) {
                        (_, Operand::Zero) => {}
                        (Operand::Local(p), Operand::Local(before)) => {
                            if parent[usize::from(before)] != Some(p) || before == child {
                                return Err(bad("reference node is not a child of the parent"));
                            }
                        }
                        (Operand::Slot(_), Operand::Slot(_)) => {}
                        _ => return Err(bad("parent and reference node disagree")),
                    }
                }
                _ => {}
            }
        }

        if let Some(local) = defined.iter().position(Option::is_none) {
            return Err(UiirError::UndefinedLocal {
                at: at(None),
                local: local as u16,
            });
        }
        if let Some(slot) = slot_used.iter().position(|used| !used) {
            return Err(UiirError::Slot {
                at: at(None),
                slot: slot as u16,
                reason: "slot is never used",
            });
        }
        Ok(())
    }
}

impl ValidModule {
    pub fn module(&self) -> &Module {
        &self.0
    }

    pub fn into_module(self) -> Module {
        self.0
    }

    pub fn string(&self, index: u32) -> &[u16] {
        &self.0.strings[index as usize]
    }

    pub fn templates(&self) -> &[Template] {
        &self.0.templates
    }

    /// The canonical encoding. Decoding it yields an equal module.
    pub fn encode(&self) -> Vec<u8> {
        let module = &self.0;
        let mut strings = Vec::new();
        put32(&mut strings, module.strings.len() as u32);
        for text in &module.strings {
            put32(&mut strings, text.len() as u32);
            strings.extend(text.iter().flat_map(|unit| unit.to_le_bytes()));
        }
        let mut templates = Vec::new();
        put32(&mut templates, module.templates.len() as u32);
        for template in &module.templates {
            put32(&mut templates, template.id);
            put32(&mut templates, template.name);
            put16(&mut templates, template.required_flags);
            put16(&mut templates, template.nodes);
            put16(&mut templates, template.slots.len() as u16);
            put16(&mut templates, template.ops.len() as u16);
            templates.extend(template.slots.iter().map(|kind| *kind as u8));
            templates.resize(templates.len().next_multiple_of(4), 0);
            for op in &template.ops {
                templates.push(op.kind as u8);
                templates.push(op.flags);
                put16(
                    &mut templates,
                    op.a.tag() | (op.b.tag() << 4) | (op.c.tag() << 8),
                );
                put32(&mut templates, op.a.value());
                put32(&mut templates, op.b.value());
                put32(&mut templates, op.c.value());
            }
        }
        let mut out = Vec::with_capacity(HEADER_SIZE + 16 + strings.len() + templates.len());
        out.extend(MAGIC);
        put16(&mut out, VERSION);
        put16(&mut out, module.required_flags);
        put16(&mut out, module.optional_flags);
        put16(&mut out, 2);
        for (kind, payload) in [(SECTION_STRINGS, strings), (SECTION_TEMPLATES, templates)] {
            put16(&mut out, kind);
            put16(&mut out, SECTION_REQUIRED);
            put32(&mut out, payload.len() as u32);
            out.extend(payload);
        }
        out
    }

    /// Decodes and validates a module. Never panics and never allocates more
    /// than a small multiple of `bytes.len()`.
    pub fn decode(bytes: &[u8]) -> Result<Self, UiirError> {
        if bytes.len() > limits::MODULE_BYTES {
            return Err(UiirError::Limit("module bytes"));
        }
        let mut r = Reader { bytes, at: 0 };
        if r.take(8)? != MAGIC {
            return Err(UiirError::Magic);
        }
        let version = r.u16()?;
        if version != VERSION {
            return Err(UiirError::Version(version));
        }
        let required_flags = r.u16()?;
        if required_flags != 0 {
            return Err(UiirError::RequiredFlags(required_flags));
        }
        let optional_flags = r.u16()?;
        let sections = usize::from(r.u16()?);
        if sections > limits::SECTIONS {
            return Err(UiirError::Limit("section count"));
        }
        let mut strings = None;
        let mut templates = None;
        for _ in 0..sections {
            let kind = r.u16()?;
            let flags = r.u16()?;
            if flags & !SECTION_REQUIRED != 0 {
                return Err(UiirError::Reserved { offset: r.at - 2 });
            }
            let len = r.u32()? as usize;
            let start = r.at;
            let payload = r.take(len)?;
            match kind {
                SECTION_STRINGS => {
                    if strings.is_some() {
                        return Err(UiirError::DuplicateSection(kind));
                    }
                    strings = Some(decode_strings(payload, start)?);
                }
                SECTION_TEMPLATES => {
                    if templates.is_some() {
                        return Err(UiirError::DuplicateSection(kind));
                    }
                    templates = Some(payload_at(payload, start));
                }
                _ if flags & SECTION_REQUIRED != 0 => {
                    return Err(UiirError::UnknownRequiredSection(kind));
                }
                _ => {}
            }
        }
        if r.at != bytes.len() {
            return Err(UiirError::TrailingBytes { offset: r.at });
        }
        let templates = match templates {
            Some((payload, start)) => decode_templates(payload, start)?,
            None => Vec::new(),
        };
        Module {
            required_flags,
            optional_flags,
            strings: strings.unwrap_or_default(),
            templates,
        }
        .validate()
    }
}

fn payload_at(payload: &[u8], start: usize) -> (&[u8], usize) {
    (payload, start)
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend(value.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_le_bytes());
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], UiirError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(UiirError::Truncated {
                offset: self.at,
                needed: n,
            })?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, UiirError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, UiirError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, UiirError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// `base` is the payload's offset in the module, for error positions.
fn decode_strings(payload: &[u8], base: usize) -> Result<Vec<Vec<u16>>, UiirError> {
    let mut r = Reader {
        bytes: payload,
        at: 0,
    };
    let shift = |e: UiirError| shift_offset(e, base);
    let count = r.u32().map_err(shift)? as usize;
    // Every string costs at least its four-byte length.
    if count > limits::STRINGS || count > r.remaining() / 4 {
        return Err(UiirError::Limit("string count"));
    }
    let mut strings = Vec::with_capacity(count);
    let mut total = 0usize;
    for _ in 0..count {
        let units = r.u32().map_err(shift)? as usize;
        total = total.saturating_add(units);
        if total > limits::STRING_UNITS || units > r.remaining() / 2 {
            return Err(UiirError::Limit("string units"));
        }
        let bytes = r.take(units * 2).map_err(shift)?;
        strings.push(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|unit| u16::from_le_bytes(*unit))
                .collect(),
        );
    }
    if r.at != payload.len() {
        return Err(UiirError::TrailingBytes {
            offset: base + r.at,
        });
    }
    Ok(strings)
}

fn decode_templates(payload: &[u8], base: usize) -> Result<Vec<Template>, UiirError> {
    let mut r = Reader {
        bytes: payload,
        at: 0,
    };
    let shift = |e: UiirError| shift_offset(e, base);
    let count = r.u32().map_err(shift)? as usize;
    if count > limits::TEMPLATES || count > r.remaining() / TEMPLATE_HEADER_SIZE {
        return Err(UiirError::Limit("template count"));
    }
    let mut templates = Vec::with_capacity(count);
    for index in 0..count {
        let id = r.u32().map_err(shift)?;
        let name = r.u32().map_err(shift)?;
        let required_flags = r.u16().map_err(shift)?;
        let nodes = r.u16().map_err(shift)?;
        let slot_count = usize::from(r.u16().map_err(shift)?);
        let op_count = usize::from(r.u16().map_err(shift)?);
        if usize::from(nodes) > limits::NODES {
            return Err(UiirError::Limit("template nodes"));
        }
        if slot_count > limits::SLOTS {
            return Err(UiirError::Limit("template slots"));
        }
        let slot_bytes = slot_count.next_multiple_of(4);
        if op_count > limits::OPS || op_count * OP_SIZE + slot_bytes > r.remaining() {
            return Err(UiirError::Limit("template ops"));
        }
        let raw_slots = r.take(slot_bytes).map_err(shift)?;
        let mut slots = Vec::with_capacity(slot_count);
        for (slot, raw) in raw_slots.iter().enumerate() {
            if slot >= slot_count {
                if *raw != 0 {
                    return Err(UiirError::Reserved {
                        offset: base + r.at - slot_bytes + slot,
                    });
                }
                continue;
            }
            slots.push(SlotKind::from_raw(*raw).ok_or(UiirError::SlotKind {
                template: index,
                slot,
            })?);
        }
        let mut ops = Vec::with_capacity(op_count);
        for op_index in 0..op_count {
            let at = At {
                template: index,
                op: Some(op_index),
            };
            let offset = base + r.at;
            let raw_kind = r.u8().map_err(shift)?;
            let kind =
                OpKind::from_raw(raw_kind).ok_or(UiirError::UnknownOp { at, kind: raw_kind })?;
            let flags = r.u8().map_err(shift)?;
            let tags = r.u16().map_err(shift)?;
            if tags >> 12 != 0 {
                return Err(UiirError::Reserved { offset: offset + 2 });
            }
            let words = [
                r.u32().map_err(shift)?,
                r.u32().map_err(shift)?,
                r.u32().map_err(shift)?,
            ];
            let operand = |i: usize| {
                Operand::from_parts((tags >> (4 * i)) & 0xF, words[i])
                    .map_err(|reason| UiirError::Operand { at, reason })
            };
            ops.push(Op {
                kind,
                flags,
                a: operand(0)?,
                b: operand(1)?,
                c: operand(2)?,
            });
        }
        templates.push(Template {
            id,
            name,
            required_flags,
            nodes,
            slots,
            ops,
        });
    }
    if r.at != payload.len() {
        return Err(UiirError::TrailingBytes {
            offset: base + r.at,
        });
    }
    Ok(templates)
}

fn shift_offset(error: UiirError, base: usize) -> UiirError {
    match error {
        UiirError::Truncated { offset, needed } => UiirError::Truncated {
            offset: offset + base,
            needed,
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    /// `<div class=$0><span>$1</span></div>` with the span's text a slot.
    fn sample() -> Module {
        use Operand::*;
        Module {
            strings: vec![s("div"), s("class"), s("span"), s("row")],
            templates: vec![Template {
                id: 7,
                name: 3,
                required_flags: 0,
                nodes: 3,
                slots: vec![SlotKind::Text, SlotKind::Text],
                ops: vec![
                    op(OpKind::CreateElement, Local(0), Atom(2), Zero),
                    op(OpKind::CreateText, Local(1), Slot(1), Zero),
                    op(OpKind::Insert, Local(0), Local(1), Zero),
                    op(OpKind::CreateElement, Local(2), Atom(0), Zero),
                    op(OpKind::Insert, Local(2), Local(0), Zero),
                    op(OpKind::SetAttr, Local(2), Atom(1), Slot(0)),
                ],
            }],
            ..Module::default()
        }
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

    #[test]
    fn round_trips_canonically() {
        let valid = sample().validate().unwrap();
        let bytes = valid.encode();
        let decoded = ValidModule::decode(&bytes).unwrap();
        assert_eq!(decoded, valid);
        assert_eq!(decoded.encode(), bytes);
        assert_eq!(valid.templates()[0].roots(), vec![2]);
    }

    #[test]
    fn every_truncation_is_rejected_without_panicking() {
        let bytes = sample().validate().unwrap().encode();
        for len in 0..bytes.len() {
            assert!(ValidModule::decode(&bytes[..len]).is_err(), "prefix {len}");
        }
    }

    #[test]
    fn every_single_byte_flip_is_rejected_or_revalidated() {
        // A flipped byte must either fail or decode to a module that is
        // itself valid; it must never panic.
        let bytes = sample().validate().unwrap().encode();
        for index in 0..bytes.len() {
            for bit in 0..8 {
                let mut copy = bytes.clone();
                copy[index] ^= 1 << bit;
                if let Ok(module) = ValidModule::decode(&copy) {
                    module.clone().into_module().validate().unwrap();
                }
            }
        }
    }

    #[test]
    fn rejects_bad_headers_and_sections() {
        let bytes = sample().validate().unwrap().encode();
        let mut magic = bytes.clone();
        magic[0] = b'X';
        assert_eq!(ValidModule::decode(&magic), Err(UiirError::Magic));
        let mut version = bytes.clone();
        version[8] = 2;
        assert_eq!(ValidModule::decode(&version), Err(UiirError::Version(2)));
        let mut required = bytes.clone();
        required[10] = 1;
        assert_eq!(
            ValidModule::decode(&required),
            Err(UiirError::RequiredFlags(1))
        );
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(matches!(
            ValidModule::decode(&trailing),
            Err(UiirError::TrailingBytes { .. })
        ));

        // An unknown optional section is skipped; a required one is rejected.
        let with_section = |flags: u16| {
            let mut out = bytes.clone();
            out[14] = 3;
            out.extend(9u16.to_le_bytes());
            out.extend(flags.to_le_bytes());
            out.extend(4u32.to_le_bytes());
            out.extend([1, 2, 3, 4]);
            out
        };
        assert!(ValidModule::decode(&with_section(0)).is_ok());
        assert_eq!(
            ValidModule::decode(&with_section(SECTION_REQUIRED)),
            Err(UiirError::UnknownRequiredSection(9))
        );
        assert!(matches!(
            ValidModule::decode(&with_section(2)),
            Err(UiirError::Reserved { .. })
        ));

        // The strings section twice.
        let strings_len = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
        let mut duplicate = bytes[..HEADER_SIZE].to_vec();
        duplicate[14] = 3;
        let strings = &bytes[HEADER_SIZE..HEADER_SIZE + SECTION_HEADER_SIZE + strings_len];
        duplicate.extend(strings);
        duplicate.extend(strings);
        duplicate.extend(&bytes[HEADER_SIZE + SECTION_HEADER_SIZE + strings_len..]);
        assert_eq!(
            ValidModule::decode(&duplicate),
            Err(UiirError::DuplicateSection(SECTION_STRINGS))
        );
    }

    #[test]
    fn rejects_excessive_counts_before_allocating() {
        let mut out = MAGIC.to_vec();
        out.extend(VERSION.to_le_bytes());
        out.extend([0, 0, 0, 0]);
        out.extend(1u16.to_le_bytes());
        out.extend(SECTION_STRINGS.to_le_bytes());
        out.extend(SECTION_REQUIRED.to_le_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend(u32::MAX.to_le_bytes()); // string count
        out.extend(u32::MAX.to_le_bytes());
        assert_eq!(
            ValidModule::decode(&out),
            Err(UiirError::Limit("string count"))
        );

        let mut units = out.clone();
        units[24..28].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            ValidModule::decode(&units),
            Err(UiirError::Limit("string units"))
        );

        let mut templates = MAGIC.to_vec();
        templates.extend(VERSION.to_le_bytes());
        templates.extend([0, 0, 0, 0]);
        templates.extend(1u16.to_le_bytes());
        templates.extend(SECTION_TEMPLATES.to_le_bytes());
        templates.extend(SECTION_REQUIRED.to_le_bytes());
        templates.extend(20u32.to_le_bytes());
        templates.extend(1u32.to_le_bytes());
        templates.extend(1u32.to_le_bytes()); // id
        templates.extend(NO_NAME.to_le_bytes());
        templates.extend([0, 0, 1, 0, 0, 0]); // flags, nodes 1, slots 0
        templates.extend(u16::MAX.to_le_bytes()); // ops
        assert_eq!(
            ValidModule::decode(&templates),
            Err(UiirError::Limit("template ops"))
        );
    }

    fn reject(module: Module) -> UiirError {
        module.validate().unwrap_err()
    }

    fn edit(f: impl FnOnce(&mut Template)) -> Module {
        let mut module = sample();
        f(&mut module.templates[0]);
        module
    }

    #[test]
    fn rejects_every_structural_error() {
        use Operand::*;
        assert!(matches!(
            reject(edit(|t| t.id = 0)),
            UiirError::TemplateId { .. }
        ));
        let mut twice = sample();
        twice.templates.push(twice.templates[0].clone());
        assert_eq!(reject(twice), UiirError::DuplicateTemplateId(7));
        assert!(matches!(
            reject(edit(|t| t.required_flags = 4)),
            UiirError::RequiredFlags(4)
        ));
        let mut module_flags = sample();
        module_flags.required_flags = 1;
        assert_eq!(reject(module_flags), UiirError::RequiredFlags(1));
        assert!(matches!(
            reject(edit(|t| t.name = 99)),
            UiirError::StringIndex { index: 99, .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[0].b = Atom(99))),
            UiirError::StringIndex { index: 99, .. }
        ));
        // Use before definition, redefinition, never defined, out of range.
        assert!(matches!(
            reject(edit(|t| t.ops.swap(1, 2))),
            UiirError::UndefinedLocal { local: 1, .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[3].a = Local(0))),
            UiirError::RedefinedLocal { local: 0, .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.nodes = 4)),
            UiirError::UndefinedLocal { local: 3, .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[0].a = Local(40))),
            UiirError::UndefinedLocal { local: 40, .. }
        ));
        // A cycle: the span is inserted under the div, then the div under the span.
        assert!(matches!(
            reject(edit(|t| t.ops.push(op(
                OpKind::Insert,
                Local(0),
                Local(2),
                Zero
            )))),
            UiirError::ParentCycle { local: 2, .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops.push(op(
                OpKind::Insert,
                Local(2),
                Local(1),
                Zero
            )))),
            UiirError::InsertedTwice { local: 1, .. }
        ));
        // Self insertion is a cycle.
        assert!(matches!(
            reject(edit(
                |t| t.ops[4] = op(OpKind::Insert, Local(2), Local(2), Zero)
            )),
            UiirError::ParentCycle { .. }
        ));
        // Slots: wrong kind, out of range, unused, unknown kind.
        assert!(matches!(
            reject(edit(|t| t.slots[0] = SlotKind::Node)),
            UiirError::Slot { slot: 0, .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[5].c = Slot(9))),
            UiirError::Slot { slot: 9, .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.slots.push(SlotKind::Text))),
            UiirError::Slot {
                slot: 2,
                reason: "slot is never used",
                ..
            }
        ));
        // Operand tags that do not fit the op.
        assert!(matches!(
            reject(edit(|t| t.ops[0].b = String(0))),
            UiirError::Operand { .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[1].c = Atom(0))),
            UiirError::Operand { .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[5].a = Local(1))),
            UiirError::Operand {
                reason: "local has the wrong node kind",
                ..
            }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[2].a = Local(1))),
            UiirError::Operand { .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops[2].c = Local(0))),
            UiirError::Operand {
                reason: "reference node is not a child of the parent",
                ..
            }
        ));
        // Flags: only SET_STYLE may carry IMPORTANT.
        assert!(matches!(
            reject(edit(|t| t.ops[5].flags = STYLE_IMPORTANT)),
            UiirError::Flags { .. }
        ));
        assert!(matches!(
            reject(edit(|t| t.ops.clear())),
            UiirError::Empty { .. }
        ));
        let mut empty_atom = sample();
        empty_atom.strings[0].clear();
        assert!(matches!(reject(empty_atom), UiirError::Operand { .. }));
    }

    #[test]
    fn rejects_bad_encodings_of_operands_and_slots() {
        let bytes = sample().validate().unwrap().encode();
        // Find the first op: after header, strings section, template count,
        // template header and two slot bytes padded to four.
        let strings_len = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
        let templates = HEADER_SIZE + SECTION_HEADER_SIZE + strings_len + SECTION_HEADER_SIZE;
        let slots = templates + 4 + TEMPLATE_HEADER_SIZE;
        let first_op = slots + 4;

        let mut kind = bytes.clone();
        kind[slots] = 9;
        assert!(matches!(
            ValidModule::decode(&kind),
            Err(UiirError::SlotKind { slot: 0, .. })
        ));
        let mut padding = bytes.clone();
        padding[slots + 3] = 1;
        assert!(matches!(
            ValidModule::decode(&padding),
            Err(UiirError::Reserved { .. })
        ));
        let mut op_kind = bytes.clone();
        op_kind[first_op] = Opcode::Focus as u8;
        assert!(matches!(
            ValidModule::decode(&op_kind),
            Err(UiirError::UnknownOp { kind: 0x0E, .. })
        ));
        let mut tag = bytes.clone();
        tag[first_op + 3] = 0x10;
        assert!(matches!(
            ValidModule::decode(&tag),
            Err(UiirError::Reserved { .. })
        ));
        let mut unknown_tag = bytes.clone();
        unknown_tag[first_op + 2] = 0x07;
        assert!(matches!(
            ValidModule::decode(&unknown_tag),
            Err(UiirError::Operand {
                reason: "unknown operand tag",
                ..
            })
        ));
        // A zero operand that carries a value.
        let mut zero = bytes.clone();
        zero[first_op + 12] = 1;
        assert!(matches!(
            ValidModule::decode(&zero),
            Err(UiirError::Operand { .. })
        ));
        // A local index wider than u16.
        let mut wide = bytes.clone();
        wide[first_op + 6] = 1;
        assert!(matches!(
            ValidModule::decode(&wide),
            Err(UiirError::Operand {
                reason: "index exceeds u16",
                ..
            })
        ));
    }
}
