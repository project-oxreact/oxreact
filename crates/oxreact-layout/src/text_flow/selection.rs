// SPDX-License-Identifier: MIT
//! Project document boundary points onto the shaped paragraphs of this layout.
use std::{cmp::Ordering, ops::Range};

use oxreact_mirror::Document;
use oxreact_types::{NodeId, Rect, fragment::FragmentId};

use super::{Caret, Flow, Flows};
use crate::LayoutEngine;

pub use oxreact_types::engine::Affinity;

/// One contiguous piece of rendered paragraph text, in document order.
/// Rectangles are in the unscrolled content coordinates of the flow fragment.
#[derive(Debug)]
pub struct SelectionSpan<'a> {
    pub node: NodeId,
    pub fragment: FragmentId,
    pub bytes: Range<usize>,
    pub text: &'a str,
    flow: &'a Flow,
    object: bool,
}

impl SelectionSpan<'_> {
    /// Materialize visual pieces only for paint; plain-text copy needs none.
    pub fn rects(&self) -> Vec<Rect> {
        let mut rects = Vec::new();
        self.pieces(&mut |_, rect| rects.push(rect));
        rects
    }
    pub(crate) fn pieces(&self, push: &mut impl FnMut(FragmentId, Rect)) {
        self.flow.pieces(self.bytes.clone(), self.object, push);
    }
}

/// Child slots on the path from the document to an endpoint, followed by its
/// offset. Lexicographic order puts (parent, i) immediately before child i.
pub(super) fn path(document: &Document, (mut node, offset): Caret) -> Option<Vec<u32>> {
    let len = document
        .text(node)
        .map(<[_]>::len)
        .or_else(|| document.children(node).map(<[_]>::len))?;
    if offset as usize > len {
        return None;
    }
    let mut slots = vec![offset];
    while node != document.root() {
        let parent = document.parent(node)?;
        let slot = document
            .children(parent)?
            .iter()
            .position(|child| *child == node)?;
        slots.push(slot as u32);
        node = parent;
    }
    slots.reverse();
    Some(slots)
}

/// Visit only the subtree between the two boundaries. Child indices include
/// comments and invisible elements even when those nodes supply no glyphs.
pub(super) fn visit_range(
    document: &Document,
    anchor: Caret,
    focus: Caret,
    mut visit: impl FnMut(NodeId, Range<u32>),
) {
    let (Some(mut lo), Some(mut hi)) = (path(document, anchor), path(document, focus)) else {
        return;
    };
    match lo.cmp(&hi) {
        Ordering::Greater => std::mem::swap(&mut lo, &mut hi),
        Ordering::Equal => return,
        Ordering::Less => {}
    }
    let mut pending = vec![(document.root(), lo.as_slice(), hi.as_slice())];
    while let Some((node, start, end)) = pending.pop() {
        if document.is_text(node) || document.children(node).is_some_and(|c| c.is_empty()) {
            let len = document.text(node).map_or(0, |value| value.len() as u32);
            visit(
                node,
                start.first().copied().unwrap_or(0)..end.first().copied().unwrap_or(len),
            );
            continue;
        }
        let children = document.children(node).unwrap_or_default();
        let first = start.first().map_or(0, |&i| i as usize);
        let limit = end
            .first()
            .map_or(children.len(), |&i| i as usize + usize::from(end.len() > 1));
        for index in (first..limit).rev() {
            let from = if index == first && start.len() > 1 {
                &start[1..]
            } else {
                &[]
            };
            let to = if index + 1 == limit && end.len() > 1 {
                &end[1..]
            } else {
                &[]
            };
            pending.push((children[index], from, to));
        }
    }
}

