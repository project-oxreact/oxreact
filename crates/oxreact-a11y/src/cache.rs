// SPDX-License-Identifier: MIT
//! Active-document semantic cache. Layout can move an element without changing
//! its name or state. Reuse those properties while sampling fresh geometry.

use std::collections::{BTreeMap, BTreeSet};

use oxreact_mirror::Document;
use oxreact_types::{
    NodeId,
    a11y::accesskit::Node,
    journal::{Opcode, Record},
};
use style::{selector_parser::PseudoElement, values::specified::box_::DisplayOutside};

use crate::names::pseudo_text;

#[derive(Debug, Default)]
pub struct ProjectionCache {
    pub(crate) properties: BTreeMap<NodeId, Node>,
    styles: BTreeMap<NodeId, StyleInputs>,
    pub(crate) dependents: BTreeMap<NodeId, Vec<NodeId>>,
    dirty: BTreeSet<NodeId>,
    rescan: bool,
    pub pending: bool,
}

#[derive(Debug, PartialEq)]
struct StyleInputs {
    hidden: bool,
    invisible: bool,
    block: bool,
    before: String,
    after: String,
}

impl ProjectionCache {
    /// Called only after successful mirror replay. Re-index both sides of
    /// structural, ID, slot and ownership changes on the next projection.
    pub fn record(&mut self, record: &Record) {
        match record.op {
            Opcode::Listeners | Opcode::CanvasSubmit | Opcode::DefineAtom => return,
            Opcode::SetValue | Opcode::SetText | Opcode::SetState => {
                self.dirty.insert(NodeId::from_raw(record.a));
            }
            Opcode::SetPreedit
            | Opcode::SetSelection
            | Opcode::ScrollTo
            | Opcode::SetStyle
            | Opcode::SheetInsert
            | Opcode::SheetDelete
            | Opcode::AdoptSheet
            | Opcode::DocumentSelection
            | Opcode::FontFace
            | Opcode::CanvasSize => {}
            _ => self.rescan = true,
        }
        self.pending = true;
    }

    pub(crate) fn begin_pass(&mut self) {
        if self.rescan {
            self.styles.clear();
        }
    }

    pub(crate) fn sample_style(&mut self, doc: &Document, id: NodeId) {
        let css = doc.computed_style(id);
        let next = StyleInputs {
            hidden: css.as_ref().is_some_and(|s| s.get_display().is_none()),
            invisible: css.as_ref().is_some_and(|s| {
                *s.get_visibility() != style::computed_values::visibility::T::Visible
            }),
            block: css
                .as_ref()
                .is_some_and(|s| s.get_display().outside() == DisplayOutside::Block),
            before: pseudo_text(doc, id, PseudoElement::Before),
            after: pseudo_text(doc, id, PseudoElement::After),
        };
        if self.styles.get(&id) != Some(&next) {
            self.styles.insert(id, next);
            self.rescan = true;
        }
    }

    pub(crate) fn invalidate(&mut self, doc: &Document) {
        if self.rescan {
            self.properties.clear();
            self.dependents.clear();
        } else {
            let mut visited = BTreeSet::new();
            let mut pending: Vec<_> = self.dirty.iter().copied().collect();
            while let Some(id) = pending.pop() {
                if visited.insert(id) {
                    self.properties.remove(&id);
                    pending.extend(doc.flat_parent(id));
                    if let Some(readers) = self.dependents.get(&id) {
                        pending.extend(readers);
                    }
                }
            }
        }
        self.dirty.clear();
        self.rescan = false;
        self.pending = false;
    }
}
