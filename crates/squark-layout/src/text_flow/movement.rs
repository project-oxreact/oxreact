// SPDX-License-Identifier: MIT
//! Navigation over the rendered text, indexed once for each retained layout.
use std::{collections::HashMap, ops::Range};

use squark_mirror::Document;
use squark_types::{
    NodeId,
    engine::{
        Affinity, CaretAlter, CaretDirection, CaretGranularity, CaretMove, CaretPosition,
        MovedCaret,
    },
};
use unicode_segmentation::UnicodeSegmentation;

use super::{Caret, Flows, position, selectability};
use crate::query::Geometry;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EditingPlatform {
    #[cfg_attr(target_os = "windows", default)]
    Windows,
    #[cfg_attr(target_os = "macos", default)]
    Mac,
    #[cfg_attr(not(any(target_os = "windows", target_os = "macos")), default)]
    Unix,
}

type Order = (usize, u64);

/// Entry and exit ranks let element child offsets compare with points deep
/// inside the child without rewalking the tree on each keystroke.
#[derive(Debug)]
struct OrderIndex(HashMap<NodeId, Range<usize>>);

impl OrderIndex {
    fn new(doc: &Document) -> Self {
        let mut order = HashMap::<NodeId, Range<usize>>::new();
        let mut stack = vec![(doc.root(), false)];
        let mut rank = 0;
        while let Some((node, exit)) = stack.pop() {
            if exit {
                order.get_mut(&node).unwrap().end = rank;
            } else {
                order.insert(node, rank..rank);
                stack.push((node, true));
                stack.extend(
                    doc.children(node)
                        .unwrap_or_default()
                        .iter()
                        .rev()
                        .map(|&child| (child, false)),
                );
            }
            rank += 1;
        }
        Self(order)
    }

