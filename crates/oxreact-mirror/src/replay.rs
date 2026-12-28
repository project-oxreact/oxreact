// SPDX-License-Identifier: MIT

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::sync::atomic::{AtomicU64, Ordering};

use markup5ever::{LocalName, Namespace, ns};
use oxreact_journal::{BatchDecoder, DecodedBatch, JournalError};
use oxreact_types::journal::{
    DocumentSelection, FOCUS_BLUR, FOCUS_PREVENT_SCROLL, NO_STRING, Opcode, Record,
    SELECTION_BACKWARD, STYLE_IMPORTANT,
};
use oxreact_types::{NodeId, Point};

use super::{
    ALL_DIRTY, Atom, Attribute, Document, DomNode, Element, ElementSnapshot, ImageSource,
    InlineDeclaration, Node, NodeKind, ScrollCommand, Slot, StructuralEdit,
};

pub use oxreact_types::engine::FlushReport;

/// Stamps the nodes each applied batch writes. Every document draws from it,
/// because two documents can use the same node IDs.
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayError {
    Journal(JournalError),
    InvalidNode(NodeId),
    SlotGeneration(NodeId),
    MissingAtom(u32),
    InvalidAtom(u32),
    MissingString(u32),
    InvalidInsert,
    InvalidRemove,
    InvalidRelease(NodeId),
    InvalidRecord(Opcode),
    Unsupported(Opcode),
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ReplayError {}

#[derive(Default)]
struct ChildListChanges {
    membership_changed: bool,
    following: BTreeSet<NodeId>,
}

/// Only changed DOM payloads are copied. Existing Stylo data is preserved
/// across success and never touched by a batch that fails validation.
struct Changes<'a> {
    document: &'a Document,
    slots: BTreeMap<u32, Slot<DomNode>>,
    atoms: BTreeMap<u32, Atom>,
    sheets: BTreeMap<u32, Vec<Box<[u16]>>>,
    listeners: u8,
    focused: Option<NodeId>,
    top_layer_clock: u32,
    selection: Option<DocumentSelection>,
    scroll_commands: Vec<ScrollCommand>,
    image_sources: Vec<ImageSource>,
    released: Vec<NodeId>,
    child_lists: BTreeMap<NodeId, ChildListChanges>,
    relocated: BTreeSet<NodeId>,
}

impl Document {
    pub fn apply_journal(
        &mut self,
        decoder: &mut BatchDecoder,
        bytes: &[u8],
    ) -> Result<FlushReport, ReplayError> {
        self.apply_batch(decoder.validate(bytes).map_err(ReplayError::Journal)?)
    }

    pub fn apply_batch(&mut self, batch: DecodedBatch<'_, '_>) -> Result<FlushReport, ReplayError> {
        let strings = batch.strings();
        let report = self.apply_records(batch.records(), |index| {
            strings.get(index).map(|text| text.units().collect())
        })?;
        batch.commit();
        Ok(report)
    }

    /// Apply the shared engine view. Its caller commits the journal decoder on success.
    pub fn apply_decoded(
        &mut self,
        batch: oxreact_types::engine::DecodedBatch<'_>,
    ) -> Result<FlushReport, ReplayError> {
        self.apply_records(batch.records.iter().copied(), |index| {
            batch.strings.get(index as usize).map(|&text| text.into())
        })
    }

