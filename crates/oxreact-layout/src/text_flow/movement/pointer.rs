// SPDX-License-Identifier: MIT
use super::{Edge, Flows, Geometry};
use oxreact_types::engine::{Affinity, CaretPosition, HitSelection, PointerUnit};

impl Flows {
    /// A word click expands the insertion position to the segment on its
    /// right in DOM order. A paragraph click includes its terminating break.
    pub(crate) fn enclosing_unit(
        &mut self,
        geometry: &Geometry<'_>,
        caret: CaretPosition,
        unit: PointerUnit,
        host: Option<oxreact_types::NodeId>,
    ) -> Option<HitSelection> {
        let nav = self.navigation(geometry);
        let units = &nav.units;
        let rank = nav
            .order
            .point(geometry.document, (caret.node, caret.offset))?;
        let eligible = |i: usize| {
            units.get(i).is_some_and(|u| {
                if host.is_some() {
                    u.host == host
                } else {
                    u.selectable
                }
            })
        };
        let next = units.partition_point(|u| u.hi <= rank);
        let prev = units.partition_point(|u| u.lo < rank).checked_sub(1);
        let previous = prev.filter(|&i| eligible(i));
        let following = eligible(next).then_some(next);
        let previous_edge = previous.filter(|&i| units[i].hi == rank);
        let pos = |i, end| nav.position(Edge { index: i, end });
        let block_break = |i: usize, j: usize| {
            let block = units[j].block;
            if units[i].block == block {
                return None;
            }
            // A block transition selects up to the beginning of the next
            // paragraph, including the implicit newline copied by Chromium.
            Some(CaretPosition {
                node: block,
                offset: 0,
                affinity: Affinity::Downstream,
            })
        };
        let paragraph_end = previous_edge
            .zip(following)
            .and_then(|(i, j)| block_break(i, j).map(|end| (i, end)));
        if unit == PointerUnit::Word
            && let Some((i, end)) = paragraph_end
        {
            return Some(HitSelection {
                start: pos(i, true),
                end,
            });
        }
        // A caret in an empty block has no word or paragraph on this line.
        // A double click there must not expand into an adjacent block.
        let block = super::selectability::block(geometry.document, caret.node);
        let following = following.filter(|&i| units[i].block == block);
        let previous = previous.filter(|&i| units[i].block == block);
        let i = if let Some((i, _)) = paragraph_end {
            Some(i)
        } else if caret.affinity == Affinity::Upstream {
            previous_edge.or(following)
        } else {
            following.or(previous)
        }?;
        let same = |j: usize| {
            eligible(j) && units[j].flow == units[i].flow && units[j].block == units[i].block
        };
        let mut first = i;
        let mut last = i;
        match unit {
            PointerUnit::Character => {
                return Some(HitSelection {
                    start: caret,
                    end: caret,
                });
            }
            PointerUnit::Word => {
                let in_word = |j: usize| {
                    same(j)
                        && units[j].word == units[i].word
                        && !units[j].newline
                        && !units[i].newline
                };
                while first > 0 && in_word(first - 1) {
                    first -= 1;
                }
                while in_word(last + 1) {
                    last += 1;
                }
            }
            PointerUnit::Paragraph => {
                while first > 0 && same(first - 1) && !units[first - 1].newline {
                    first -= 1;
                }
                while !units[last].newline && same(last + 1) {
                    last += 1;
                }
            }
        }
        let mut end = pos(last, true);
        if unit == PointerUnit::Paragraph
            && !units[last].newline
            && eligible(last + 1)
            && let Some(boundary) = block_break(last, last + 1)
        {
            end = boundary;
        }
        Some(HitSelection {
            start: pos(first, false),
            end,
        })
    }
}
