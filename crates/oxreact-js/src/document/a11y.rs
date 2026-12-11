// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::mpsc::Sender};

use oxreact_types::{
    a11y::{
        A11yNode, A11yNodeIds, A11yUpdate, AccessibleDocument, FullOrDelta,
        accesskit::{self as ax, ActionRequest, Node, NodeId, TreeId, TreeInfo, TreeUpdate},
    },
    render::FrameTick,
};
use serde_json::{Value, json};

use super::{DocumentError, DocumentRunner, setup, with_bridge};

pub(super) type DumpReply = Sender<Result<Value, DocumentError>>;

#[derive(Default)]
pub(super) struct Accessibility {
    ids: A11yNodeIds,
    epoch: Option<u64>,
    sequence: Option<u64>,
    previous: BTreeMap<NodeId, Node>,
    focus: Option<NodeId>,
    viewport: Option<(oxreact_types::render::Viewport, f32)>,
    sink: Option<Box<dyn Fn(A11yUpdate)>>,
    dumps: Vec<DumpReply>,
}

impl Accessibility {
    pub(super) fn requested(&self) -> bool {
        self.epoch.is_some() || !self.dumps.is_empty()
    }

    fn reset(&mut self) {
        self.epoch = None;
        self.sequence = None;
        self.previous.clear();
        self.ids.clear();
        self.focus = None;
        self.viewport = None;
    }

    fn publish(&mut self, mut update: TreeUpdate, epoch: u64) -> Result<(), DocumentError> {
        let Some(sink) = &self.sink else {
            return Ok(());
        };
        let mut changed = Vec::new();
        let mut next = BTreeMap::new();
        for (id, node) in update.nodes.drain(..) {
            if self.previous.remove(&id).as_ref() != Some(&node) {
                changed.push((id, node.clone()));
            }
            next.insert(id, node);
        }
        for id in self.previous.keys() {
            if let Some(node) = self.ids.resolve(TreeId::ROOT, *id) {
                self.ids.retire(node);
            }
        }
        self.previous = next;
        if changed.is_empty() && self.focus == Some(update.focus) {
            return Ok(());
        }
        let (sequence, kind) = match self.sequence {
            None => (0, FullOrDelta::Full),
            Some(previous) => {
                update.tree = None;
                (
                    previous
                        .checked_add(1)
                        .ok_or_else(|| setup("accessibility sequence exhausted"))?,
                    FullOrDelta::Delta,
                )
            }
        };
        self.sequence = Some(sequence);
        self.focus = Some(update.focus);
        update.nodes = changed;
        sink(A11yUpdate {
            epoch,
            sequence,
            kind,
            update,
        });
        Ok(())
    }
}

