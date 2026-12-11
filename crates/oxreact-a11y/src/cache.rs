// SPDX-License-Identifier: MIT
//! Active-document semantic cache. Layout can move an element without changing
//! its name or state. Reuse those properties while sampling fresh geometry.

use std::collections::{BTreeMap, BTreeSet};

use oxreact_mirror::Document;
use oxreact_types::{NodeId, a11y::accesskit::Node};
use style::{selector_parser::PseudoElement, values::specified::box_::DisplayOutside};

use crate::names::pseudo_text;

#[derive(Debug, Default)]
pub struct ProjectionCache {
    pub(crate) properties: BTreeMap<NodeId, Node>,
    styles: BTreeMap<NodeId, StyleInputs>,
    pub(crate) dependents: BTreeMap<NodeId, BTreeSet<NodeId>>,
    dirty: BTreeSet<NodeId>,
    rescan: bool,
    restyled: BTreeSet<NodeId>,
    styles_initialized: bool,
    pub pending: bool,
    pub measure_timings: bool,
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
    pub fn apply_changes(&mut self, changes: oxreact_mirror::AccessibilityChanges) {
        self.dirty.extend(changes.nodes);
        self.restyled.extend(changes.restyled);
        for id in changes.released {
            self.styles.remove(&id);
            self.restyled.remove(&id);
        }
        self.rescan |= changes.rebuild_scope;
        self.pending |= changes.pending;
    }

    /// First activation samples the document. Subsequent traversals report the
    /// elements Stylo visited, including siblings affected by a structural edit.
    pub(crate) fn refresh_styles(&mut self, doc: &Document) -> bool {
        let initial = !self.styles_initialized;
        self.styles_initialized = true;
        for id in std::mem::take(&mut self.restyled) {
            self.sample_style(doc, id);
        }
        initial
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

    /// A native field value can also contribute to an ancestor or to a
    /// referenced label. Those edits must run ordinary dependency propagation.
    pub fn independent_field(&self, doc: &Document, id: NodeId) -> bool {
        !std::iter::successors(Some(id), |&n| doc.flat_parent(n)).any(|n| {
            self.dependents.contains_key(&n)
                || n != id
                    && (crate::roles::name_from_content(crate::roles::role(doc, n))
                        || matches!(
                            doc.html_element(n),
                            Some("label" | "legend" | "figcaption" | "caption")
                        ))
        })
    }

    pub fn invalidate(&mut self, doc: &Document) {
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
