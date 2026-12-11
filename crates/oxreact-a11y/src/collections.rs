// SPDX-License-Identifier: MIT
//! AccessKit indices belong to the projected reading order, after aria-owns.

use oxreact_types::a11y::accesskit::{Node, NodeId, Role};
use std::collections::BTreeMap;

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
                let mut spans: Vec<(std::ops::Range<usize>, usize)> = Vec::new();
                for (r, row) in rows.into_iter().enumerate() {
                    let row_index = nodes[row].1.row_index().unwrap_or(r);
                    nodes[row].1.set_row_index(row_index);
                    height = height.max(row_index.saturating_add(1));
                    spans.retain(|(_, until)| *until > row_index);
                    let cells = members(nodes, &index, row, |r| {
                        matches!(
                            r,
                            Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader
                        )
                    });
                    let mut col = nodes[row].1.column_index().unwrap_or(0);
                    for cell in cells {
                        let node = &mut nodes[cell].1;
                        while let Some((span, _)) = spans.iter().find(|(p, _)| p.contains(&col)) {
                            col = span.end;
                        }
                        col = node.column_index().unwrap_or(col);
                        let end = col.saturating_add(node.column_span().unwrap_or(1));
                        node.set_column_index(col);
                        if node.row_index().is_none() {
                            node.set_row_index(row_index);
                        }
                        if let Some(span) = node.row_span().filter(|n| *n > 1) {
                            spans.push((col..end, row_index.saturating_add(span)));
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
