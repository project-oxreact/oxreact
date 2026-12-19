// SPDX-License-Identifier: MIT
//! A window has one AccessKit ID space. Frame roots are children of their
//! exposed iframe owner. Only the focused embedding chain can publish focus.
use super::*;
use accesskit::{Affine, Rect, TreeId};
use oxreact_types::{DocumentNode, a11y::A11yNode};

// Only the iframe's CSS plane crosses the document boundary. Keep an affine
// transform on the subtree root where possible (including rotated text runs).
fn place(tree: &mut AccessibleDocument, size: Size, matrix: oxreact_paint::Matrix) {
    let m = matrix;
    for (id, node) in &mut tree.nodes {
        if *id == tree.root {
            node.set_clips_children();
            node.set_bounds(Rect::new(0., 0., size.width.into(), size.height.into()));
        }
    }
    if m[0][3] == 0. && m[1][3] == 0. && m[3][3] > 0. {
        let transform = Affine::new(
            [m[0][0], m[0][1], m[1][0], m[1][1], m[3][0], m[3][1]]
                .map(|x| f64::from(x) / f64::from(m[3][3])),
        );
        if let Some((_, root)) = tree.nodes.iter_mut().find(|(id, _)| *id == tree.root) {
            root.set_transform(transform * root.transform().copied().unwrap_or(Affine::IDENTITY));
        }
    } else {
        // AccessKit cannot represent perspective. Project the bounds into
        // the parent coordinate space instead of publishing a false affine.
        let mut transforms = BTreeMap::new();
        let by_id: BTreeMap<_, _> = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
        let mut pending = vec![(tree.root, Affine::IDENTITY)];
        while let Some((id, parent)) = pending.pop() {
            let Some(node) = by_id.get(&id) else { continue };
            let local = parent * node.transform().copied().unwrap_or(Affine::IDENTITY);
            transforms.insert(id, local);
            pending.extend(node.children().iter().map(|id| (*id, local)));
        }
        for (id, node) in &mut tree.nodes {
            node.clear_transform();
            if let (Some(bounds), Some(transform)) = (node.bounds(), transforms.get(id)) {
                let rect = transform.transform_rect_bbox(bounds);
                let local = oxreact_types::Rect::new(
                    rect.x0 as f32,
                    rect.y0 as f32,
                    rect.width() as f32,
                    rect.height() as f32,
                );
                if let Some(projected) = oxreact_paint::project_bounds(local, matrix) {
                    node.set_bounds(Rect::new(
                        projected.origin.x.into(),
                        projected.origin.y.into(),
                        projected.max_x().into(),
                        projected.max_y().into(),
                    ));
                } else {
                    node.clear_bounds();
                }
            }
        }
    }
}

impl Bridge {
    pub fn accessibility(&self) -> Result<AccessibleDocument, String> {
        self.layout()?;
        let ids = self.0.borrow().ids.clone();
        self.project(&mut ids.borrow_mut())
    }

    fn project(&self, ids: &mut A11yNodeIds) -> Result<AccessibleDocument, String> {
        let doc = self.document_id();
        let mut tree = self
            .engine(|engine, _| engine.project_accessibility(doc, ids))
            .map_err(message)?;
        let children = self.0.borrow().frame.children.clone();
        if children.is_empty() {
            return Ok(tree);
        }
        let mut subtrees = Vec::new();
        for (id, node) in &mut tree.nodes {
            let Some(A11yNode::Dom(owner)) = ids.resolve(TreeId::ROOT, *id) else {
                continue;
            };
            let Some(child) = children.get(&owner.node) else {
                continue;
            };
            let Some(frame) = self
                .engine(|engine, _| Ok(engine.intersection_embedding(owner.node)))
                .map_err(message)?
            else {
                continue;
            };
            let Some(rect) = frame.viewport else { continue };
            let mut nested = child.project(ids)?;
            place(&mut nested, rect.size, frame.to_parent);
            node.set_clips_children();
            node.push_child(nested.root);
            if tree.focus == Some(*id) {
                tree.focus = nested.focus.or(Some(nested.root));
            }
            tree.live_relevant.extend(nested.live_relevant);
            subtrees.extend(nested.nodes);
        }
        tree.nodes.extend(subtrees);
        Ok(tree)
    }

    pub fn accessibility_node(&self, id: accesskit::NodeId) -> Option<DocumentNode> {
        // Always revalidate the entire owner chain before acting on a delayed
        // platform event, even when no new tree was published yet.
        let active = self.accessibility().ok()?;
        if !active.nodes.iter().any(|(node, _)| *node == id) {
            return None;
        }
        match self.0.borrow().ids.borrow().resolve(TreeId::ROOT, id)? {
            A11yNode::Dom(owner) => Some(owner),
            _ => None,
        }
    }

    /// Resolve native endpoints against current text runs in the target
    /// document. Reject an endpoint left over from a previous run or frame.
    pub fn accessibility_selection(
        &self,
        id: accesskit::NodeId,
        selection: &accesskit::TextSelection,
    ) -> Option<[u32; 2]> {
        let owner = self.accessibility_node(id)?;
        let s = self.0.borrow();
        let ids = s.ids.borrow();
        Some([
            ids.text_offset(owner, selection.anchor)?,
            ids.text_offset(owner, selection.focus)?,
        ])
    }

    pub fn accessibility_target(&self, id: accesskit::NodeId) -> Option<NodeId> {
        let owner = self.accessibility_node(id)?;
        (owner.document == self.document_id()).then_some(owner.node)
    }
}
