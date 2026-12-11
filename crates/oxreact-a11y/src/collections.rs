// SPDX-License-Identifier: MIT
//! AccessKit indices belong to the projected reading order, after aria-owns.

use oxreact_types::a11y::accesskit::{Node, NodeId, Role};
use std::{collections::BTreeMap, ops::Range};

/// A sparse segment tree over column indices. An explicitly positioned cell
/// can overlap another span. Count covers so expiring one cannot open a hole
/// through the other. A full subtree is skipped in one step.
#[derive(Default)]
struct Columns {
    covers: usize,
    full: bool,
    halves: Option<Box<[Columns; 2]>>,
}

impl Columns {
    fn update(&mut self, bounds: Range<usize>, span: &Range<usize>, add: bool) {
        if span.end <= bounds.start || span.start >= bounds.end {
            return;
        }
        if span.start <= bounds.start && span.end >= bounds.end {
            if add {
                self.covers += 1;
            } else {
                self.covers -= 1;
            }
        } else {
            let mid = bounds.start.midpoint(bounds.end);
            let halves = self.halves.get_or_insert_with(Default::default);
            halves[0].update(bounds.start..mid, span, add);
            halves[1].update(mid..bounds.end, span, add);
            if !add && halves.iter().all(|h| h.covers == 0 && h.halves.is_none()) {
                self.halves = None;
            }
        }
        self.full =
            self.covers != 0 || self.halves.as_ref().is_some_and(|h| h[0].full && h[1].full);
    }

    fn first_free(&self, bounds: Range<usize>, from: usize) -> Option<usize> {
        if self.full || from >= bounds.end {
            return None;
        }
        let Some(halves) = &self.halves else {
            return Some(from.max(bounds.start));
        };
        let mid = bounds.start.midpoint(bounds.end);
        halves[0]
            .first_free(bounds.start..mid, from)
            .or_else(|| halves[1].first_free(mid..bounds.end, from))
    }
}

#[derive(Default)]
struct RowSpans {
    columns: Columns,
    endings: BTreeMap<usize, Vec<Range<usize>>>,
}

impl RowSpans {
    fn expire(&mut self, row: usize) {
        while self
            .endings
            .first_key_value()
            .is_some_and(|(&end, _)| end <= row)
        {
            let (_, spans) = self.endings.pop_first().unwrap();
            for span in spans {
                self.columns.update(0..usize::MAX, &span, false);
            }
        }
    }

    fn insert(&mut self, span: Range<usize>, until: usize) {
        if !span.is_empty() {
            self.columns.update(0..usize::MAX, &span, true);
            self.endings.entry(until).or_default().push(span);
        }
    }
}

fn members(
    nodes: &[(NodeId, Node)],
    index: &BTreeMap<NodeId, usize>,
    root: usize,
    accept: impl Fn(Role) -> bool,
) -> Vec<usize> {
    let mut pending = nodes[root].1.children().to_vec();
    pending.reverse();
    let mut result = Vec::new();
    while let Some(id) = pending.pop() {
        let i = index[&id];
        match nodes[i].1.role() {
            role if accept(role) => result.push(i),
            Role::GenericContainer | Role::Group | Role::RowGroup => {
                pending.extend(nodes[i].1.children().iter().rev())
            }
            _ => {}
        }
    }
    result
}

pub(crate) fn apply(nodes: &mut [(NodeId, Node)], declared_size: impl Fn(NodeId) -> Option<usize>) {
    let index: BTreeMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (*id, i))
        .collect();
    for i in 0..nodes.len() {
        match nodes[i].1.role() {
            Role::List | Role::ListBox | Role::TabList => {
                let items = members(nodes, &index, i, |r| {
                    matches!(r, Role::ListItem | Role::ListBoxOption | Role::Tab)
                });
                let mut size = items.len();
                for (position, item) in items.into_iter().enumerate() {
                    let pos = nodes[item].1.position_in_set().unwrap_or(position);
                    size = size
                        .max(pos.saturating_add(1))
                        .max(declared_size(nodes[item].0).unwrap_or(0));
                    nodes[item].1.set_position_in_set(pos);
                }
                nodes[i].1.set_size_of_set(size);
            }
            Role::Table | Role::Grid => {
                let rows = members(nodes, &index, i, |r| r == Role::Row);
                let mut columns = 0;
                let mut height = 0;
                let mut spans = RowSpans::default();
                for (r, row) in rows.into_iter().enumerate() {
                    let row_index = nodes[row].1.row_index().unwrap_or(r);
                    nodes[row].1.set_row_index(row_index);
                    height = height.max(row_index.saturating_add(1));
                    spans.expire(row_index);
                    let cells = members(nodes, &index, row, |r| {
                        matches!(
                            r,
                            Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader
                        )
                    });
                    let mut col = nodes[row].1.column_index().unwrap_or(0);
                    for cell in cells {
                        let node = &mut nodes[cell].1;
                        col = node.column_index().unwrap_or_else(|| {
                            spans
                                .columns
                                .first_free(0..usize::MAX, col)
                                .unwrap_or(usize::MAX)
                        });
                        let end = col.saturating_add(node.column_span().unwrap_or(1));
                        node.set_column_index(col);
                        if node.row_index().is_none() {
                            node.set_row_index(row_index);
                        }
                        if let Some(span) = node.row_span().filter(|n| *n > 1) {
                            spans.insert(col..end, row_index.saturating_add(span));
                        }
                        col = end;
                    }
                    columns = columns.max(col);
                }
                if nodes[i].1.row_count().is_none() {
                    nodes[i].1.set_row_count(height);
                }
                if nodes[i].1.column_count().is_none() {
                    nodes[i].1.set_column_count(columns);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_explicit_spans_expire_independently() {
        let mut spans = RowSpans::default();
        for (range, until) in [(1..6, 7), (3..8, 4), (8..usize::MAX, 5)] {
            spans.insert(range, until);
        }
        let free = |s: &RowSpans, col| s.columns.first_free(0..usize::MAX, col);
        assert_eq!(free(&spans, 0), Some(0));
        assert_eq!(free(&spans, 3), None);
        spans.expire(4);
        assert_eq!(free(&spans, 3), Some(6));
        spans.expire(7);
        assert_eq!(free(&spans, 1), Some(1));
        assert!(spans.columns.halves.is_none());
    }

    #[test]
    fn ten_thousand_spanning_cells_leave_the_next_column_available() {
        let mut table = Node::new(Role::Table);
        table.set_children([NodeId(1), NodeId(2), NodeId(3)]);
        let mut first = Node::new(Role::Row);
        first.set_children((4..10_004).map(NodeId).collect::<Vec<_>>());
        let mut second = Node::new(Role::Row);
        second.set_children([NodeId(10_004)]);
        let mut third = Node::new(Role::Row);
        third.set_children([NodeId(10_005)]);
        let mut nodes = vec![
            (NodeId(0), table),
            (NodeId(1), first),
            (NodeId(2), second),
            (NodeId(3), third),
        ];
        for i in 4..10_006 {
            let mut cell = Node::new(Role::Cell);
            if i < 10_004 {
                cell.set_row_span(2);
            }
            nodes.push((NodeId(i), cell));
        }
        let start = std::time::Instant::now();
        apply(&mut nodes, |_| None);
        eprintln!("10k spanning cells: {:?}", start.elapsed());
        for (i, (_, cell)) in nodes.iter().skip(4).take(10_001).enumerate() {
            assert_eq!(cell.column_index(), Some(i));
        }
        assert_eq!(nodes[10_005].1.column_index(), Some(0));
    }
}