    fn apply_records(
        &mut self,
        records: impl ExactSizeIterator<Item = Record>,
        string: impl Fn(u32) -> Option<Box<[u16]>>,
    ) -> Result<FlushReport, ReplayError> {
        let mut accessibility = self
            .accessibility
            .as_ref()
            .map(|_| super::AccessibilityChanges::default());
        let mut changes = Changes {
            document: self,
            slots: BTreeMap::new(),
            atoms: BTreeMap::new(),
            sheets: BTreeMap::new(),
            listeners: self.window_listeners,
            focused: self.focused,
            top_layer_clock: self.top_layer_clock,
            selection: self.document_selection,
            scroll_commands: Vec::new(),
            image_sources: Vec::new(),
            released: Vec::new(),
            child_lists: BTreeMap::new(),
            relocated: BTreeSet::new(),
        };
        let applied = records.len() as u32;
        let mut recheck_selection = false;
        for record in records {
            changes.apply(record, &string)?;
            if let Some(ax) = &mut accessibility {
                ax.outside_text_edit |= !matches!(
                    record.op,
                    Opcode::SetValue
                        | Opcode::SetSelection
                        | Opcode::SetPreedit
                        | Opcode::Listeners
                        | Opcode::CanvasSubmit
                        | Opcode::DefineAtom
                );
                match record.op {
                    Opcode::Listeners | Opcode::CanvasSubmit | Opcode::DefineAtom => {}
                    Opcode::SetValue
                    | Opcode::SetText
                    | Opcode::SetState
                    | Opcode::SetSelection
                    | Opcode::SetPreedit => {
                        ax.nodes.insert(NodeId::from_raw(record.a));
                        ax.pending = true;
                    }
                    Opcode::SetAttr | Opcode::RemoveAttr => {
                        let atom = changes
                            .atoms
                            .get(&record.b)
                            .or_else(|| self.atoms.get(&record.b));
                        let local = atom.is_some_and(|atom| {
                            matches!(
                                String::from_utf16_lossy(&atom.value).as_str(),
                                "aria-label"
                                    | "aria-description"
                                    | "aria-checked"
                                    | "aria-pressed"
                                    | "aria-valuenow"
                                    | "aria-valuetext"
                                    | "aria-valuemin"
                                    | "aria-valuemax"
                                    | "aria-invalid"
                                    | "aria-required"
                                    | "aria-level"
                                    | "aria-expanded"
                                    | "alt"
                                    | "title"
                                    | "placeholder"
                            )
                        });
                        if local {
                            ax.nodes.insert(NodeId::from_raw(record.a));
                        } else {
                            ax.rebuild_scope = true;
                        }
                        ax.pending = true;
                    }
                    Opcode::ScrollTo
                    | Opcode::SetStyle
                    | Opcode::SheetInsert
                    | Opcode::SheetDelete
                    | Opcode::AdoptSheet
                    | Opcode::DocumentSelection
                    | Opcode::FontFace
                    | Opcode::CanvasSize => ax.pending = true,
                    _ => {
                        ax.rebuild_scope = true;
                        ax.pending = true;
                    }
                }
            }
            match record.op {
                Opcode::DocumentSelection => recheck_selection = false,
                Opcode::Remove | Opcode::Insert | Opcode::SetText | Opcode::Release => {
                    recheck_selection = changes.selection.is_some();
                }
                _ => {}
            }
        }
        // A compound DOM edit can cross a batch boundary before its repaired
        // projection arrives. Drop offsets and generations that ceased to exist.
        if recheck_selection
            && changes
                .selection
                .is_some_and(|s| changes.validate_selection(s).is_err())
        {
            changes.selection = None;
        }

        let Changes {
            slots,
            atoms,
            sheets,
            listeners,
            focused,
            top_layer_clock,
            selection,
            scroll_commands,
            image_sources,
            released,
            child_lists,
            relocated,
            ..
        } = changes;
        if let (Some(accumulated), Some(batch)) = (&mut self.accessibility, accessibility) {
            let accumulated = &mut accumulated.changes;
            accumulated.nodes.extend(batch.nodes);
            accumulated.released.extend(released.iter().copied());
            accumulated.rebuild_scope |= batch.rebuild_scope;
            accumulated.pending |= batch.pending;
            accumulated.outside_text_edit |= batch.outside_text_edit;
        }
        self.batch_rendered = !sheets.is_empty()
            || selection != self.document_selection
            || focused != self.focused
            || !image_sources.is_empty()
            || self.renders(&slots);
        self.atoms.extend(atoms);
        self.sheets.extend(sheets);
        self.window_listeners = listeners;
        self.focused = focused;
        self.top_layer_clock = top_layer_clock;
        self.document_selection = selection;
        self.scroll_commands.extend(scroll_commands);
        self.image_sources.extend(image_sources);
        for (parent, change) in child_lists {
            // Capture the old edge elements and emptiness once, even when several
            // batches change the child list before the next style read.
            let initial = if !self.structural_edits.contains_key(&parent) {
                let mut was_empty = true;
                let mut old_edges = [None, None];
                for &child in self.children(parent).unwrap_or_default() {
                    let Some(node) = self.node(child) else {
                        continue;
                    };
                    match &node.kind {
                        NodeKind::Element(_) => {
                            old_edges[0].get_or_insert(child);
                            old_edges[1] = Some(child);
                            was_empty = false;
                        }
                        NodeKind::Text(text) if !text.is_empty() => was_empty = false,
                        _ => {}
                    }
                }
                Some(StructuralEdit {
                    membership_changed: false,
                    following: BTreeSet::new(),
                    old_edges,
                    was_empty,
                })
            } else {
                None
            };
            let edit = self
                .structural_edits
                .entry(parent)
                .or_insert_with(|| initial.expect("new structural edit"));
            edit.membership_changed |= change.membership_changed;
            edit.following.extend(change.following);
        }
        self.snapshot_changes(&slots);
        self.relocated.extend(relocated);
        // mark_dirty stages every ancestor of a changed node, so stamping the
        // staged nodes also stamps each subtree that holds a change.
        let revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed);
        for (slot, entry) in slots {
            let entry = match entry {
                Slot::Live(dom) => {
                    if let Some(tracking) = &mut self.accessibility {
                        if dom
                            .element()
                            .is_some_and(super::Element::accessibility_name_candidate)
                        {
                            tracking.names.insert(dom.id);
                        } else {
                            tracking.names.remove(&dom.id);
                        }
                    }
                    if let Some(Slot::Live(node)) = self.slots.get_mut(&slot)
                        && node.id == dom.id
                    {
                        if let (Some(old), Some(new)) = (node.element(), dom.element())
                            && (old.attrs != new.attrs || old.inline != new.inline)
                        {
                            self.selector_dirty.insert(node.id);
                            self.selector_pending.insert(node.id);
                        }
                        node.dom = dom;
                        node.revision = revision;
                        continue;
                    }
                    if dom.element().is_some() {
                        self.selector_dirty.insert(dom.id);
                        self.selector_pending.insert(dom.id);
                    }
                    let mut node = Node::new(dom);
                    node.revision = revision;
                    Slot::Live(node)
                }
                Slot::Vacant(generation) => Slot::Vacant(generation),
                Slot::Retired => Slot::Retired,
            };
            self.slots.insert(slot, entry);
        }
        for id in &released {
            if let Some(tracking) = &mut self.accessibility {
                tracking.names.remove(id);
            }
            self.snapshots.remove(id);
            self.selector_dirty.remove(id);
            self.selector_pending.remove(id);
            self.sheets.remove(&id.raw());
        }
        Ok(FlushReport { applied, released })
    }

    /// Whether staged nodes differ from their current state where the
    /// document renders them: on a node connected before or after the batch.
    fn renders(&self, slots: &BTreeMap<u32, Slot<DomNode>>) -> bool {
        let staged = |id: NodeId| match slots.get(&id.slot()) {
            Some(Slot::Live(dom)) if dom.id == id => Some(dom),
            None => self.node(id).map(|node| &node.dom),
            _ => None,
        };
        let connected_after = |id: NodeId| {
            std::iter::successors(Some(id), |&id| {
                let node = staged(id)?;
                node.parent.or_else(|| shadow_host(node))
            })
            .any(|id| id == self.root)
        };
        slots.iter().any(|(slot, entry)| {
            let prior = match self.slots.get(slot) {
                Some(Slot::Live(node)) => Some(&node.dom),
                _ => None,
            };
            match (entry, prior) {
                (Slot::Live(dom), Some(prior)) if prior.id == dom.id => {
                    !prior.same_content(dom)
                        && (self.is_connected(dom.id) || connected_after(dom.id))
                }
                (Slot::Live(dom), prior) => {
                    connected_after(dom.id)
                        || prior.is_some_and(|prior| self.is_connected(prior.id))
                }
                (_, prior) => prior.is_some_and(|prior| self.is_connected(prior.id)),
            }
        })
    }

    fn snapshot_changes(&mut self, slots: &BTreeMap<u32, Slot<DomNode>>) {
        use oxreact_types::journal::ElementState;
        let staged = |id: NodeId| match slots.get(&id.slot()) {
            Some(Slot::Live(dom)) if dom.id == id => Some(dom),
            None => self.node(id).map(|node| &node.dom),
            _ => None,
        };
        let mut snapshots = BTreeSet::new();
        for entry in slots.values() {
            let Slot::Live(dom) = entry else { continue };
            let id = dom.id;
            let Some(prior) = self.node(id) else { continue };
            let (Some(old), Some(new)) = (prior.element(), dom.element()) else {
                continue;
            };
            if old.form_state() != new.form_state()
                || old.attrs != new.attrs
                || old.inline != new.inline
            {
                snapshots.insert(id);
            }
            let disabled = ElementState::DISABLED.bits();
            let disabled_toggled = (old.form_state() ^ new.form_state()) & disabled != 0;
            let name = self.html_element(id);
            let legend_changed = name == Some("fieldset")
                && new.form_state() & disabled != 0
                && prior.children != dom.children
                && self.first_legend(id)
                    != dom.children.iter().copied().find(|&child| {
                        staged(child)
                            .and_then(DomNode::element)
                            .is_some_and(|element| {
                                element.namespace == ns!(html) && &*element.name == "legend"
                            })
                    });
            if (disabled_toggled && matches!(name, Some("fieldset" | "optgroup"))) || legend_changed
            {
                let mut pending = prior.children.clone();
                while let Some(child) = pending.pop() {
                    let Some(node) = self.node(child) else {
                        continue;
                    };
                    snapshots.insert(child);
                    pending.extend(node.children.iter().copied());
                }
            }
        }
        for id in snapshots {
            if self.snapshots.contains_key(&id) {
                continue;
            }
            if let Some(node) = self.node(id)
                && node.has_data.get()
                && let Some(element) = node.element()
            {
                let snapshot = ElementSnapshot {
                    element: element.clone(),
                    inherited_disabled: self.inherited_disabled(id),
                };
                self.snapshots.insert(id, snapshot);
            }
        }
    }
}

