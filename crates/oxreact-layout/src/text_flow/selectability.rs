// SPDX-License-Identifier: MIT
//! Used selection behavior for pointer defaults, highlight spans and plain text.
use oxreact_mirror::Document;
use oxreact_types::NodeId;
use style::values::specified::{
    box_::{DisplayInside, DisplayOutside},
    ui::UserSelect,
};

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

/// The position in its parent just before or after an element.
pub(crate) fn beside_element(document: &Document, node: NodeId, after: bool) -> Option<Caret> {
    beside(document, node, after)
}

/// The outermost element on the way from `hit` down to `node` whose
/// editability differs from the hit box's.
pub(crate) fn boundary_child(document: &Document, hit: NodeId, node: NodeId) -> Option<NodeId> {
    let outer = editable(document, hit);
    let mut boundary = None;
    for n in ancestors(document, node) {
        if n == hit {
            return boundary;
        }
        if !document.is_text(n) && editable(document, n) != outer {
            boundary = Some(n);
        }
    }
    None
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
    /// The plain text of a document selection, as Chromium's `TextIterator`
    /// produces it for `Selection.toString()` and copy: the rendered text
    /// with its collapsed white space, a newline for each `<br>` and block
    /// boundary, a second one after a paragraph and a tab between cells.
    pub fn selection_text(&mut self, document: &Document, anchor: Caret, focus: Caret) -> String {
        let (Some(mut lo), Some(mut hi)) = (
            super::selection::path(document, anchor),
            super::selection::path(document, focus),
        ) else {
            return String::new();
        };
        match lo.cmp(&hi) {
            std::cmp::Ordering::Greater => std::mem::swap(&mut lo, &mut hi),
            std::cmp::Ordering::Equal => return String::new(),
            std::cmp::Ordering::Less => {}
        }
        self.flows.prepare();
        let mut text = PlainText::default();
        let mut pending = vec![Step::Enter(document.root(), Some(&lo[..]), Some(&hi[..]))];
        let editing = editable_range(document, anchor, focus);
        while let Some(step) = pending.pop() {
            match step {
                Step::Exit(node) => {
                    if is_block(document, node) {
                        let paragraph = document.html_element(node) == Some("p");
                        text.line_break(if paragraph { 2 } else { 1 });
                    }
                }
                // `start` and `end` are the rest of a boundary's path when
                // that boundary lies inside this node.
                Step::Enter(node, start, end) => {
                    if document.is_text(node) {
                        if selectable(document, node, editing) {
                            let len = document.text(node).map_or(0, |value| value.len() as u32);
                            let from = start.and_then(|p| p.first()).map_or(0, |&i| i);
                            let to = end.and_then(|p| p.first()).map_or(len, |&i| i);
                            self.push_text(document, node, from..to, false, &mut text);
                        }
                        continue;
                    }
                    let css = document.computed_style(node);
                    if css.as_ref().is_some_and(|css| css.get_display().is_none()) {
                        continue;
                    }
                    drop(css);
                    if start.is_none() {
                        if is_block(document, node) {
                            text.line_break(1);
                        } else if follows_cell(document, node) {
                            text.tab();
                        }
                    }
                    match document.html_element(node) {
                        Some("br") => {
                            if start.is_none() && selectable(document, node, editing) {
                                self.push_text(document, node, 0..0, true, &mut text);
                            }
                        }
                        // Their content is not part of the document's text.
                        Some(
                            "audio" | "canvas" | "embed" | "iframe" | "input" | "object" | "select"
                            | "textarea" | "video",
                        ) => {}
                        _ => {
                            let children = document.children(node).unwrap_or_default();
                            // A range that starts after a box's content
                            // still crosses the break at its end.
                            if let Some(&[offset]) = start
                                && offset as usize == children.len()
                                && children.iter().any(|&child| self.renders(document, child))
                            {
                                text.started = true;
                            }
                            // A path of one slot is an offset between children;
                            // a longer one continues into that child.
                            let first = start.and_then(|p| p.first()).map_or(0, |&i| i as usize);
                            let limit = end.map_or(children.len(), |p| {
                                p.first().map_or(0, |&i| i as usize) + usize::from(p.len() > 1)
                            });
                            if end.is_some_and(|p| p.len() == 1) {
                                text.continues = children[limit.min(children.len())..]
                                    .iter()
                                    .any(|&child| self.renders(document, child));
                            }
                            for index in (first..limit.min(children.len())).rev() {
                                let from = start.filter(|p| index == first && p.len() > 1);
                                let to = end.filter(|p| index + 1 == limit && p.len() > 1);
                                if to.is_none() {
                                    pending.push(Step::Exit(children[index]));
                                }
                                pending.push(Step::Enter(
                                    children[index],
                                    from.map(|p| &p[1..]),
                                    to.map(|p| &p[1..]),
                                ));
                            }
                        }
                    }
                }
            }
        }
        text.finish()
    }

    fn renders(&self, document: &Document, node: NodeId) -> bool {
        if document.is_text(node) {
            !self.flows.runs(node).is_empty()
        } else {
            document
                .computed_style(node)
                .is_some_and(|css| !css.get_display().is_none())
        }
    }

    fn push_text(
        &mut self,
        document: &Document,
        node: NodeId,
        range: std::ops::Range<u32>,
        line_break: bool,
        text: &mut PlainText,
    ) {
        if self.flows.runs(node).is_empty() {
            return;
        }
        let mut spans = Vec::new();
        self.flows
            .append_spans(node, range, !document.is_text(node), &mut spans);
        text.flush();
        for span in spans {
            text.output.push_str(span.text);
        }
        // A `<br>` that ends its paragraph only holds the line open.
        text.final_break = line_break && self.flows.ends_paragraph(node);
    }
}