impl Flows {
    pub(crate) fn selection_spans(
        &mut self,
        document: &Document,
        anchor: Caret,
        focus: Caret,
    ) -> Vec<SelectionSpan<'_>> {
        self.prepare();
        let mut spans = Vec::new();
        let editing = super::selectability::editable_range(document, anchor, focus);
        visit_range(document, anchor, focus, |node, range| {
            if !super::selectability::selectable(document, node, editing) {
                return;
            }
            self.append_spans(node, range, !document.is_text(node), &mut spans);
        });
        spans
    }

    pub(super) fn append_spans<'a>(
        &'a self,
        node: NodeId,
        range: Range<u32>,
        whole_element: bool,
        out: &mut Vec<SelectionSpan<'a>>,
    ) {
        for &(_, flow, ref run) in self.runs(node) {
            let flow = &self.flows[flow as usize];
            let sources = &flow.sources[run.start as usize..run.end as usize];
            let first =
                sources.partition_point(|s| !whole_element && s.range.end_utf16 <= range.start);
            let last =
                sources.partition_point(|s| whole_element || s.range.start_utf16 < range.end);
            if first >= last || (!whole_element && range.is_empty()) {
                continue;
            }
            // Layout-only markers can interrupt a run of the same source node.
            let mut start = sources[first].byte as usize;
            let mut end = start;
            for source in &sources[first..last] {
                if source.byte as usize != end {
                    out.push(flow.selection_span(node, start..end));
                    start = source.byte as usize;
                }
                end = flow.end_of(source);
            }
            out.push(flow.selection_span(node, start..end));
        }
    }

    /// Whether nothing in the node's paragraph follows its text.
    pub(super) fn ends_paragraph(&self, node: NodeId) -> bool {
        self.runs(node).last().is_some_and(|(_, flow, run)| {
            run.end as usize == self.flows[*flow as usize].sources.len()
        })
    }

    fn leaf_caret(&self, node: NodeId, offset: u32, upstream: bool) -> Option<(FragmentId, Rect)> {
        let runs = self.runs(node);
        let mut iter = runs.iter();
        while let Some((_, index, run)) = if upstream {
            iter.next_back()
        } else {
            iter.next()
        } {
            let flow = &self.flows[*index as usize];
            let sources = &flow.sources[run.start as usize..run.end as usize];
            let byte = if upstream {
                let end = sources.partition_point(|s| s.range.start_utf16 < offset);
                end.checked_sub(1).map(|i| flow.end_of(&sources[i]))
            } else {
                let i = sources.partition_point(|s| s.range.end_utf16 <= offset);
                sources.get(i).map(|s| s.byte as usize)
            };
            if let Some(rect) = byte.and_then(|byte| flow.caret(byte, upstream)) {
                return Some((flow.fragment, rect));
            }
        }
        None
    }
}

impl Flow {
    fn selection_span(&self, node: NodeId, bytes: Range<usize>) -> SelectionSpan<'_> {
        let text = &self.text[bytes.clone()];
        let object = self
            .source(bytes.start)
            .is_some_and(|s| s.range.start_utf16 == s.range.end_utf16)
            && text == "\u{fffc}";
        SelectionSpan {
            node,
            fragment: self.fragment,
            text: if object { "" } else { text },
            bytes,
            flow: self,
            object,
        }
    }
}

impl LayoutEngine {
    /// Resolve an expanded range on the current layout, preserving hard breaks
    /// and visual pieces of mixed-direction or wrapped text.
    pub fn selection_spans(
        &mut self,
        document: &Document,
        anchor: (NodeId, u32),
        focus: (NodeId, u32),
    ) -> Vec<SelectionSpan<'_>> {
        self.flows.selection_spans(document, anchor, focus)
    }

    /// A collapsed position beside rendered text. Empty boxes and replaced
    /// elements have box geometry, so their caret is resolved by the caller.
    pub fn inline_caret(
        &mut self,
        document: &Document,
        point: (NodeId, u32),
        affinity: Affinity,
    ) -> Option<(FragmentId, Rect)> {
        self.flows.inline_caret(document, point, affinity)
    }
}

impl Flows {
    pub(crate) fn inline_caret(
        &mut self,
        document: &Document,
        point: Caret,
        affinity: Affinity,
    ) -> Option<(FragmentId, Rect)> {
        path(document, point)?;
        self.prepare();
        let (node, offset) = point;
        let upstream = affinity == Affinity::Upstream;
        for before in [upstream, !upstream] {
            if document.is_text(node) {
                if let Some(caret) = self.leaf_caret(node, offset, before) {
                    return Some(caret);
                }
                continue;
            }
            let children = document.children(node)?;
            let mut pending: Vec<_> = if before {
                children[..offset as usize].to_vec()
            } else {
                children[offset as usize..].iter().rev().copied().collect()
            };
            while let Some(leaf) = pending.pop() {
                if document.is_text(leaf) {
                    if let Some(caret) =
                        self.leaf_caret(leaf, if before { u32::MAX } else { 0 }, before)
                    {
                        return Some(caret);
                    }
                } else if !self.runs(leaf).is_empty() {
                    let (_, flow, run) = self.runs(leaf).first()?;
                    let flow = &self.flows[*flow as usize];
                    let source = &flow.sources[run.start as usize];
                    let byte = if before {
                        flow.end_of(source)
                    } else {
                        source.byte as usize
                    };
                    return flow.caret(byte, before).map(|rect| (flow.fragment, rect));
                } else if let Some(children) = document.children(leaf) {
                    if before {
                        pending.extend(children);
                    } else {
                        pending.extend(children.iter().rev());
                    }
                }
            }
        }
        None
    }
}