impl Changes<'_> {
    fn apply(
        &mut self,
        record: Record,
        lookup_string: impl Fn(u32) -> Option<Box<[u16]>>,
    ) -> Result<(), ReplayError> {
        let Record { op, flags, a, b, c } = record;
        let id = NodeId::from_raw(a);
        let invalid = ReplayError::InvalidRecord(op);
        let string = |i| lookup_string(i).ok_or(ReplayError::MissingString(i));
        let valid_flags = match op {
            Opcode::DocumentSelection => {
                flags & !(DocumentSelection::CARET | DocumentSelection::UPSTREAM) == 0
            }
            Opcode::SetStyle => flags & !STYLE_IMPORTANT == 0,
            Opcode::SetSelection => flags & !SELECTION_BACKWARD == 0,
            Opcode::FontFace => flags <= 2,
            _ => flags == 0,
        };
        if !valid_flags {
            return Err(invalid);
        }
        match op {
            Opcode::DefineAtom => self.define_atom(a, c, string(b)?),
            Opcode::CreateElement => {
                let name = LocalName::from(String::from_utf16_lossy(&self.atom(b, &[1])?.value));
                let namespace = if c == 0 {
                    ns!()
                } else {
                    Namespace::from(String::from_utf16_lossy(&self.atom(c, &[4])?.value))
                };
                self.create(
                    id,
                    NodeKind::Element(Box::new(Element {
                        name,
                        namespace,
                        tag_atom: b,
                        namespace_atom: c,
                        attrs: Vec::new(),
                        inline: Vec::new(),
                        state: 0,
                        state_mask: 0,
                        top_layer: None,
                        value: None,
                        text_edit: None,
                        image_generation: 0,
                        blob_image_unavailable: false,
                        canvas_size: None,
                    })),
                )
            }
            Opcode::CreateText if c == 0 => self.create(id, NodeKind::Text(string(b)?)),
            Opcode::CreateNode => {
                let kind = match (b, c) {
                    (8, _) => NodeKind::Comment(string(c)?),
                    (9, u32::MAX) => NodeKind::Document,
                    (10, _) => NodeKind::Doctype(string(c)?),
                    (11, owner) => {
                        let template = if owner == u32::MAX {
                            None
                        } else {
                            let owner = NodeId::from_raw(owner);
                            let node = self.node_mut(owner)?;
                            let is_template = node.element().is_some_and(|element| {
                                element.namespace == ns!(html) && &*element.name == "template"
                            });
                            if !is_template || node.template_content.is_some() {
                                return Err(invalid);
                            }
                            node.template_content = Some(id);
                            Some(owner)
                        };
                        NodeKind::Fragment { template }
                    }
                    _ => return Err(invalid),
                };
                self.create(id, kind)
            }
            Opcode::Insert => self.insert(id, NodeId::from_raw(b), NodeId::from_raw(c)),
            Opcode::Remove if c == 0 => self.remove(id, NodeId::from_raw(b)),
            Opcode::SetAttr => self.set_attr(id, b, Some(&string(c)?)),
            Opcode::RemoveAttr if c == 0 => self.set_attr(id, b, None),
            Opcode::SetText if c == 0 => {
                let text = string(b)?;
                let node = self.node_mut(id)?;
                match &mut node.kind {
                    NodeKind::Text(value) => {
                        let changed_empty = value.is_empty() != text.is_empty();
                        *value = text;
                        if changed_empty && let Some(parent) = node.parent {
                            self.child_lists.entry(parent).or_default();
                        }
                    }
                    NodeKind::Comment(value) => *value = text,
                    _ => return Err(invalid),
                }
                self.mark_dirty(id)
            }
            Opcode::SetStyle => {
                let name = LocalName::from(String::from_utf16_lossy(&self.atom(b, &[3])?.value));
                let value = string(c)?;
                let element = self.element_mut(id)?;
                if let Some(index) = element
                    .inline
                    .iter()
                    .position(|declaration| declaration.name == name)
                {
                    element.inline.remove(index);
                }
                // Keep an empty override so clearing a property also removes it
                // from a style attribute that supplied the original declaration.
                element.inline.push(InlineDeclaration {
                    name,
                    value,
                    important: flags & STYLE_IMPORTANT != 0,
                });
                self.mark_dirty(id)
            }
            Opcode::SetState
                if oxreact_types::journal::ElementState::from_bits(b | c).is_some() =>
            {
                // A showing popover and a modal dialog are both top layer
                // elements; the one clock orders them against each other.
                let open = oxreact_types::journal::ElementState::POPOVER_OPEN.bits()
                    | oxreact_types::journal::ElementState::MODAL.bits();
                let clock = self.top_layer_clock;
                let element = self.element_mut(id)?;
                let was_open = element.state & open != 0;
                element.state = (element.state & !c) | (b & c);
                element.state_mask |= c;
                let is_open = element.state & open != 0;
                // The top layer is ordered by when each element joined it.
                if is_open && !was_open {
                    element.top_layer = Some(clock);
                    self.top_layer_clock += 1;
                } else if !is_open {
                    element.top_layer = None;
                }
                self.mark_dirty(id)
            }
            Opcode::SetValue if c == 0 => {
                let value = string(b)?;
                let node = self.node(id)?;
                let element = node.element().ok_or(ReplayError::InvalidNode(id))?;
                let unchanged = if let Some(previous) = element.value.as_deref() {
                    previous == value.as_ref()
                } else if element.input_kind().is_some() {
                    element
                        .attr(&ns!(), &markup5ever::local_name!("value"))
                        .map_or(value.is_empty(), |attr| attr.value == value)
                } else if element.is_text_control() {
                    node.children
                        .iter()
                        .filter_map(|&child| match &self.node(child).ok()?.kind {
                            NodeKind::Text(text) => Some(text.iter()),
                            _ => None,
                        })
                        .flatten()
                        .copied()
                        .eq(value.iter().copied())
                } else {
                    false
                };
                let element = self.element_mut(id)?;
                if !unchanged && element.is_text_control() {
                    let end = value.len() as u32;
                    let edit = element.text_edit.get_or_insert_with(Box::default);
                    **edit = super::TextEdit {
                        start: end,
                        end,
                        ..Default::default()
                    };
                }
                element.value = Some(value);
                self.mark_dirty(id)
            }
            Opcode::DocumentSelection => {
                let payload = (c != NO_STRING).then(|| string(c)).transpose()?;
                let selection = DocumentSelection::decode(
                    record,
                    payload.as_deref().map(|s| s.iter().copied()),
                )
                .map_err(|_| invalid)?;
                if let Some(value) = selection {
                    self.validate_selection(value)?;
                }
                self.selection = selection;
                Ok(())
            }
            Opcode::SetSelection if b <= c => {
                let element = self.element_mut(id)?;
                if !element.is_text_control() {
                    return Err(invalid);
                }
                let edit = element.text_edit.get_or_insert_with(Box::default);
                edit.start = b;
                edit.end = c;
                edit.backward = flags & SELECTION_BACKWARD != 0;
                Ok(())
            }
            Opcode::SetPreedit => {
                let text = string(b)?;
                let element = self.element_mut(id)?;
                if !element.is_text_control() || c as usize > text.len() {
                    return Err(invalid);
                }
                let edit = element.text_edit.get_or_insert_with(Box::default);
                edit.preedit = text;
                edit.cursor = c;
                Ok(())
            }
            Opcode::SheetInsert => {
                self.sheet_owner(id)?;
                let sheets = self.sheet(a);
                if b as usize > sheets.len() {
                    return Err(invalid);
                }
                sheets.insert(b as usize, string(c)?);
                Ok(())
            }
            Opcode::SheetDelete if c == 0 => {
                self.sheet_owner(id)?;
                let sheets = self.sheet(a);
                if b as usize >= sheets.len() {
                    return Err(invalid);
                }
                sheets.remove(b as usize);
                Ok(())
            }
            Opcode::ScrollTo => {
                let point = Point {
                    x: f32::from_bits(b),
                    y: f32::from_bits(c),
                };
                if !point.x.is_finite() || !point.y.is_finite() {
                    return Err(invalid);
                }
                self.node(id)?;
                self.scroll_commands.push(ScrollCommand::To(id, point));
                Ok(())
            }
            Opcode::Focus if c == 0 && b & !(FOCUS_BLUR | FOCUS_PREVENT_SCROLL) == 0 => {
                self.element_mut(id)?;
                if b & FOCUS_BLUR == 0 {
                    self.focused = Some(id);
                    if b & FOCUS_PREVENT_SCROLL == 0 {
                        self.scroll_commands.push(ScrollCommand::Focus(id));
                    }
                } else if self.focused == Some(id) {
                    self.focused = None;
                }
                Ok(())
            }
            Opcode::Release if b == 0 && c == 0 => self.release(id),
            Opcode::Listeners if b & !3 == 0 && c == 0 => {
                if id.is_none() {
                    self.listeners = b as u8;
                } else {
                    self.node_mut(id)?.listeners = b as u8;
                    self.mark_dirty(id)?;
                }
                Ok(())
            }
            Opcode::CanvasSubmit | Opcode::CanvasSize => {
                let element = self
                    .node(id)?
                    .element()
                    .ok_or(ReplayError::InvalidNode(id))?;
                if element.namespace != ns!(html)
                    || element.name != markup5ever::local_name!("canvas")
                {
                    return Err(invalid);
                }
                if op == Opcode::CanvasSize {
                    self.element_mut(id)?.canvas_size = Some([b, c]);
                }
                Ok(())
            }
            Opcode::FontFace if a != 0 => Ok(()),
            Opcode::AttachShadow if c == 0 => {
                let host = NodeId::from_raw(b);
                let node = self.node(host)?;
                if node.element().is_none() || node.shadow_root.is_some() {
                    return Err(invalid);
                }
                self.create(id, NodeKind::ShadowRoot { host })?;
                self.node_mut(host)?.shadow_root = Some(id);
                // The host now renders its shadow tree in place of its children.
                self.relocated.insert(host);
                self.mark_dirty(host)
            }
            Opcode::AssignSlot if c == 0 => {
                if self.node(id)?.element().is_none() {
                    return Err(invalid);
                }
                if b == 0 {
                    for slotted in std::mem::take(&mut self.node_mut(id)?.list) {
                        let node = self.node_mut(slotted)?;
                        if node.assigned_slot == Some(id) {
                            node.assigned_slot = None;
                        }
                    }
                } else {
                    let slotted = NodeId::from_raw(b);
                    let node = self.node(slotted)?;
                    if !matches!(node.kind, NodeKind::Element(_) | NodeKind::Text(_)) {
                        return Err(invalid);
                    }
                    let previous = node.assigned_slot;
                    if let Some(previous) = previous.filter(|&slot| slot != id)
                        && let Ok(previous) = self.node_mut(previous)
                    {
                        previous.list.retain(|&node| node != slotted);
                    }
                    if previous != Some(id) {
                        self.node_mut(slotted)?.assigned_slot = Some(id);
                        self.node_mut(id)?.list.push(slotted);
                    }
                    self.mark_dirty(slotted)?;
                }
                // Assigned nodes inherit from the slot, so restyle what it renders.
                self.relocated.insert(id);
                self.mark_dirty(id)
            }
            Opcode::CreateSheet if c == 0 => {
                let media = if b == NO_STRING {
                    None
                } else {
                    Some(string(b)?)
                };
                self.create(id, NodeKind::Sheet { media })
            }
            Opcode::AdoptSheet if c == 0 => {
                if !matches!(
                    self.node(id)?.kind,
                    NodeKind::Document | NodeKind::ShadowRoot { .. }
                ) {
                    return Err(invalid);
                }
                if b == 0 {
                    self.node_mut(id)?.list.clear();
                } else {
                    let sheet = NodeId::from_raw(b);
                    if !matches!(self.node(sheet)?.kind, NodeKind::Sheet { .. }) {
                        return Err(invalid);
                    }
                    self.node_mut(id)?.list.push(sheet);
                }
                Ok(())
            }
            _ => Err(invalid),
        }
    }

    fn define_atom(&mut self, id: u32, kind: u32, value: Box<[u16]>) -> Result<(), ReplayError> {
        if id == 0 || !(1..=5).contains(&kind) || (kind == 5 && qualified(&value).is_none()) {
            return Err(ReplayError::InvalidAtom(id));
        }
        if let Some(old) = self.atoms.get(&id).or_else(|| self.document.atoms.get(&id)) {
            if old.kind != kind || old.value != value {
                return Err(ReplayError::InvalidAtom(id));
            }
        } else {
            self.atoms.insert(id, Atom { kind, value });
        }
        Ok(())
    }

    fn atom(&self, id: u32, kinds: &[u32]) -> Result<&Atom, ReplayError> {
        let atom = self
            .atoms
            .get(&id)
            .or_else(|| self.document.atoms.get(&id))
            .ok_or(ReplayError::MissingAtom(id))?;
        if !kinds.contains(&atom.kind) {
            return Err(ReplayError::InvalidAtom(id));
        }
        Ok(atom)
    }

    fn set_attr(
        &mut self,
        id: NodeId,
        atom_id: u32,
        value: Option<&[u16]>,
    ) -> Result<(), ReplayError> {
        let atom = self.atom(atom_id, &[2, 5])?;
        let (namespace, name) = if atom.kind == 5 {
            let (namespace, name) = qualified(&atom.value).expect("validated name atom");
            (Namespace::from(namespace), LocalName::from(name))
        } else {
            (
                ns!(),
                LocalName::from(String::from_utf16_lossy(&atom.value)),
            )
        };
        let style_attr = namespace == ns!() && name == markup5ever::local_name!("style");
        let src_attr = namespace == ns!() && name == markup5ever::local_name!("src");
        let bitmap_dimension = namespace == ns!() && matches!(&*name, "width" | "height");
        let element = self.element_mut(id)?;
        if bitmap_dimension && element.namespace == ns!(html) && &*element.name == "canvas" {
            element.canvas_size = None;
        }
        let old = element
            .attrs
            .iter()
            .position(|attr| attr.namespace == namespace && attr.name == name);
        if let Some(value) = value {
            let attr = Attribute {
                atom: atom_id,
                namespace,
                name,
                value: value.into(),
                scalar: String::from_utf16_lossy(value),
            };
            if let Some(index) = old {
                element.attrs[index] = attr;
            } else {
                element.attrs.push(attr);
            }
        } else if let Some(index) = old {
            element.attrs.remove(index);
        }
        if style_attr {
            element.inline.clear();
        }
        if src_attr
            && element.namespace == ns!(html)
            && element.name == markup5ever::local_name!("img")
        {
            element.image_generation = element
                .image_generation
                .checked_add(1)
                .ok_or(ReplayError::InvalidRecord(Opcode::SetAttr))?;
            element.blob_image_unavailable = false;
            let change = ImageSource {
                target: id,
                generation: element.image_generation,
                src: value.map(String::from_utf16_lossy),
            };
            self.image_sources.push(change);
        }
        self.mark_dirty(id)
    }

    fn validate_selection(&self, selection: DocumentSelection) -> Result<(), ReplayError> {
        let invalid = ReplayError::InvalidRecord(Opcode::DocumentSelection);
        if let Some(host) = selection.host
            && self.node(host)?.element().is_none()
        {
            return Err(invalid);
        }
        for ((id, offset), host) in [(selection.anchor, None), (selection.focus, selection.host)] {
            let node = self.node(id)?;
            let length = match &node.kind {
                NodeKind::Text(text) | NodeKind::Comment(text) => text.len(),
                NodeKind::Document | NodeKind::Element(_) => node.children.len(),
                _ => return Err(invalid),
            };
            if offset as usize > length {
                return Err(invalid);
            }
            let mut ancestor = node;
            let mut inside_host = host.is_none();
            loop {
                inside_host |= Some(ancestor.id) == host;
                if ancestor.id == self.document.root {
                    break;
                }
                ancestor = self.node(ancestor.parent.ok_or(invalid)?)?;
            }
            if !inside_host {
                return Err(invalid);
            }
        }
        Ok(())
    }

    fn node(&self, id: NodeId) -> Result<&DomNode, ReplayError> {
        match self.slots.get(&id.slot()) {
            Some(Slot::Live(node)) if node.id == id => Ok(node),
            None => self
                .document
                .node(id)
                .map(|node| &node.dom)
                .ok_or(ReplayError::InvalidNode(id)),
            _ => Err(ReplayError::InvalidNode(id)),
        }
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut DomNode, ReplayError> {
        let slot = match self.slots.entry(id.slot()) {
            Entry::Occupied(slot) => slot.into_mut(),
            Entry::Vacant(slot) => {
                let node = self.document.node(id).ok_or(ReplayError::InvalidNode(id))?;
                slot.insert(Slot::Live(node.dom.clone()))
            }
        };
        match slot {
            Slot::Live(node) if node.id == id => Ok(node),
            _ => Err(ReplayError::InvalidNode(id)),
        }
    }

    fn element_mut(&mut self, id: NodeId) -> Result<&mut Element, ReplayError> {
        match &mut self.node_mut(id)?.kind {
            NodeKind::Element(element) => Ok(element),
            _ => Err(ReplayError::InvalidNode(id)),
        }
    }

    fn sheet_owner(&self, id: NodeId) -> Result<(), ReplayError> {
        let node = self.node(id)?;
        let valid = matches!(node.kind, NodeKind::Sheet { .. })
            || node.element().is_some_and(|element| {
                (element.namespace == ns!(html) && matches!(&*element.name, "style" | "link"))
                    || (element.namespace == ns!(svg) && &*element.name == "style")
            });
        if valid {
            Ok(())
        } else {
            Err(ReplayError::InvalidNode(id))
        }
    }

    fn sheet(&mut self, id: u32) -> &mut Vec<Box<[u16]>> {
        self.sheets
            .entry(id)
            .or_insert_with(|| self.document.sheets.get(&id).cloned().unwrap_or_default())
    }

    fn create(&mut self, id: NodeId, kind: NodeKind) -> Result<(), ReplayError> {
        if id.slot() == 0 {
            return Err(ReplayError::InvalidNode(id));
        }
        let available = match self.slots.get(&id.slot()) {
            None => match self.document.slots.get(&id.slot()) {
                None => true,
                Some(Slot::Vacant(generation)) => *generation == id.generation(),
                _ => false,
            },
            _ => false,
        };
        if !available {
            return Err(ReplayError::SlotGeneration(id));
        }
        self.slots
            .insert(id.slot(), Slot::Live(DomNode::new(id, kind)));
        Ok(())
    }

    fn insert(&mut self, parent: NodeId, child: NodeId, before: NodeId) -> Result<(), ReplayError> {
        let parent_node = self.node(parent)?;
        let child_node = self.node(child)?;
        if !matches!(
            parent_node.kind,
            NodeKind::Document
                | NodeKind::Element(_)
                | NodeKind::Fragment { .. }
                | NodeKind::ShadowRoot { .. }
        ) || matches!(
            child_node.kind,
            NodeKind::Document
                | NodeKind::Fragment { .. }
                | NodeKind::ShadowRoot { .. }
                | NodeKind::Sheet { .. }
        ) || (matches!(child_node.kind, NodeKind::Doctype(_))
            && !matches!(parent_node.kind, NodeKind::Document))
            || child_node.parent.is_some()
        {
            return Err(ReplayError::InvalidInsert);
        }
        let mut ancestor = Some(parent);
        while let Some(id) = ancestor {
            if id == child {
                return Err(ReplayError::InvalidInsert);
            }
            ancestor = self.node(id)?.parent;
        }
        let index = if before.is_none() {
            parent_node.children.len()
        } else {
            self.node(before)?;
            parent_node
                .children
                .iter()
                .position(|&id| id == before)
                .ok_or(ReplayError::InvalidInsert)?
        };
        let prev = index
            .checked_sub(1)
            .map(|index| parent_node.children[index]);
        let next = parent_node.children.get(index).copied();
        self.node_mut(parent)?.children.insert(index, child);
        let child_node = self.node_mut(child)?;
        child_node.parent = Some(parent);
        child_node.prev = prev;
        child_node.next = next;
        if let Some(prev) = prev {
            self.node_mut(prev)?.next = Some(child);
        }
        if let Some(next) = next {
            self.node_mut(next)?.prev = Some(child);
        }
        self.record_child_list_change(parent, child, next)?;
        self.mark_dirty(child)
    }

    fn record_child_list_change(
        &mut self,
        parent: NodeId,
        child: NodeId,
        next: Option<NodeId>,
    ) -> Result<(), ReplayError> {
        match &self.node(child)?.kind {
            NodeKind::Element(_) => {
                let mut following = next;
                while let Some(id) = following {
                    let node = self.node(id)?;
                    if node.element().is_some() {
                        break;
                    }
                    following = node.next;
                }
                let change = self.child_lists.entry(parent).or_default();
                change.membership_changed = true;
                change.following.extend(following);
                self.relocated.insert(child);
            }
            NodeKind::Text(text) if !text.is_empty() => {
                self.child_lists.entry(parent).or_default();
            }
            _ => {}
        }
        Ok(())
    }

    fn remove(&mut self, parent: NodeId, child: NodeId) -> Result<(), ReplayError> {
        let child_node = self.node(child)?;
        if child_node.parent != Some(parent) {
            return Err(ReplayError::InvalidRemove);
        }
        let (prev, next) = (child_node.prev, child_node.next);
        let children = &mut self.node_mut(parent)?.children;
        let index = children
            .iter()
            .position(|&id| id == child)
            .ok_or(ReplayError::InvalidRemove)?;
        children.remove(index);
        let node = self.node_mut(child)?;
        node.parent = None;
        node.prev = None;
        node.next = None;
        if let Some(prev) = prev {
            self.node_mut(prev)?.next = next;
        }
        if let Some(next) = next {
            self.node_mut(next)?.prev = prev;
        }
        self.record_child_list_change(parent, child, next)?;
        self.mark_dirty(child)?;
        self.mark_dirty(parent)
    }

    fn release(&mut self, id: NodeId) -> Result<(), ReplayError> {
        let node = self.node(id)?;
        if id == self.document.root || node.parent.is_some() {
            return Err(ReplayError::InvalidRelease(id));
        }
        // A detached parent can be finalized before its children. Break the
        // mirror's links without acknowledging ids JS did not release.
        let children = node.children.clone();
        let template_content = node.template_content;
        let template = match node.kind {
            NodeKind::Fragment { template } => template,
            _ => None,
        };
        let host = match node.kind {
            NodeKind::ShadowRoot { host } => Some(host),
            _ => None,
        };
        let (slot, list) = (node.assigned_slot, node.list.clone());
        if let Some(content) = template_content {
            self.node_mut(content)?.kind = NodeKind::Fragment { template: None };
        }
        if let Some(template) = template {
            self.node_mut(template)?.template_content = None;
        }
        // A host and its shadow root are released in either order. The links
        // that remain refer to the released id, which no lookup matches.
        if let Some(host) = host
            && let Ok(host) = self.node_mut(host)
            && host.shadow_root == Some(id)
        {
            host.shadow_root = None;
        }
        if let Some(slot) = slot
            && let Ok(slot) = self.node_mut(slot)
        {
            slot.list.retain(|&node| node != id);
        }
        for slotted in list {
            if let Ok(node) = self.node_mut(slotted)
                && node.assigned_slot == Some(id)
            {
                node.assigned_slot = None;
            }
        }
        for child in children {
            let node = self.node_mut(child)?;
            node.parent = None;
            node.prev = None;
            node.next = None;
        }
        let slot = id
            .generation()
            .checked_add(1)
            .map_or(Slot::Retired, Slot::Vacant);
        self.slots.insert(id.slot(), slot);
        self.focused = self.focused.filter(|&value| value != id);
        self.released.push(id);
        Ok(())
    }

    fn mark_dirty(&mut self, id: NodeId) -> Result<(), ReplayError> {
        let node = self.node_mut(id)?;
        node.dirty |= ALL_DIRTY;
        let mut ancestor = node.parent.or_else(|| shadow_host(node));
        while let Some(id) = ancestor {
            let Ok(node) = self.node_mut(id) else {
                // The host of a shadow root can be released first.
                break;
            };
            node.descendants |= ALL_DIRTY;
            ancestor = node.parent.or_else(|| shadow_host(node));
        }
        Ok(())
    }
}

