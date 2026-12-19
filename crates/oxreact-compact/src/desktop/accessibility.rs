// SPDX-License-Identifier: MIT
//! Project the live AccessKit snapshot in CSS coordinates for both drivers.
use super::{Result, scene::Document};
use accesskit::{Action, Affine, Node, NodeId};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn links(nodes: &[NodeId]) -> Vec<String> {
    nodes.iter().map(|id| id.0.to_string()).collect()
}

fn entry(id: NodeId, n: &Node, transform: Affine, focused: bool) -> Value {
    let bounds = n.bounds().map(|r| {
        let r = transform.transform_rect_bbox(r);
        json!({"x":r.x0,"y":r.y0,"width":r.width(),"height":r.height()})
    });
    let actions = [
        Action::Focus,
        Action::Blur,
        Action::Click,
        Action::Expand,
        Action::Collapse,
        Action::SetValue,
        Action::Increment,
        Action::Decrement,
        Action::SetTextSelection,
        Action::ReplaceSelectedText,
        Action::ScrollIntoView,
        Action::SetScrollOffset,
        Action::ScrollToPoint,
        Action::ScrollLeft,
        Action::ScrollRight,
        Action::ScrollUp,
        Action::ScrollDown,
        Action::ShowContextMenu,
    ]
    .into_iter()
    .filter(|a| n.supports_action(*a))
    .map(|a| format!("{a:?}"))
    .collect::<Vec<_>>();
    let mut data = json!({
        "id":id.0.to_string(),"children":links(n.children()),"role":format!("{:?}",n.role()),
        "authorId":n.author_id(),"name":n.label(),"value":n.value(),"description":n.description(),
        "focused":focused,"focusable":n.supports_action(Action::Focus),"actions":actions,"bounds":bounds,
        "controls":links(n.controls()),"details":links(n.details()),"labelledBy":links(n.labelled_by()),
        "describedBy":links(n.described_by()),"activeDescendant":n.active_descendant().map(|id|id.0.to_string()),
        "disabled":n.is_disabled(),"expanded":n.is_expanded(),"selected":n.is_selected(),
        "checked":n.toggled().map(|t|format!("{t:?}")),"invalid":n.invalid().map(|i|format!("{i:?}")),
        "readonly":n.is_read_only(),"required":n.is_required(),"level":n.level().map(|l|l+1),
        "modal":n.is_modal(),"busy":n.is_busy(),"atomic":n.is_live_atomic(),"live":n.live().map(|l|format!("{l:?}")),
        "numericValue":n.numeric_value(),"min":n.min_numeric_value(),"max":n.max_numeric_value(),"url":n.url(),
        "setSize":n.size_of_set(),"positionInSet":n.position_in_set(),
    });
    if let Some(sel) = n.text_selection() {
        let position = |p: accesskit::TextPosition| json!({"run":p.node.0.to_string(),"index":p.character_index});
        data["selection"] = json!({"anchor":position(sel.anchor),"focus":position(sel.focus)});
    }
    if n.role() == accesskit::Role::TextRun {
        data["characterLengths"] = json!(n.character_lengths());
        data["wordStarts"] = json!(n.word_starts());
        data["direction"] = json!(n.text_direction().map(|v| format!("{v:?}")));
    }
    if n.scroll_x().is_some() || n.scroll_y().is_some() {
        data["scroll"] = json!({"x":n.scroll_x(),"minX":n.scroll_x_min(),"maxX":n.scroll_x_max(),
            "y":n.scroll_y(),"minY":n.scroll_y_min(),"maxY":n.scroll_y_max()});
    }
    data
}

pub(super) fn dump(document: &Document) -> Result<Value> {
    let tree = document.doc.bridge().accessibility()?;
    let mut by_id: BTreeMap<_, _> = tree.nodes.into_iter().collect();
    let mut nodes = Vec::with_capacity(by_id.len());
    let mut stack = vec![(tree.root, Affine::IDENTITY)];
    while let Some((id, parent)) = stack.pop() {
        let node = by_id.remove(&id).ok_or("inconsistent AccessKit snapshot")?;
        let transform = if id == tree.root {
            parent
        } else {
            parent * node.transform().copied().unwrap_or(Affine::IDENTITY)
        };
        stack.extend(
            node.children()
                .iter()
                .rev()
                .map(|child| (*child, transform)),
        );
        let mut data = entry(id, &node, transform, tree.focus == Some(id));
        data["relevant"] = json!(tree.live_relevant.get(&id));
        nodes.push(data);
    }
    Ok(
        json!({"nodes":nodes,"root":tree.root.0.to_string(),"focus":tree.focus.unwrap_or(tree.root).0.to_string()}),
    )
}