enum Step<'a> {
    Enter(NodeId, Option<&'a [u32]>, Option<&'a [u32]>),
    Exit(NodeId),
}

#[derive(Default)]
struct PlainText {
    output: String,
    /// Some rendered content came before, even an empty piece of text.
    started: bool,
    /// Trailing newlines the next content needs.
    breaks: usize,
    /// The last content is a `<br>` at the end of its paragraph.
    final_break: bool,
    /// The range ends before more rendered content.
    continues: bool,
}

impl PlainText {
    fn trailing_breaks(&self) -> usize {
        self.output
            .bytes()
            .rev()
            .take_while(|&b| b == b'\n')
            .count()
    }

    fn line_break(&mut self, count: usize) {
        if !self.started {
            return;
        }
        // The extra line after a paragraph adds to a break already there,
        // once the range has some text.
        let count = if count == 2 && !self.output.is_empty() {
            2
        } else {
            usize::from(self.trailing_breaks() == 0)
        };
        self.breaks = self.breaks.max(count);
    }

    fn flush(&mut self) {
        let missing = self.breaks.saturating_sub(self.trailing_breaks());
        self.output.extend(std::iter::repeat_n('\n', missing));
        self.breaks = 0;
        self.started = true;
        self.final_break = false;
    }

    fn tab(&mut self) {
        if self.started {
            self.flush();
            self.output.push('\t');
        }
    }

    fn finish(mut self) -> String {
        if self.continues {
            let missing = self.breaks.saturating_sub(self.trailing_breaks());
            self.output.extend(std::iter::repeat_n('\n', missing));
        } else if self.final_break && self.output.ends_with('\n') {
            self.output.pop();
        }
        self.output
    }
}

fn is_block(document: &Document, node: NodeId) -> bool {
    if matches!(document.html_element(node), None | Some("body" | "html")) {
        return false;
    }
    document.computed_style(node).is_some_and(|css| {
        let display = css.get_display();
        !css.get_box().position.is_absolutely_positioned()
            && !css.get_box().float.is_floating()
            && (matches!(
                display.outside(),
                DisplayOutside::Block | DisplayOutside::TableCaption
            ) || display.inside() == DisplayInside::TableRow)
    })
}

fn is_cell(document: &Document, node: NodeId) -> bool {
    document
        .computed_style(node)
        .is_some_and(|css| css.get_display().inside() == DisplayInside::TableCell)
}

fn follows_cell(document: &Document, node: NodeId) -> bool {
    is_cell(document, node)
        && document.parent(node).is_some_and(|parent| {
            document
                .children(parent)
                .unwrap_or_default()
                .iter()
                .take_while(|&&sibling| sibling != node)
                .any(|&sibling| is_cell(document, sibling))
        })
}