fn shadow_host(node: &DomNode) -> Option<NodeId> {
    match node.kind {
        NodeKind::ShadowRoot { host } => Some(host),
        _ => None,
    }
}

fn qualified(value: &[u16]) -> Option<(String, String)> {
    let cut = value.iter().position(|&unit| unit == 0)?;
    let namespace = &value[..cut];
    let name = &value[cut + 1..];
    if namespace.is_empty() || name.is_empty() || name.contains(&0) {
        return None;
    }
    let name = String::from_utf16_lossy(name);
    let local = name.rsplit(':').next()?.to_owned();
    (!local.is_empty()).then(|| (String::from_utf16_lossy(namespace), local))
}

#[cfg(test)]
mod tests {
    use oxreact_journal::{BatchWriter, Operand};
    use style::context::QuirksMode;

    use super::*;

    const ROOT: u32 = 1;
    const CHILD: u32 = 2;
    const TEXT: u32 = 3;
    const SURROGATE: &[u16] = &[0xd800];

    fn setup() -> (Document, BatchDecoder) {
        let id = NodeId::from_raw(ROOT);
        (
            Document::new(id, QuirksMode::NoQuirks).unwrap(),
            BatchDecoder::new(id).unwrap(),
        )
    }

    fn flush(
        doc: &mut Document,
        decoder: &mut BatchDecoder,
        records: &[(Opcode, u32, Operand<'_>, u32)],
    ) -> Result<FlushReport, ReplayError> {
        let mut writer = BatchWriter::new();
        for &(op, a, b, c) in records {
            writer.record(op, 0, a, b, c).unwrap();
        }
        doc.apply_journal(decoder, &writer.finish()[0])
    }

    #[test]
    fn accessibility_invalidation_only_tracks_successful_active_transactions() {
        let (mut doc, mut decoder) = setup();
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateText, TEXT, "a".into(), 0),
                (Opcode::Insert, ROOT, TEXT.into(), 0),
            ],
        )
        .unwrap();
        assert!(doc.accessibility_changes().is_none());
        doc.set_accessibility_tracking(true);
        let record = Record {
            op: Opcode::SetText,
            flags: 0,
            a: TEXT,
            b: 0,
            c: 0,
        };
        let bad = Record { a: CHILD, ..record };
        let apply = |doc: &mut Document, records: &[Record]| {
            doc.apply_decoded(oxreact_types::engine::DecodedBatch {
                records,
                strings: &[&[98u16]],
                staged_bytes: &[],
            })
        };
        assert!(apply(&mut doc, &[record, bad]).is_err());
        assert!(!doc.accessibility_changes().unwrap().pending);
        apply(&mut doc, &[record]).unwrap();
        let dirt = doc.take_accessibility_changes().unwrap();
        assert_eq!(dirt.nodes, BTreeSet::from([NodeId::from_raw(TEXT)]));
        assert!(!dirt.rebuild_scope);
        assert!(!doc.accessibility_changes().unwrap().pending);
        doc.set_accessibility_tracking(false);
        assert!(doc.accessibility_changes().is_none());
    }

    #[test]
    fn indexed_name_sources_follow_committed_attributes_and_releases() {
        let (mut doc, mut decoder) = setup();
        let id = NodeId::from_raw(CHILD);
        let create = [
            (Opcode::DefineAtom, 1, "div".into(), 1),
            (Opcode::DefineAtom, 2, "id".into(), 2),
            (Opcode::CreateElement, CHILD, 1.into(), 0),
        ];
        flush(&mut doc, &mut decoder, &create).unwrap();
        assert!(doc.accessibility_name_candidates().is_none());
        doc.set_accessibility_tracking(true);
        let remove = (Opcode::RemoveAttr, CHILD, 2.into(), 0);
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetAttr, 0, CHILD, 2, "source")
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        assert!(doc.accessibility_name_candidates().unwrap().contains(&id));
        assert!(
            flush(
                &mut doc,
                &mut decoder,
                &[remove, (Opcode::Remove, ROOT, CHILD.into(), 0)]
            )
            .is_err()
        );
        assert!(doc.accessibility_name_candidates().unwrap().contains(&id));
        flush(&mut doc, &mut decoder, &[remove]).unwrap();
        assert!(doc.accessibility_name_candidates().unwrap().is_empty());
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Release, CHILD, 0.into(), 0)],
        )
        .unwrap();
        assert!(
            doc.take_accessibility_changes()
                .unwrap()
                .released
                .contains(&id)
        );
        doc.set_accessibility_tracking(false);
        assert!(doc.accessibility_name_candidates().is_none());
    }

    #[test]
    fn release_acknowledges_ids_and_only_allows_reuse_in_the_following_flush() {
        let (mut doc, mut decoder) = setup();
        let text = NodeId::from_raw(TEXT);
        let create = (Opcode::CreateText, TEXT, SURROGATE.into(), 0);
        flush(&mut doc, &mut decoder, &[create]).unwrap();
        assert_eq!(doc.text(text), Some(SURROGATE));
        let next = NodeId::new(TEXT, 1).unwrap();
        let release = (Opcode::Release, TEXT, 0.into(), 0);
        let reuse = (Opcode::CreateText, next.raw(), SURROGATE.into(), 0);
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[release, reuse]),
            Err(ReplayError::Journal(_))
        ));
        assert!(doc.text(text).is_some());
        assert_eq!(
            flush(&mut doc, &mut decoder, &[release]).unwrap().released,
            vec![text]
        );
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[create]),
            Err(ReplayError::Journal(_))
        ));
        flush(&mut doc, &mut decoder, &[reuse]).unwrap();
        let stale = (Opcode::SetText, TEXT, SURROGATE.into(), 0);
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[stale]),
            Err(ReplayError::Journal(_))
        ));
        assert_eq!(doc.text(next), Some(SURROGATE));
    }

    #[test]
    fn document_selection_replays_in_order_and_rolls_back_on_invalid_boundaries() {
        let (mut doc, mut decoder) = setup();
        let mut writer = BatchWriter::new();
        let tag = writer
            .intern(oxreact_types::journal::AtomKind::Tag, &[100])
            .unwrap();
        writer
            .record(Opcode::CreateElement, 0, CHILD, tag, 0)
            .unwrap();
        writer.record(Opcode::Insert, 0, ROOT, CHILD, 0).unwrap();
        writer.record(Opcode::CreateText, 0, TEXT, "💡", 0).unwrap();
        writer.record(Opcode::Insert, 0, CHILD, TEXT, 0).unwrap();
        let payload: &[u16] = &[2, 0, 0, 0, CHILD as u16, 0];
        writer
            .record(Opcode::DocumentSelection, 2, TEXT, CHILD, payload)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        let saved = doc.document_selection().unwrap();
        assert_eq!(saved.anchor, (NodeId::from_raw(TEXT), 2));
        assert_eq!(saved.focus, (NodeId::from_raw(CHILD), 0));
        assert_eq!(saved.host, Some(NodeId::from_raw(CHILD)));
        assert!(saved.upstream && !saved.caret);

        let direct = |doc: &mut Document, records: &[Record], units: &[u16]| {
            doc.apply_decoded(oxreact_types::engine::DecodedBatch {
                records,
                strings: &[units],
                staged_bytes: &[],
            })
        };
        let clear = Record {
            op: Opcode::DocumentSelection,
            flags: 0,
            a: 0,
            b: 0,
            c: NO_STRING,
        };
        let set = Record {
            flags: 0,
            a: TEXT,
            b: CHILD,
            c: 0,
            ..clear
        };
        for (bad, units) in [
            (set, &[3, 0, 0, 0, 0, 0][..]),       // UTF-16 offset
            (set, &[0, 0, 2, 0, 0, 0]),           // child index
            (set, &[0, 0, 0, 0, TEXT as u16, 0]), // host kind
            (Record { b: ROOT, ..set }, payload), // focus outside host
            (Record { flags: 1, ..set }, payload),
            (Record { flags: 4, ..set }, payload),
            (Record { c: 1, ..set }, payload),
            (set, &[]),
        ] {
            assert!(direct(&mut doc, &[clear, bad], units).is_err());
            assert_eq!(doc.document_selection(), Some(saved));
        }
        let (mut other, _) = setup();
        assert!(direct(&mut other, &[set], payload).is_err());
        direct(
            &mut other,
            &[Record {
                a: ROOT,
                b: ROOT,
                ..set
            }],
            &[0; 6],
        )
        .unwrap();
        assert_eq!(doc.document_selection(), Some(saved));

        direct(&mut doc, &[set], payload).unwrap();
        assert!(doc.batch_rendered(), "focus affinity changed");
        direct(&mut doc, &[set], payload).unwrap();
        assert!(!doc.batch_rendered(), "identical projection");
        direct(&mut doc, &[clear], &[]).unwrap();
        assert!(doc.batch_rendered());
        assert_eq!(doc.document_selection(), None);
        let caret = Record {
            a: CHILD,
            b: CHILD,
            flags: 3,
            ..set
        };
        direct(&mut doc, &[caret], &[0, 0, 0, 0, CHILD as u16, 0]).unwrap();
        assert!(doc.document_selection().unwrap().caret);

        direct(&mut doc, &[set], payload).unwrap();
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::SetText, TEXT, "".into(), 0)],
        )
        .unwrap();
        assert_eq!(doc.document_selection(), None);
        let collapsed = &[0, 0, 0, 0, 0, 0];
        direct(&mut doc, &[set], collapsed).unwrap();
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Remove, ROOT, CHILD.into(), 0)],
        )
        .unwrap();
        assert_eq!(doc.document_selection(), None);
        assert!(direct(&mut doc, &[set], collapsed).is_err());
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::Remove, CHILD, TEXT.into(), 0),
                (Opcode::Release, TEXT, 0.into(), 0),
            ],
        )
        .unwrap();
        let next = NodeId::new(TEXT, 1).unwrap().raw();
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateText, next, "".into(), 0),
                (Opcode::Insert, ROOT, next.into(), 0),
            ],
        )
        .unwrap();
        assert!(direct(&mut doc, &[Record { b: ROOT, ..set }], collapsed).is_err());
    }

    #[test]
    fn retires_wrapped_slots() {
        let (mut doc, mut decoder) = setup();
        for generation in 0..=u8::MAX {
            let id = NodeId::new(TEXT, generation).unwrap();
            flush(
                &mut doc,
                &mut decoder,
                &[
                    (Opcode::CreateText, id.raw(), SURROGATE.into(), 0),
                    (Opcode::Release, id.raw(), 0.into(), 0),
                ],
            )
            .unwrap();
        }
        let create = (Opcode::CreateText, TEXT, SURROGATE.into(), 0);
        assert!(matches!(
            flush(&mut doc, &mut decoder, &[create]),
            Err(ReplayError::Journal(_))
        ));
        assert!(doc.text(NodeId::from_raw(TEXT)).is_none());
    }

    #[test]
    fn reports_batches_that_change_the_rendered_document() {
        const DIV: u32 = 8;
        const TITLE: u32 = 9;
        const CURSOR: u32 = 10;
        const DETACHED: u32 = 4;
        let (mut doc, mut decoder) = setup();
        let mut apply = |records: &[(Opcode, u32, Operand<'_>, Operand<'_>)]| {
            let mut writer = BatchWriter::new();
            for &(op, a, b, c) in records {
                writer.record(op, 0, a, b, c).unwrap();
            }
            doc.apply_journal(&mut decoder, &writer.finish()[0])
                .unwrap();
            doc.batch_rendered()
        };
        let style = |id, value| (Opcode::SetStyle, id, CURSOR.into(), value);
        let attr = |id, value| (Opcode::SetAttr, id, TITLE.into(), value);

        assert!(apply(&[
            (Opcode::DefineAtom, DIV, "div".into(), 1.into()),
            (Opcode::DefineAtom, TITLE, "title".into(), 2.into()),
            (Opcode::DefineAtom, CURSOR, "cursor".into(), 3.into()),
            (Opcode::CreateElement, CHILD, DIV.into(), 0.into()),
            (Opcode::Insert, ROOT, CHILD.into(), 0.into()),
            style(CHILD, "move".into()),
        ]));
        assert!(
            !apply(&[style(CHILD, "".into()), style(CHILD, "move".into())]),
            "a property cleared and set back in one batch"
        );
        assert!(
            !apply(&[
                attr(CHILD, "a".into()),
                (Opcode::RemoveAttr, CHILD, TITLE.into(), 0.into())
            ]),
            "an attribute added and removed in one batch"
        );
        assert!(apply(&[style(CHILD, "grab".into())]));

        assert!(
            !apply(&[
                (Opcode::CreateElement, DETACHED, DIV.into(), 0.into()),
                attr(DETACHED, "a".into()),
                style(DETACHED, "move".into()),
            ]),
            "a detached element"
        );
        assert!(apply(&[(Opcode::Insert, CHILD, DETACHED.into(), 0.into())]));
        assert!(apply(&[attr(DETACHED, "b".into())]));
        assert!(apply(&[(Opcode::Remove, CHILD, DETACHED.into(), 0.into())]));
        assert!(!apply(&[attr(DETACHED, "c".into())]));
        assert!(!apply(&[(Opcode::Release, DETACHED, 0.into(), 0.into())]));
    }

    #[test]
    fn malformed_topology_rolls_back_decoder_and_mirror() {
        let (mut doc, mut decoder) = setup();
        let text = NodeId::from_raw(TEXT);
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateText, TEXT, SURROGATE.into(), 0),
                (Opcode::Insert, ROOT, TEXT.into(), 0),
            ],
        )
        .unwrap();
        let malformed = [
            (Opcode::DefineAtom, 8, "div".into(), 1),
            (Opcode::CreateElement, CHILD, 8.into(), 0),
            (Opcode::Remove, ROOT, TEXT.into(), 0),
            (Opcode::Insert, TEXT, CHILD.into(), 0),
        ];
        assert_eq!(
            flush(&mut doc, &mut decoder, &malformed),
            Err(ReplayError::InvalidInsert)
        );
        assert_eq!(
            doc.children(NodeId::from_raw(ROOT)),
            Some([text].as_slice())
        );
        assert_eq!(doc.text(text), Some(SURROGATE));
        // Same slot and atom ID can be used since the failed batch committed neither one.
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::DefineAtom, 8, "span".into(), 1),
                (Opcode::CreateElement, CHILD, 8.into(), 0),
            ],
        )
        .unwrap();
    }

    #[test]
    fn detaches_only_the_released_parent_references() {
        let (mut doc, mut decoder) = setup();
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateNode, CHILD, 11.into(), u32::MAX),
                (Opcode::CreateText, TEXT, SURROGATE.into(), 0),
                (Opcode::Insert, CHILD, TEXT.into(), 0),
            ],
        )
        .unwrap();
        let report = flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Release, CHILD, 0.into(), 0)],
        )
        .unwrap();
        assert_eq!(report.released, vec![NodeId::from_raw(CHILD)]);
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Release, TEXT, 0.into(), 0)],
        )
        .unwrap();
    }
    #[test]
    fn read_view_exposes_tree_links_raw_names_and_effective_listener_flags() {
        use oxreact_types::fragment::MirrorRead;
        let (mut doc, mut decoder) = setup();
        let tag = 8;
        let attr = 9;
        let xmlns = "http://www.w3.org/1999/xlink\0xlink:href";
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::DefineAtom, tag, "svg".into(), 1),
                (Opcode::DefineAtom, attr, xmlns.into(), 5),
                (Opcode::CreateElement, CHILD, tag.into(), 0),
                (Opcode::CreateText, TEXT, SURROGATE.into(), 0),
                (Opcode::Insert, ROOT, TEXT.into(), 0),
                (Opcode::Insert, ROOT, CHILD.into(), TEXT),
                (Opcode::Listeners, 0, 1.into(), 0),
                (Opcode::Listeners, ROOT, 2.into(), 0),
            ],
        )
        .unwrap();
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetAttr, 0, CHILD, attr, SURROGATE)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        let mirror: &dyn MirrorRead = &doc;
        let child = NodeId::from_raw(CHILD);
        let text = NodeId::from_raw(TEXT);
        let node = mirror.node(child).unwrap();
        assert_eq!(node.links.next, Some(text));
        assert_eq!(mirror.node(text).unwrap().links.prev, Some(child));
        assert_eq!(mirror.effective_listeners(child).bits(), 3);
        assert_eq!(node.attrs[0].value, SURROGATE);
        assert_eq!(
            mirror.atom(node.attrs[0].name).unwrap(),
            xmlns.encode_utf16().collect::<Vec<_>>()
        );

        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Remove, ROOT, CHILD.into(), 0)],
        )
        .unwrap();
        let mirror: &dyn MirrorRead = &doc;
        assert_eq!(mirror.node(text).unwrap().links.prev, None);
        assert_eq!(mirror.node(child).unwrap().links.next, None);
    }
    #[test]
    fn retains_template_content_as_an_inert_tree() {
        let (mut doc, mut decoder) = setup();
        let template = NodeId::from_raw(CHILD);
        let content = NodeId::from_raw(4);
        let text = NodeId::from_raw(TEXT);
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::DefineAtom, 0, 1, "template", 1)
            .unwrap();
        writer
            .record(Opcode::DefineAtom, 0, 2, "http://www.w3.org/1999/xhtml", 4)
            .unwrap();
        writer
            .record(Opcode::CreateElement, 0, template.raw(), 1, 2)
            .unwrap();
        writer
            .record(Opcode::CreateNode, 0, content.raw(), 11, template.raw())
            .unwrap();
        writer
            .record(Opcode::CreateText, 0, text.raw(), "inert", 0)
            .unwrap();
        writer
            .record(Opcode::Insert, 0, content.raw(), text.raw(), 0)
            .unwrap();
        writer
            .record(Opcode::Insert, 0, ROOT, template.raw(), 0)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();

        assert_eq!(
            doc.children(NodeId::from_raw(ROOT)),
            Some([template].as_slice())
        );
        assert_eq!(doc.children(template), Some([].as_slice()));
        assert_eq!(doc.template_content(template), Some(content));
        assert_eq!(doc.children(content), Some([text].as_slice()));
        assert_eq!(doc.node(content).unwrap().parent, None);
    }

    /// A host with a shadow root holding a slot, and two light children.
    fn shadow_fixture() -> (Document, BatchDecoder, [NodeId; 6]) {
        let (mut doc, mut decoder) = setup();
        let [host, root, slot, light, text, fallback] = [2, 3, 4, 5, 6, 7];
        let mut writer = BatchWriter::new();
        writer.record(Opcode::DefineAtom, 0, 1, "div", 1).unwrap();
        writer.record(Opcode::DefineAtom, 0, 2, "slot", 1).unwrap();
        writer
            .record(Opcode::DefineAtom, 0, 3, "http://www.w3.org/1999/xhtml", 4)
            .unwrap();
        writer.record(Opcode::CreateElement, 0, host, 1, 3).unwrap();
        writer.record(Opcode::Insert, 0, ROOT, host, 0).unwrap();
        writer
            .record(Opcode::CreateElement, 0, light, 1, 3)
            .unwrap();
        writer.record(Opcode::CreateText, 0, text, "x", 0).unwrap();
        writer.record(Opcode::Insert, 0, host, light, 0).unwrap();
        writer.record(Opcode::Insert, 0, host, text, 0).unwrap();
        writer
            .record(Opcode::AttachShadow, 0, root, host, 0)
            .unwrap();
        writer.record(Opcode::CreateElement, 0, slot, 2, 3).unwrap();
        writer
            .record(Opcode::CreateElement, 0, fallback, 1, 3)
            .unwrap();
        writer.record(Opcode::Insert, 0, root, slot, 0).unwrap();
        writer.record(Opcode::Insert, 0, slot, fallback, 0).unwrap();
        writer.record(Opcode::AssignSlot, 0, slot, 0, 0).unwrap();
        writer
            .record(Opcode::AssignSlot, 0, slot, light, 0)
            .unwrap();
        writer.record(Opcode::AssignSlot, 0, slot, text, 0).unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        let ids = [host, root, slot, light, text, fallback].map(NodeId::from_raw);
        (doc, decoder, ids)
    }

    #[test]
    fn shadow_roots_and_slots_form_the_flat_tree() {
        use oxreact_types::fragment::MirrorRead;
        let (mut doc, mut decoder, [host, root, slot, light, text, fallback]) = shadow_fixture();
        assert_eq!(doc.shadow_root(host), Some(root));
        assert_eq!(doc.shadow_host(root), Some(host));
        assert_eq!(doc.parent(root), None);
        assert_eq!(doc.containing_shadow_root(fallback), Some(root));
        assert!(doc.is_connected(fallback));
        assert_eq!(&*doc.flat_children(host), [slot]);
        assert_eq!(&*doc.flat_children(slot), [light, text]);
        assert_eq!(doc.flat_parent(light), Some(slot));
        assert_eq!(doc.flat_parent(slot), Some(host));
        assert_eq!(doc.assigned_slot(text), Some(slot));
        let mirror: &dyn MirrorRead = &doc;
        assert_eq!(mirror.node(root).unwrap().links.parent, Some(host));
        assert_eq!(mirror.node(light).unwrap().links.parent, Some(slot));

        // A node that leaves its host is no longer slotted, even before the
        // slot's list is resent.
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::Remove, host.raw(), light.raw().into(), 0)],
        )
        .unwrap();
        assert_eq!(doc.assigned_slot(light), None);
        assert_eq!(&*doc.flat_children(slot), [text]);
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::AssignSlot, slot.raw(), 0.into(), 0)],
        )
        .unwrap();
        assert_eq!(
            &*doc.flat_children(slot),
            [fallback],
            "an empty slot renders its fallback"
        );
        assert_eq!(doc.assigned_slot(text), None);
    }

    #[test]
    fn wide_slot_projects_assignments_in_order_after_reassignment() {
        let (mut doc, mut decoder, [host, shadow, slot, ..]) = shadow_fixture();
        let mut w = BatchWriter::new();
        w.record(Opcode::AssignSlot, 0, slot.raw(), 0, 0).unwrap();
        for id in 10..10_010 {
            w.record(Opcode::CreateText, 0, id, "x", 0).unwrap();
            w.record(Opcode::Insert, 0, host.raw(), id, 0).unwrap();
            w.record(Opcode::AssignSlot, 0, slot.raw(), id, 0).unwrap();
        }
        for batch in w.finish() {
            doc.apply_journal(&mut decoder, &batch).unwrap();
        }
        let start = std::time::Instant::now();
        let assigned = doc.assigned_nodes(slot);
        assert_eq!(assigned.len(), 10_000);
        for (i, &child) in assigned.iter().enumerate() {
            assert_eq!(child.raw() as usize, i + 10);
            assert_eq!(doc.assigned_slot(child), Some(slot));
        }
        eprintln!("10k slot children and their parents: {:?}", start.elapsed());
        let other = 10_010;
        flush(
            &mut doc,
            &mut decoder,
            &[
                (Opcode::CreateElement, other, 2.into(), 3),
                (Opcode::Insert, shadow.raw(), other.into(), 0),
                (Opcode::AssignSlot, other, 10.into(), 0),
                (Opcode::AssignSlot, other, 10.into(), 0),
            ],
        )
        .unwrap();
        assert_eq!(doc.assigned_nodes(slot).len(), 9_999);
        assert_eq!(doc.assigned_nodes(slot)[0].raw(), 11);
        assert_eq!(
            &*doc.assigned_nodes(NodeId::from_raw(other)),
            &[NodeId::from_raw(10)]
        );
    }

    #[test]
    fn shadow_records_reject_invalid_targets() {
        let (mut doc, mut decoder, [host, root, slot, light, text, _]) = shadow_fixture();
        let sheet = 9;
        flush(
            &mut doc,
            &mut decoder,
            &[(Opcode::CreateSheet, sheet, u32::MAX.into(), 0)],
        )
        .unwrap();
        for record in [
            (Opcode::AttachShadow, 8, host.raw().into(), 0),
            (Opcode::AttachShadow, 8, text.raw().into(), 0),
            (Opcode::AssignSlot, text.raw(), light.raw().into(), 0),
            (Opcode::AssignSlot, slot.raw(), root.raw().into(), 0),
            (Opcode::AdoptSheet, light.raw(), sheet.into(), 0),
            (Opcode::AdoptSheet, root.raw(), light.raw().into(), 0),
            (Opcode::Insert, light.raw(), root.raw().into(), 0),
            (Opcode::Insert, light.raw(), sheet.into(), 0),
        ] {
            assert!(
                flush(&mut doc, &mut decoder, &[record]).is_err(),
                "{record:?}"
            );
        }
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SheetInsert, 0, sheet, 0, "p { color: red }")
            .unwrap();
        writer
            .record(Opcode::AdoptSheet, 0, root.raw(), sheet, 0)
            .unwrap();
        doc.apply_journal(&mut decoder, &writer.finish()[0])
            .unwrap();
        assert_eq!(doc.adopted_sheets(root), [NodeId::from_raw(sheet)]);
        assert_eq!(doc.sheet_media(NodeId::from_raw(sheet)), Some(&[][..]));
        assert_eq!(doc.sheet_rules(sheet).unwrap().len(), 1);
    }

    #[test]
    fn hosts_and_shadow_roots_release_in_either_order() {
        for root_first in [false, true] {
            let (mut doc, mut decoder, [host, root, slot, light, text, fallback]) =
                shadow_fixture();
            flush(
                &mut doc,
                &mut decoder,
                &[(Opcode::Remove, ROOT, host.raw().into(), 0)],
            )
            .unwrap();
            let order = if root_first {
                [root, host]
            } else {
                [host, root]
            };
            for id in order.into_iter().chain([slot, light, text, fallback]) {
                flush(
                    &mut doc,
                    &mut decoder,
                    &[(Opcode::Release, id.raw(), 0.into(), 0)],
                )
                .unwrap();
            }
            assert!(!doc.contains(host) && !doc.contains(root));
        }
    }
}
