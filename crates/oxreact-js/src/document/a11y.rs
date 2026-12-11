// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::mpsc::Sender};

use oxreact_types::{
    a11y::{
        A11yFieldPatch, A11yNode, A11yNodeIds, A11yUpdate, AccessibleDocument, FullOrDelta,
        accesskit::{self as ax, ActionRequest, Node, NodeId, TreeId, TreeInfo, TreeUpdate},
    },
    render::FrameTick,
};
use serde_json::{Value, json};

use super::a11y_plane::Plane;
use super::{DocumentError, DocumentRunner, setup, with_bridge};
use oxreact_types::{DocumentId, DocumentNode, Rect};

pub(super) type DumpReply = Sender<Result<Value, DocumentError>>;

#[derive(PartialEq)]
struct WindowLayout {
    viewport: oxreact_types::render::Viewport,
    inset: f32,
    focused: DocumentId,
    menu: Option<DocumentId>,
    children: BTreeMap<DocumentNode, FrameLocation>,
}

#[derive(PartialEq)]
struct FrameLocation {
    index: usize,
    // A replacement realm may occupy the same vector index.
    generation: u64,
}

fn frame_locations(
    children: impl Iterator<Item = Option<(DocumentNode, u64)>>,
) -> BTreeMap<DocumentNode, FrameLocation> {
    children
        .enumerate()
        .filter_map(|(index, child)| {
            let (owner, generation) = child?;
            Some((owner, FrameLocation { index, generation }))
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Accessibility {
    title: Option<String>,
    ids: A11yNodeIds,
    epoch: Option<u64>,
    sequence: Option<u64>,
    previous: BTreeMap<NodeId, Node>,
    documents: BTreeMap<DocumentId, Plane>,
    focus: Option<NodeId>,
    viewport: Option<WindowLayout>,
    sink: Option<Box<dyn Fn(A11yUpdate)>>,
    dumps: Vec<DumpReply>,
    timings: bool,
}

impl Accessibility {
    pub(super) fn requested(&self) -> bool {
        self.epoch.is_some() || !self.dumps.is_empty()
    }

    fn reset(&mut self) {
        self.epoch = None;
        self.sequence = None;
        self.previous.clear();
        self.documents.clear();
        self.ids.clear();
        self.focus = None;
        self.timings = false;
        self.viewport = None;
    }

    fn publish(&mut self, mut update: TreeUpdate, epoch: u64) -> Result<(), DocumentError> {
        if self.sink.is_none() {
            return Ok(());
        }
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
        update.nodes = changed;
        self.send_update(update, epoch)
    }

    fn send_update(&mut self, mut update: TreeUpdate, epoch: u64) -> Result<(), DocumentError> {
        let Some(sink) = &self.sink else {
            return Ok(());
        };
        if update.nodes.is_empty() && self.focus == Some(update.focus) {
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
        self.accessibility.timings =
            std::env::var_os("OXREACT_ENGINE_TIMINGS").is_some_and(|v| v == "1");
        self.accessibility.epoch = Some(epoch);
        self.realm.demand.request_frame();
    }

    pub fn deactivate_accessibility(&mut self, epoch: u64) {
        if self.accessibility.epoch == Some(epoch) {
            self.clear_accessibility_cache();
            self.accessibility.reset();
        }
    }

    /// Validate the published capability against pending DOM and layout changes
    /// in the target document and every embedding frame before dispatch.
    pub fn resolve_accessibility_action(
        &mut self,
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
        let target = state
            .ids
            .resolve(request.target_tree, request.target_node)?;
        let A11yNode::Dom(mut owner) = target else {
            return None;
        };
        let main = self.realm.document_id;
        let menu = self.live_menu().map(|(_, id)| id);
        let mut embedding = false;
        loop {
            let realm = std::iter::once(&mut self.realm)
                .chain(&mut self.children)
                .find(|r| r.document_id == owner.document)?;
            let key = realm.key;
            self.isolate.enter(realm, |scope, realm| {
                if !realm.is_active(scope) {
                    return None;
                }
                realm.layout(scope).ok()?;
                with_bridge(scope, |bridge| {
                    if embedding {
                        bridge.engine.intersection_embedding(owner.node)?.viewport?;
                    }
                    if !bridge.engine.accessibility_dirty() {
                        return Some(());
                    }
                    let mut current = A11yNodeIds::default();
                    let tree = bridge
                        .engine
                        .accessibility_document(owner.document, &mut current)
                        .ok()?;
                    let (_, node) = tree.nodes.iter().find(|(id, _)| {
                        current.resolve(TreeId::ROOT, *id) == Some(A11yNode::Dom(owner))
                    })?;
                    if !embedding {
                        if !node.supports_action(request.action) {
                            return None;
                        }
                        if let Some(ax::ActionData::SetTextSelection(selection)) = &request.data
                            && ![selection.anchor, selection.focus]
                                .iter()
                                .all(|p| self.accessibility.ids.same_text_run(p.node, &current))
                        {
                            return None;
                        }
                    }
                    Some(())
                })
            })?;
            if owner.document == main || Some(owner.document) == menu {
                return Some(target);
            }
            owner = self.isolate.frames.as_ref()?.accessibility_owner(key)?;
            embedding = true;
        }
    }

    /// Bind both native range endpoints to the same live editable target.
    /// Offsets are DOM UTF-16, in anchor/focus order (including backward ranges).
    pub fn resolve_accessibility_selection(
        &mut self,
        epoch: u64,
        request: &ActionRequest,
    ) -> Option<(DocumentNode, u32, u32)> {
        let Some(ax::ActionData::SetTextSelection(selection)) = &request.data else {
            return None;
        };
        if request.action != ax::Action::SetTextSelection {
            return None;
        }
        let A11yNode::Dom(owner) = self.resolve_accessibility_action(epoch, request)? else {
            return None;
        };
        let ids = &self.accessibility.ids;
        Some((
            owner,
            ids.text_offset(owner, selection.anchor)?,
            ids.text_offset(owner, selection.focus)?,
        ))
    }

    pub fn set_accessibility_title(&mut self, title: String) {
        if self.accessibility.title.as_ref() != Some(&title) {
            self.accessibility.title = Some(title);
            self.accessibility.viewport = None;
            if self.accessibility.requested() {
                self.realm.demand.request_frame();
            }
        }
    }

    pub(super) fn request_accessibility_dump(&mut self, reply: DumpReply) {
        if let Err(error) = self.realm.check_test_control() {
            let _ = reply.send(Err(error));
        } else {
            self.accessibility.dumps.push(reply);
            self.realm.demand.request_frame();
        }
    }

    /// With unchanged frame placement and focus, independent textarea edits
    /// cannot change frame ownership, root metadata or other documents' nodes.
    fn publish_field_edits(&mut self, epoch: u64, tick: &FrameTick) -> Result<bool, DocumentError> {
        let start = self.accessibility.timings.then(std::time::Instant::now);
        let mut patches = Vec::new();
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            let document = realm.document_id;
            let Some(&plane) = self.accessibility.documents.get(&document) else {
                continue;
            };
            let patch = self
                .isolate
                .enter(realm, |scope, _| {
                    with_bridge(scope, |b| {
                        if b.engine.accessibility_dirty() {
                            b.engine
                                .accessibility_field_patch(document, &mut self.accessibility.ids)
                        } else {
                            Ok(Some(A11yFieldPatch::default()))
                        }
                    })
                })
                .map_err(DocumentError::Engine)?;
            // Earlier realms may have consumed a local edit. The full build
            // samples every realm before changing the published map.
            let Some(patch) = patch else { return Ok(false) };
            if !patch.nodes.is_empty() {
                patches.push((plane, patch));
            }
        }
        if patches.is_empty() {
            return Ok(true);
        }
        let before = self.accessibility.sequence;
        let mut changed = Vec::new();
        for (plane, A11yFieldPatch { nodes, retired }) in patches {
            for id in retired {
                self.accessibility.previous.remove(&id);
            }
            for (id, mut node) in nodes {
                transform_node(&mut node, plane);
                if self.accessibility.previous.get(&id) != Some(&node) {
                    self.accessibility.previous.insert(id, node.clone());
                    changed.push((id, node));
                }
            }
        }
        if !changed.is_empty() {
            let focus = self
                .accessibility
                .focus
                .ok_or_else(|| setup("accessibility field patch before baseline"))?;
            self.accessibility.send_update(
                TreeUpdate {
                    nodes: changed,
                    tree: None,
                    tree_id: TreeId::ROOT,
                    focus,
                },
                epoch,
            )?;
        }
        if let Some(start) = start {
            eprintln!(
                "oxreact-accessibility frame={} projection_us={} nodes={} published={}",
                tick.sequence,
                start.elapsed().as_micros(),
                self.accessibility.previous.len(),
                before != self.accessibility.sequence
            );
        }
        Ok(true)
    }

    pub(super) fn accessibility_checkpoint(
        &mut self,
        tick: &FrameTick,
        active_document: DocumentId,
    ) -> Result<(), DocumentError> {
        let inset = self.bar_height();
        let menu = self.live_menu().map(|(_, id)| id);
        let focused = menu
            .filter(|_| self.menu_active())
            .unwrap_or(active_document);
        let layout = WindowLayout {
            viewport: tick.viewport,
            inset,
            menu,
            focused,
            children: frame_locations(self.children.iter().map(|realm| {
                Some((
                    self.isolate
                        .frames
                        .as_ref()?
                        .accessibility_owner(realm.key)?,
                    realm.key.generation(),
                ))
            })),
        };
        if let Some(epoch) = self.accessibility.epoch
            && self.accessibility.dumps.is_empty()
            && self.accessibility.viewport.as_ref() == Some(&layout)
            && self.accessibility.sequence.is_some()
            && self.publish_field_edits(epoch, tick)?
        {
            return Ok(());
        }
        let start = self.accessibility.timings.then(std::time::Instant::now);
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
        let mut window_node = Node::new(ax::Role::Window);
        window_node.set_transform(ax::Affine::scale(tick.viewport.scale));
        let width = tick.viewport.css.width;
        let height = tick.viewport.css.height;
        window_node.set_bounds(ax::Rect::new(0., 0., width.into(), height.into()));
        let mut nodes = Vec::new();
        let mut live_relevant = BTreeMap::new();
        let mut focus = None;
        let mut documents = BTreeMap::new();
        let app = (
            None,
            None,
            Plane::inset(inset),
            Rect::new(0., 0., width, height - inset),
        );
        let mut pending = Vec::new();
        if let Some(menu) =
            menu.and_then(|id| self.children.iter().position(|r| r.document_id == id))
        {
            pending.push((
                Some(menu),
                None,
                Plane::inset(0.),
                Rect::new(0., 0., width, height),
            ));
        }
        pending.push(app);
        while let Some((child_index, owner_index, plane, viewport)) = pending.pop() {
            let realm = match child_index {
                Some(i) => &mut self.children[i],
                None => &mut self.realm,
            };
            let document = realm.document_id;
            documents.insert(document, plane);
            let AccessibleDocument {
                root,
                focus: local_focus,
                nodes: mut local,
                live_relevant: relevant,
            } = self
                .isolate
                .enter(realm, |scope, _| {
                    with_bridge(scope, |b| {
                        if active.is_some() {
                            b.engine.project_accessibility(document, ids)
                        } else {
                            b.engine.accessibility_document(document, ids)
                        }
                    })
                })
                .map_err(DocumentError::Engine)?;
            if child_index.is_none()
                && let Some(title) = self.accessibility.title.as_deref().or_else(|| {
                    local
                        .iter()
                        .find(|(id, _)| *id == root)
                        .and_then(|(_, n)| n.label())
                })
            {
                window_node.set_label(title);
            }
            if let Some(index) = owner_index {
                let (_, owner): &mut (NodeId, Node) = &mut nodes[index];
                owner.push_child(root);
                owner.set_clips_children();
            } else {
                window_node.push_child(root);
            }
            if document == focused {
                focus = local_focus;
            }
            let start = nodes.len();
            for (i, (id, node)) in local.iter_mut().enumerate() {
                if *id == root {
                    node.set_bounds(ax::Rect::new(
                        0.,
                        0.,
                        viewport.size.width.into(),
                        viewport.size.height.into(),
                    ));
                    node.set_clips_children();
                }
                transform_node(node, plane);
                if layout.children.is_empty() {
                    continue;
                }
                let Some(A11yNode::Dom(owner)) = ids.resolve(TreeId::ROOT, *id) else {
                    continue;
                };
                let Some(child) = layout.children.get(&owner) else {
                    continue;
                };
                let embedding = self.isolate.enter(realm, |scope, _| {
                    with_bridge(scope, |b| b.engine.intersection_embedding(owner.node))
                });
                if let Some(embedding) = embedding
                    && let Some(view) = embedding.viewport
                {
                    pending.push((
                        Some(child.index),
                        Some(start + i),
                        plane.embed(embedding.to_parent),
                        view,
                    ));
                }
            }
            live_relevant.extend(relevant);
            nodes.append(&mut local);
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
            let total = update.nodes.len();
            let before = self.accessibility.sequence;
            self.accessibility.publish(update, epoch)?;
            if let Some(start) = start {
                eprintln!(
                    "oxreact-accessibility frame={} projection_us={} nodes={} published={}",
                    tick.sequence,
                    start.elapsed().as_micros(),
                    total,
                    self.accessibility.sequence != before
                );
            }
            for realm in &mut self.children {
                if self
                    .accessibility
                    .documents
                    .contains_key(&realm.document_id)
                    && !documents.contains_key(&realm.document_id)
                {
                    self.isolate.enter(realm, |scope, _| {
                        with_bridge(scope, |b| b.engine.clear_accessibility_cache())
                    });
                }
            }
            self.accessibility.documents = documents;
            self.accessibility.viewport = Some(layout);
        }
        Ok(())
    }
}

fn transform_node(node: &mut Node, plane: Plane) {
    if node.role() == ax::Role::TextRun
        && let Some(affine) = plane.affine()
    {
        let local = node.transform().copied().unwrap_or(ax::Affine::IDENTITY);
        node.set_transform(affine * local);
    } else if let Some(rect) = node.bounds() {
        let local = node
            .transform()
            .map_or(rect, |t| t.transform_rect_bbox(rect));
        node.clear_transform();
        if let Some(rect) = plane.rect(local) {
            node.set_bounds(rect);
        } else {
            node.clear_bounds();
        }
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
        let mut entry = json!({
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
        });
        if !node.details().is_empty() {
            entry["details"] = json!(links(node.details()));
        }
        if let Some(size) = node.size_of_set() {
            entry["setSize"] = json!(size);
        }
        if let Some(position) = node.position_in_set() {
            entry["positionInSet"] = json!(position);
        }
        if node.row_index().is_some() || node.row_count().is_some() || node.column_index().is_some()
        {
            entry["table"] = json!({"row":node.row_index(),"column":node.column_index(),"rowSpan":node.row_span(),
                "columnSpan":node.column_span(),"rows":node.row_count(),"columns":node.column_count()});
        }
        let actions: Vec<_> = [
            ax::Action::Focus,
            ax::Action::Blur,
            ax::Action::Click,
            ax::Action::SetValue,
            ax::Action::ReplaceSelectedText,
            ax::Action::SetTextSelection,
            ax::Action::Expand,
            ax::Action::Collapse,
            ax::Action::Increment,
            ax::Action::Decrement,
            ax::Action::SetScrollOffset,
            ax::Action::ScrollIntoView,
            ax::Action::ScrollToPoint,
            ax::Action::ScrollLeft,
            ax::Action::ScrollRight,
            ax::Action::ScrollUp,
            ax::Action::ScrollDown,
            ax::Action::ShowContextMenu,
        ]
        .into_iter()
        .filter(|a| node.supports_action(*a))
        .map(|a| format!("{a:?}"))
        .collect();
        entry["actions"] = json!(actions);
        if let Some(selection) = node.text_selection() {
            let position =
                |p: ax::TextPosition| json!({"run":p.node.0.to_string(),"index":p.character_index});
            entry["selection"] =
                json!({"anchor":position(selection.anchor),"focus":position(selection.focus)});
        }
        if node.role() == ax::Role::TextRun {
            entry["characterLengths"] = json!(node.character_lengths());
            entry["wordStarts"] = json!(node.word_starts());
            entry["direction"] = json!(node.text_direction().map(|d| format!("{d:?}")));
        }
        if node.scroll_x().is_some() || node.scroll_y().is_some() {
            entry["scroll"] = json!({"x":node.scroll_x(),"minX":node.scroll_x_min(),"maxX":node.scroll_x_max(),
                "y":node.scroll_y(),"minY":node.scroll_y_min(),"maxY":node.scroll_y_max()});
        }
        nodes.push(entry);
        stack.extend(
            node.children()
                .iter()
                .rev()
                .map(|child| (*child, transform)),
        );
    }
    json!({"root":root.0.to_string(), "focus":update.focus.0.to_string(),"nodes":nodes})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_thousand_sibling_frames_resolve_to_the_original_realm_indices() {
        let owner = |i| DocumentId::ROOT.node(oxreact_types::NodeId::from_raw(i as u32 + 1));
        let realms: Vec<_> = (0..10_001)
            .map(|i| (i != 2).then_some((owner(i), 50_000 - i as u64)))
            .collect();
        let start = std::time::Instant::now();
        let locations = frame_locations(realms.iter().copied());
        assert_eq!(locations.len(), 10_000);
        for (frame, loc) in locations {
            assert_eq!(realms[loc.index], Some((frame, loc.generation)));
        }
        eprintln!("10k frame indices and lookups: {:?}", start.elapsed());
    }
}