impl DocumentRunner<'_> {
    pub fn set_accessibility_sink(&mut self, sink: impl Fn(A11yUpdate) + 'static) {
        self.accessibility.sink = Some(Box::new(sink));
    }

    fn clear_accessibility_cache(&mut self) {
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            self.isolate.enter(realm, |scope, _| {
                with_bridge(scope, |b| b.engine.clear_accessibility_cache())
            });
        }
    }

    pub fn activate_accessibility(&mut self, epoch: u64) {
        self.clear_accessibility_cache();
        self.accessibility.reset();
        self.accessibility.epoch = Some(epoch);
        self.realm.demand.request_frame();
    }

    pub fn deactivate_accessibility(&mut self, epoch: u64) {
        if self.accessibility.epoch == Some(epoch) {
            self.clear_accessibility_cache();
            self.accessibility.reset();
        }
    }

    /// Look up the target in the last published tree. The DOM action dispatcher
    /// revalidates connectedness and state after any intervening JS mutations.
    pub fn resolve_accessibility_action(
        &self,
        epoch: u64,
        request: &ActionRequest,
    ) -> Option<A11yNode> {
        let state = &self.accessibility;
        if state.epoch != Some(epoch)
            || !state
                .previous
                .get(&request.target_node)?
                .supports_action(request.action)
        {
            return None;
        }
        state.ids.resolve(request.target_tree, request.target_node)
    }

    pub(super) fn request_accessibility_dump(&mut self, reply: DumpReply) {
        if let Err(error) = self.realm.check_test_control() {
            let _ = reply.send(Err(error));
        } else {
            self.accessibility.dumps.push(reply);
            self.realm.demand.request_frame();
        }
    }

    pub(super) fn accessibility_checkpoint(
        &mut self,
        tick: &FrameTick,
    ) -> Result<(), DocumentError> {
        let inset = self.bar_height();
        if self.accessibility.epoch.is_some()
            && self.accessibility.dumps.is_empty()
            && self.accessibility.viewport == Some((tick.viewport, inset))
            && !self.isolate.enter(&mut self.realm, |scope, _| {
                with_bridge(scope, |b| b.engine.accessibility_dirty())
            })
        {
            return Ok(());
        }
        let mut temporary = A11yNodeIds::default();
        let active = self.accessibility.epoch;
        let ids = if active.is_some() {
            &mut self.accessibility.ids
        } else {
            &mut temporary
        };
        let window = ids
            .id_for(A11yNode::Window)
            .ok_or_else(|| setup("accessibility node IDs exhausted"))?;
        let AccessibleDocument {
            root,
            focus,
            mut nodes,
            live_relevant,
        } = self
            .isolate
            .enter(&mut self.realm, |scope, realm| {
                with_bridge(scope, |bridge| {
                    if active.is_some() {
                        bridge.engine.project_accessibility(realm.document_id, ids)
                    } else {
                        bridge.engine.accessibility_document(realm.document_id, ids)
                    }
                })
            })
            .map_err(DocumentError::Engine)?;
        let mut window_node = Node::new(ax::Role::Window);
        window_node.set_transform(ax::Affine::scale(tick.viewport.scale));
        let width = f64::from(tick.viewport.css.width);
        let height = f64::from(tick.viewport.css.height);
        window_node.set_bounds(ax::Rect::new(0., 0., width, height));
        window_node.push_child(root);
        if let Some((_, web)) = nodes.iter_mut().find(|(id, _)| *id == root) {
            web.set_transform(ax::Affine::translate((0., f64::from(inset))));
            web.set_bounds(ax::Rect::new(
                0.,
                0.,
                width,
                (height - f64::from(inset)).max(0.),
            ));
        }
        nodes.push((window, window_node));
        let update = TreeUpdate {
            tree_id: TreeId::ROOT,
            tree: Some(TreeInfo::new(window)),
            focus: focus.unwrap_or(window),
            nodes,
        };
        if !self.accessibility.dumps.is_empty() {
            let value = dump(&update, &live_relevant);
            for reply in self.accessibility.dumps.drain(..) {
                let _ = reply.send(Ok(value.clone()));
            }
        }
        if let Some(epoch) = active {
            self.accessibility.publish(update, epoch)?;
            self.accessibility.viewport = Some((tick.viewport, inset));
        }
        Ok(())
    }
}

fn dump(update: &TreeUpdate, live_relevant: &BTreeMap<NodeId, String>) -> Value {
    let root = update
        .tree
        .as_ref()
        .expect("dump requires a full snapshot")
        .root;
    let by_id: BTreeMap<_, _> = update.nodes.iter().map(|(id, n)| (*id, n)).collect();
    let mut nodes = Vec::with_capacity(by_id.len());
    let mut stack = vec![(root, ax::Affine::IDENTITY)];
    while let Some((id, parent)) = stack.pop() {
        let node = by_id[&id];
        // The root transform converts CSS pixels to native physical pixels.
        let transform = if id == root {
            parent
        } else {
            parent * node.transform().copied().unwrap_or(ax::Affine::IDENTITY)
        };
        let bounds = node.bounds().map(|r| {
            let r = transform.transform_rect_bbox(r);
            json!({"x":r.x0,"y":r.y0,"width":r.width(),"height":r.height()})
        });
        let links = |nodes: &[NodeId]| nodes.iter().map(|n| n.0.to_string()).collect::<Vec<_>>();
        nodes.push(json!({
            "id": id.0.to_string(), "children":node.children().iter().map(|i|i.0.to_string()).collect::<Vec<_>>(),
            "role":format!("{:?}",node.role()), "name":node.label(), "description":node.description(),
            "value":node.value(), "authorId":node.author_id(), "bounds":bounds,
            "disabled":node.is_disabled(), "checked":node.toggled().map(|v| format!("{v:?}")),
            "selected":node.is_selected(), "expanded":node.is_expanded(), "required":node.is_required(),
            "readonly":node.is_read_only(), "level":node.level().map(|l| l+1),
            "live":node.live().map(|v|format!("{v:?}")), "atomic":node.is_live_atomic(),"busy":node.is_busy(), "relevant": live_relevant.get(&id),
            "modal":node.is_modal(), "invalid":node.invalid().map(|v|format!("{v:?}")),
            "numericValue":node.numeric_value(),"min":node.min_numeric_value(),"max":node.max_numeric_value(),
            "labelledBy":links(node.labelled_by()),"describedBy":links(node.described_by()),"controls":links(node.controls()),"activeDescendant":node.active_descendant().map(|n|n.0.to_string()),
            "focusable":node.supports_action(ax::Action::Focus), "url":node.url(),
        }));
        stack.extend(
            node.children()
                .iter()
                .rev()
                .map(|child| (*child, transform)),
        );
    }
    json!({"root":root.0.to_string(), "focus":update.focus.0.to_string(),"nodes":nodes})
}