    fn point(&self, doc: &Document, (node, offset): Caret) -> Option<Order> {
        let ranks = self.0.get(&node)?;
        if let Some(text) = doc.text(node) {
            return ((offset as usize) <= text.len())
                .then_some((ranks.start, u64::from(offset) + 1));
        }
        let children = doc.children(node)?;
        if offset as usize == children.len() {
            Some((ranks.end, 0))
        } else {
            Some((self.0.get(children.get(offset as usize)?)?.start, 0))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordKind {
    Space,
    Text,
    Punctuation,
}

#[derive(Debug)]
struct Unit {
    start: Caret,
    end: Caret,
    lo: Order,
    hi: Order,
    flow: usize,
    word: usize,
    kind: WordKind,
    block: NodeId,
    editable: bool,
    selectable: bool,
    rtl_block: bool,
}

#[derive(Debug)]
pub(super) struct Navigation {
    order: OrderIndex,
    units: Vec<Unit>,
}

#[derive(Clone, Copy)]
struct Edge {
    index: usize,
    end: bool,
}

impl Navigation {
    fn new(flows: &Flows, doc: &Document) -> Self {
        let order = OrderIndex::new(doc);
        let mut units = Vec::new();
        for (fid, flow) in flows.flows.iter().enumerate() {
            // Inline edges and generated bidi controls have no DOM characters.
            // Segment the joined stream so a mark boundary cannot split a word
            // or an extended grapheme.
            let mut text = String::new();
            let mut map = Vec::new();
            for source in &flow.sources {
                map.push((text.len(), source));
                text.push_str(&flow.text[source.byte as usize..flow.end_of(source)]);
            }
            let mut words = text.split_word_bound_indices().peekable();
            let mut word = 0;
            let mut kind = WordKind::Space;
            let mut styles = HashMap::new();
            for (offset, g) in text.grapheme_indices(true) {
                while let Some(&(at, part)) = words.peek()
                    && at <= offset
                {
                    let next = if part.chars().all(char::is_whitespace) {
                        WordKind::Space
                    } else if part.chars().any(char::is_alphanumeric) {
                        WordKind::Text
                    } else {
                        WordKind::Punctuation
                    };
                    if next != WordKind::Punctuation || next != kind {
                        word += 1;
                    }
                    kind = next;
                    words.next();
                }
                let first = map.partition_point(|m| m.0 < offset);
                let last = map.partition_point(|m| m.0 < offset + g.len()) - 1;
                let head = map[first].1;
                let tail = map[last].1;
                let (Some(start), Some(end)) =
                    (position(doc, head, false), position(doc, tail, true))
                else {
                    continue;
                };
                let (Some(lo), Some(hi)) = (order.point(doc, start), order.point(doc, end)) else {
                    continue;
                };
                let (block, editable, selectable) =
                    *styles.entry(head.range.node).or_insert_with(|| {
                        (
                            selectability::block(doc, head.range.node),
                            selectability::editable(doc, head.range.node),
                            selectability::selectable(doc, head.range.node, false),
                        )
                    });
                units.push(Unit {
                    start,
                    end,
                    lo,
                    hi,
                    flow: fid,
                    word,
                    kind,
                    block,
                    editable,
                    selectable,
                    rtl_block: flow.layout.is_rtl(),
                });
            }
        }
        units.sort_by_key(|u| u.lo);
        Self { order, units }
    }

    fn position(&self, edge: Edge) -> CaretPosition {
        let u = &self.units[edge.index];
        let (node, offset) = if edge.end { u.end } else { u.start };
        CaretPosition {
            node,
            offset,
            affinity: if edge.end {
                Affinity::Upstream
            } else {
                Affinity::Downstream
            },
        }
    }

    fn request(
        &self,
        doc: &Document,
        req: CaretMove,
        platform: EditingPlatform,
    ) -> Option<MovedCaret> {
        let from = self.order.point(doc, (req.from.node, req.from.offset))?;
        let anchor = self
            .order
            .point(doc, (req.anchor.node, req.anchor.offset))?;
        let scope = self.order.0.get(&req.scope.unwrap_or(doc.root()))?;
        if [from, anchor]
            .iter()
            .any(|p| p.0 < scope.start || p.0 > scope.end)
        {
            return None;
        }
        let limits = self.units.partition_point(|u| u.lo.0 < scope.start)
            ..self.units.partition_point(|u| u.lo.0 <= scope.end);
        let allowed = |i: usize| {
            limits.contains(&i)
                && if req.scope.is_some() {
                    self.units[i].editable
                } else {
                    self.units[i].selectable
                }
        };
        let after = self.units.partition_point(|u| u.hi <= from);
        let before = self.units.partition_point(|u| u.lo < from);
        let next = (after..limits.end).find(|&i| allowed(i));
        let prev = (limits.start..before).rev().find(|&i| allowed(i));
        let current = if req.from.affinity == Affinity::Upstream {
            prev.or(next)
        } else {
            next.or(prev)
        };
        let Some(current) = current else {
            return (req.scope == Some(req.from.node) && doc.children(req.from.node)?.is_empty())
                .then_some(MovedCaret {
                    focus: req.from,
                    x_hint: None,
                });
        };
        let rtl = self.units[current].rtl_block;
        let forward = match req.direction {
            CaretDirection::Forward | CaretDirection::Down => true,
            CaretDirection::Backward | CaretDirection::Up => false,
            CaretDirection::Right => !rtl,
            CaretDirection::Left => rtl,
        };
        let result = |focus| {
            Some(MovedCaret {
                focus,
                x_hint: None,
            })
        };
        if req.granularity == CaretGranularity::Character
            && req.alter == CaretAlter::Move
            && from != anchor
        {
            return result(if (anchor > from) == forward {
                req.anchor
            } else {
                req.from
            });
        }
        // A paragraph boundary and a noneditable island each contribute a
        // character stop even though neither has a character in the text run.
        if let (Some(p), Some(n)) = (prev, next)
            && p < n
        {
            let block_break = self.units[p].block != self.units[n].block;
            let skipped = n != p + 1;
            let at_edge = if forward {
                self.units[p].hi == from
            } else {
                self.units[n].lo == from
            };
            if at_edge
                && (block_break
                    && matches!(
                        req.granularity,
                        CaretGranularity::Character | CaretGranularity::Word
                    )
                    || skipped && req.granularity == CaretGranularity::Character)
            {
                return result(self.position(Edge {
                    index: if forward { n } else { p },
                    end: !forward,
                }));
            }
        }
        let edge = match req.granularity {
            CaretGranularity::Character => {
                let Some(i) = (if forward { next } else { prev }) else {
                    return result(req.from);
                };
                let unit = &self.units[i];
                let mut edge = Edge {
                    index: i,
                    end: forward,
                };
                // BR is represented by its parent's child slots, but a move
                // across it lands in adjacent text when it exists.
                if !doc.is_text(unit.start.0) {
                    let adjacent = if forward {
                        i.checked_add(1)
                    } else {
                        i.checked_sub(1)
                    };
                    if let Some(j) =
                        adjacent.filter(|&j| allowed(j) && self.units[j].flow == unit.flow)
                    {
                        edge = Edge {
                            index: j,
                            end: !forward,
                        };
                    }
                }
                edge
            }
            CaretGranularity::Word => {
                let Some(mut i) = (if forward { next } else { prev }) else {
                    return result(req.from);
                };
                let step = |i: usize| {
                    if forward {
                        i.checked_add(1)
                    } else {
                        i.checked_sub(1)
                    }
                };
                let neighbor = |i| {
                    step(i).filter(|&j| allowed(j) && self.units[j].block == self.units[i].block)
                };
                if self.units[i].kind == WordKind::Space {
                    while self.units[i].kind == WordKind::Space {
                        let Some(j) = neighbor(i) else {
                            return result(self.position(Edge {
                                index: i,
                                end: forward,
                            }));
                        };
                        i = j;
                    }
                    if forward && platform == EditingPlatform::Windows {
                        return result(self.position(Edge {
                            index: i,
                            end: false,
                        }));
                    }
                }
                while let Some(j) = neighbor(i)
                    && self.units[j].word == self.units[i].word
                    && self.units[j].flow == self.units[i].flow
                {
                    i = j;
                }
                if forward && platform == EditingPlatform::Windows {
                    let mut j = i;
                    while let Some(k) = neighbor(j) {
                        if self.units[k].kind != WordKind::Space {
                            if j != i {
                                return result(self.position(Edge {
                                    index: k,
                                    end: false,
                                }));
                            }
                            break;
                        }
                        j = k;
                    }
                }
                Edge {
                    index: i,
                    end: forward,
                }
            }
            _ => return None,
        };
        result(self.position(edge))
    }
}

impl Flows {
    pub(crate) fn move_caret(
        &mut self,
        geometry: &Geometry<'_>,
        platform: EditingPlatform,
        request: CaretMove,
    ) -> Option<MovedCaret> {
        if self.movement.is_none() {
            self.movement = Some(Navigation::new(self, geometry.document));
        }
        self.movement
            .as_ref()?
            .request(geometry.document, request, platform)
    }
}
