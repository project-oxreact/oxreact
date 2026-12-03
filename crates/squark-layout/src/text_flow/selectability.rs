// SPDX-License-Identifier: MIT
//! Used selection behavior for pointer defaults, highlight spans and plain text.
use squark_mirror::Document;
use squark_types::NodeId;
use style::values::specified::{box_::DisplayOutside, ui::UserSelect};

use super::{Caret, beside};
use crate::LayoutEngine;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionUnit {
    pub start: (NodeId, u32),
    pub end: (NodeId, u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Used {
    None(NodeId),
    Text,
    All(NodeId),
}

fn ancestors(document: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(Some(node), |&n| document.flat_parent(n))
}

pub(super) fn editable(document: &Document, node: NodeId) -> bool {
    ancestors(document, node)
        .find_map(|n| {
            let attr = document.attribute(n, "contenteditable")?;
            if attr.is_empty() {
                return Some(true);
            }
            let value = String::from_utf16_lossy(attr);
            if value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("plaintext-only") {
                Some(true)
            } else if value.eq_ignore_ascii_case("false") {
                Some(false)
            } else {
                None
            }
        })
        .unwrap_or(false)
}

/// The contiguous editable region stops at a false island or document root.
pub(crate) fn editing_host(document: &Document, node: NodeId) -> Option<NodeId> {
    ancestors(document, node)
        .take_while(|&n| editable(document, n))
        .filter(|&n| !document.is_text(n))
        .last()
}

fn used(document: &Document, node: NodeId, editing: bool) -> Used {
    if editing && editable(document, node) {
        return Used::Text;
    }
    let mut result = Used::Text;
    for n in ancestors(document, node) {
        let Some(css) = document.computed_style(n) else {
            continue;
        };
        match (css.get_user_select(), result) {
            (UserSelect::Auto, _) => {}
            (UserSelect::None, Used::Text | Used::None(_)) => result = Used::None(n),
            (UserSelect::All, Used::Text | Used::All(_)) => result = Used::All(n),
            _ => break,
        }
    }
    result
}

pub(super) fn selectable(document: &Document, node: NodeId, editing: bool) -> bool {
    let mut styles = ancestors(document, node).filter_map(|n| document.computed_style(n));
    styles
        .next()
        .is_some_and(|css| *css.get_visibility() == style::computed_values::visibility::T::Visible)
        && !matches!(used(document, node, editing), Used::None(_))
}

pub(super) fn editable_range(document: &Document, anchor: Caret, focus: Caret) -> bool {
    editable(document, anchor.0) && editable(document, focus.0)
}

pub(super) fn block(document: &Document, node: NodeId) -> NodeId {
    ancestors(document, node)
        .find(|&n| {
            document
                .computed_style(n)
                .is_some_and(|css| css.get_display().outside() == DisplayOutside::Block)
        })
        .unwrap_or(document.root())
}

impl LayoutEngine {
    /// Selection default at a resolved hit. Pointer event targeting and the
    /// public caretPositionFromPoint geometry query use the original hit.
    pub fn selection_unit(
        &mut self,
        document: &Document,
        hit: NodeId,
        point: Caret,
        anchor: Option<Caret>,
    ) -> Option<SelectionUnit> {
        let point_path = super::selection::path(document, point)?;
        if !document.is_connected(hit) {
            return None;
        }
        let editing = editable(document, anchor.unwrap_or(point).0);
        let behavior = match used(document, hit, editing) {
            Used::Text if ancestors(document, point.0).any(|n| n == hit) => {
                used(document, point.0, editing)
            }
            behavior => behavior,
        };
        match behavior {
            Used::Text => Some(SelectionUnit {
                start: point,
                end: point,
            }),
            Used::None(root) => {
                let anchor = anchor?;
                let anchor_path = super::selection::path(document, anchor)?;
                let after = anchor_path < point_path;
                // A selectable descendant may have started this drag inside
                // the excluded ancestor. Stop at the hit branch in that case.
                let mut excluded = hit;
                for n in ancestors(document, hit) {
                    if ancestors(document, anchor.0).any(|a| a == n) {
                        break;
                    }
                    excluded = n;
                    if n == root {
                        break;
                    }
                }
                let edge = beside(document, excluded, after)?;
                Some(SelectionUnit {
                    start: edge,
                    end: edge,
                })
            }
            Used::All(root) => {
                let end = document.children(root)?.len() as u32;
                let mut first = None;
                let mut last = None;
                self.flows.prepare();
                super::selection::visit_range(document, (root, 0), (root, end), |node, _| {
                    if !selectable(document, node, editing) {
                        return;
                    }
                    for &(_, idx, ref run) in self.flows.runs(node) {
                        let flow = &self.flows.flows[idx as usize];
                        let sources = &flow.sources[run.start as usize..run.end as usize];
                        if first.is_none() {
                            first = super::position(document, &sources[0], false);
                        }
                        last = super::position(document, sources.last().unwrap(), true);
                    }
                });
                Some(SelectionUnit {
                    start: first.or_else(|| beside(document, root, false))?,
                    end: last.or_else(|| beside(document, root, true))?,
                })
            }
        }
    }

    /// Plain-text projection used by document copy. Soft wraps have no DOM
    /// break. Block transitions and selected BRs contribute real newlines.
    pub fn selection_text(&mut self, document: &Document, anchor: Caret, focus: Caret) -> String {
        let mut text = String::new();
        let mut previous = None;
        for span in self.selection_spans(document, anchor, focus) {
            if span.text.is_empty() {
                continue;
            }
            let owner = block(document, span.node);
            if let Some(prev) = previous
                && prev != owner
            {
                let breaks = if [prev, owner]
                    .iter()
                    .any(|&n| document.html_element(n) == Some("p"))
                {
                    2
                } else {
                    1
                };
                let trailing = text.bytes().rev().take_while(|&b| b == b'\n').count();
                for _ in trailing..breaks {
                    text.push('\n');
                }
            }
            text.push_str(span.text);
            previous = Some(owner);
        }
        text
    }
}
