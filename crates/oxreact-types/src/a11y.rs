// SPDX-License-Identifier: MIT
//! The document thread and the main-thread accessibility adapter exchange these
//! messages on a window-addressed channel. Iframes share their window's tree.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

pub use accesskit;
use accesskit::{ActionRequest, NodeId, TreeId, TreeUpdate};

use crate::{DocumentId, DocumentNode};

/// A queued action does not keep its native session alive. The window owns
/// the only strong reference, replacing it for each new activation.
#[derive(Clone, Debug)]
pub struct A11yActionToken(Weak<()>);

impl A11yActionToken {
    pub fn new(session: &Arc<()>) -> Self {
        Self(Arc::downgrade(session))
    }

    pub fn is_current(&self) -> bool {
        self.0.strong_count() != 0
    }
}

impl PartialEq for A11yActionToken {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

/// Main to document. Each initial-tree request starts a fresh window-local
/// epoch, even if the adapter never sent a deactivation. Ignore a deactivation
/// or action whose epoch is no longer active.
#[derive(Clone, Debug, PartialEq)]
pub enum A11yRequest {
    Activate {
        epoch: u64,
    },
    Deactivate {
        epoch: u64,
    },
    Action {
        epoch: u64,
        session: A11yActionToken,
        request: ActionRequest,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FullOrDelta {
    Full,
    Delta,
}

/// Document to main. Deliver in order, independently of the render mailbox.
/// A full publication starts an epoch at sequence zero. Each later publication
/// updates the preceding sequence and carries the current focus even if only
/// focus changed. On a sequence gap, request a new epoch and full tree.
#[derive(Clone, Debug, PartialEq)]
pub struct A11yUpdate {
    pub epoch: u64,
    pub sequence: u64,
    pub kind: FullOrDelta,
    pub update: TreeUpdate,
}

impl A11yUpdate {
    /// Check the envelope against the adapter's active epoch and last applied
    /// sequence. The first publication must initialize AccessKit's root tree.
    pub fn follows(&self, active_epoch: u64, previous: Option<u64>) -> bool {
        self.epoch == active_epoch
            && self.update.tree_id == TreeId::ROOT
            && match (self.kind, previous) {
                (FullOrDelta::Full, None) => self.sequence == 0 && self.update.tree.is_some(),
                (FullOrDelta::Delta, Some(last)) => last.checked_add(1) == Some(self.sequence),
                _ => false,
            }
    }
}

/// Projection of one document in its own viewport's CSS pixels.
#[derive(Clone, Debug)]
pub struct AccessibleDocument {
    pub root: NodeId,
    pub focus: Option<NodeId>,
    pub nodes: Vec<(NodeId, accesskit::Node)>,
    /// Effective ARIA live-event classes for inspection. AccessKit has no matching property.
    pub live_relevant: BTreeMap<NodeId, String>,
}

/// Independent editable-field replacements in document coordinates. Retired
/// run IDs have already been invalidated in the active window's ID registry.
#[derive(Debug, Default)]
pub struct A11yFieldPatch {
    pub nodes: Vec<(NodeId, accesskit::Node)>,
    pub retired: Vec<NodeId>,
}

/// Identity on the document thread. A DOM identity includes the document and
/// the mirror node's slot *and* generation. Synthetic nodes share the same
/// AccessKit ID space. Text run indices are local to their owner; retire a run
/// when its mapping to source offsets becomes incompatible with pending actions.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum A11yNode {
    Window,
    Dom(DocumentNode),
    Before(DocumentNode),
    After(DocumentNode),
    ListMarker(DocumentNode),
    TextRun { owner: DocumentNode, index: usize },
}

impl A11yNode {
    fn document(self) -> Option<DocumentId> {
        match self {
            Self::Window => None,
            Self::Dom(owner)
            | Self::Before(owner)
            | Self::After(owner)
            | Self::ListMarker(owner)
            | Self::TextRun { owner, .. } => Some(owner.document),
        }
    }
}

/// Keep one registry for the window's lifetime. A fresh registry allocates nothing.
/// Clearing a tree releases its entries but preserves the high-water mark:
/// even across activations a delayed native action cannot alias a newer node.
#[derive(Debug, Default)]
pub struct A11yNodeIds {
    last: u64,
    forward: BTreeMap<A11yNode, NodeId>,
    reverse: BTreeMap<NodeId, A11yNode>,
    // The displayed string and real DOM caret stops define endpoint identity.
    text: BTreeMap<NodeId, (Box<str>, Box<[u32]>)>,
}

impl A11yNodeIds {
    /// Get a stable ID for an exposed node. Exhaustion fails without reusing or
    /// wrapping an ID. Zero is never allocated.
    pub fn id_for(&mut self, node: A11yNode) -> Option<NodeId> {
        use std::collections::btree_map::Entry;
        match self.forward.entry(node) {
            Entry::Occupied(entry) => Some(*entry.get()),
            Entry::Vacant(entry) => {
                self.last = self.last.checked_add(1)?;
                let id = NodeId(self.last);
                entry.insert(id);
                self.reverse.insert(id, node);
                Some(id)
            }
        }
    }

    /// Reflow can leave a run at the same ordinal with different source text.
    /// Retire that ID before the next update so queued selections fail closed.
    pub fn text_run(
        &mut self,
        owner: DocumentNode,
        index: usize,
        value: &str,
        offsets: &[u32],
    ) -> Option<NodeId> {
        let key = A11yNode::TextRun { owner, index };
        if let Some(id) = self.forward.get(&key)
            && self
                .text
                .get(id)
                .is_some_and(|(s, stops)| &**s != value || &**stops != offsets)
        {
            self.retire(key);
        }
        let id = self.id_for(key)?;
        self.text
            .entry(id)
            .or_insert_with(|| (value.into(), offsets.into()));
        Some(id)
    }

    pub fn finish_text_runs(&mut self, owner: DocumentNode, count: usize) {
        // Ordinals are consecutive within one owner's current text layout.
        for index in count.. {
            let key = A11yNode::TextRun { owner, index };
            if !self.forward.contains_key(&key) {
                break;
            }
            self.retire(key);
        }
    }

    pub fn text_offset(
        &self,
        owner: DocumentNode,
        position: accesskit::TextPosition,
    ) -> Option<u32> {
        match self.reverse.get(&position.node)? {
            A11yNode::TextRun { owner: field, .. } if *field == owner => self
                .text
                .get(&position.node)?
                .1
                .get(position.character_index)
                .copied(),
            _ => None,
        }
    }

    /// Compare the submitted run against a freshly projected private tree
    /// without disturbing IDs in the published native epoch.
    pub fn same_text_run(&self, id: NodeId, current: &Self) -> bool {
        self.reverse
            .get(&id)
            .and_then(|key| current.forward.get(key))
            .and_then(|id| current.text.get(id))
            .is_some_and(|candidate| self.text.get(&id) == Some(candidate))
    }

    /// Look up an action target or selection endpoint in the active tree.
    /// The dispatcher must also check epoch, current exposure and capability.
    pub fn resolve(&self, tree: TreeId, id: NodeId) -> Option<A11yNode> {
        if tree != TreeId::ROOT {
            return None;
        }
        self.reverse.get(&id).copied()
    }

    pub fn retire(&mut self, node: A11yNode) {
        if let Some(id) = self.forward.remove(&node) {
            self.reverse.remove(&id);
            self.text.remove(&id);
        }
    }

    /// Remove a retiring document and its synthetic nodes without disturbing
    /// the window root or sibling documents.
    pub fn retire_document(&mut self, document: DocumentId) {
        self.forward.retain(|node, id| {
            if node.document() == Some(document) {
                self.reverse.remove(id);
                self.text.remove(id);
                false
            } else {
                true
            }
        });
    }

    pub fn clear(&mut self) {
        self.forward.clear();
        self.reverse.clear();
        self.text.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use accesskit::{Action, ActionData, Node, Role, TextPosition, TextSelection, TreeInfo};

    fn dom(document: u64, generation: u8) -> DocumentNode {
        DocumentId(document).node(crate::NodeId::new(7, generation).unwrap())
    }

    #[test]
    fn full_document_and_slot_generations_survive_the_round_trip() {
        let mut ids = A11yNodeIds::default();
        let root = dom(0, 1);
        let frame = dom(1 << 48, 1);
        let inputs = [
            A11yNode::Window,
            A11yNode::Dom(root),
            A11yNode::Dom(frame),
            A11yNode::Dom(dom(1 << 48, 2)),
            A11yNode::Before(frame),
            A11yNode::After(frame),
            A11yNode::ListMarker(frame),
            A11yNode::TextRun {
                owner: frame,
                index: 0,
            },
        ];
        let allocated = inputs.map(|node| ids.id_for(node).unwrap());
        for (node, id) in inputs.into_iter().zip(allocated) {
            assert_eq!(ids.id_for(node), Some(id));
            assert_eq!(ids.resolve(TreeId::ROOT, id), Some(node));
            assert_eq!(ids.resolve(TreeId(accesskit::Uuid::from_u128(1)), id), None);
        }
        ids.retire_document(frame.document);
        for (node, id) in inputs.into_iter().zip(allocated) {
            if node.document() == Some(frame.document) {
                assert_eq!(ids.resolve(TreeId::ROOT, id), None);
                assert_ne!(ids.id_for(node), Some(id));
            } else {
                assert_eq!(ids.id_for(node), Some(id));
            }
        }
    }

    #[test]
    fn retiring_a_run_or_deactivating_a_window_never_recycles_its_ids() {
        let mut ids = A11yNodeIds::default();
        let key = A11yNode::TextRun {
            owner: dom(3, 7),
            index: 1,
        };
        let old = ids.id_for(key).unwrap();
        ids.retire(key);
        let replacement = ids.id_for(key).unwrap();
        assert_ne!(old, replacement);
        assert_eq!(ids.resolve(TreeId::ROOT, old), None);
        ids.clear();
        assert_eq!(ids.resolve(TreeId::ROOT, replacement), None);
        assert_ne!(ids.id_for(key), Some(replacement));
    }

    #[test]
    fn exhausted_allocator_still_resolves_surviving_nodes() {
        let mut ids = A11yNodeIds {
            last: u64::MAX - 1,
            ..Default::default()
        };
        assert_eq!(ids.id_for(A11yNode::Window), Some(NodeId(u64::MAX)));
        assert_eq!(ids.id_for(A11yNode::Dom(dom(1, 0))), None);
        assert_eq!(ids.id_for(A11yNode::Window), Some(NodeId(u64::MAX)));
        assert_eq!(ids.resolve(TreeId::ROOT, NodeId(0)), None);
    }

    #[test]
    fn adapter_accepts_a_full_tree_then_only_contiguous_deltas_for_its_epoch() {
        let root = NodeId(1);
        let child = NodeId(2);
        let mut window = Node::new(Role::Window);
        window.push_child(child);
        let mut publication = A11yUpdate {
            epoch: 11,
            sequence: 0,
            kind: FullOrDelta::Full,
            update: TreeUpdate {
                tree: Some(TreeInfo::new(root)),
                tree_id: TreeId::ROOT,
                nodes: vec![(root, window), (child, Node::new(Role::RootWebArea))],
                focus: child,
            },
        };
        assert!(publication.follows(11, None));
        assert!(!publication.follows(12, None));
        assert!(!publication.follows(11, Some(0)));
        let tree = accesskit_consumer::Tree::new(publication.update.clone(), true);
        assert_eq!(tree.state().focus().unwrap().role(), Role::RootWebArea);
        publication.update.tree = None;
        assert!(!publication.follows(11, None));
        publication.kind = FullOrDelta::Delta;
        publication.update.nodes.clear();
        publication.update.focus = root;
        assert!(!publication.follows(11, Some(u64::MAX)));
        publication.sequence = 1;
        assert!(publication.follows(11, Some(0)));
        assert!(!publication.follows(11, None));
        assert!(!publication.follows(11, Some(1)));
        publication.sequence = 3;
        assert!(!publication.follows(11, Some(1)));
    }

    #[test]
    fn window_messages_can_carry_both_selection_endpoints_across_threads() {
        fn transferable<T: Send + 'static>() {}
        transferable::<A11yRequest>();
        transferable::<A11yUpdate>();

        let owner = dom(7, 1);
        let field = A11yNode::Dom(owner);
        let first = A11yNode::TextRun { owner, index: 0 };
        let second = A11yNode::TextRun { owner, index: 1 };
        let mut ids = A11yNodeIds::default();
        let field_id = ids.id_for(field).unwrap();
        let first_id = ids.id_for(first).unwrap();
        let second_id = ids.id_for(second).unwrap();

        let owner = Arc::new(());
        let session = A11yActionToken::new(&owner);
        let request = std::thread::spawn(move || A11yRequest::Action {
            session,
            epoch: 2,
            request: ActionRequest {
                target_tree: TreeId::ROOT,
                target_node: field_id,
                action: Action::SetTextSelection,
                data: Some(ActionData::SetTextSelection(TextSelection {
                    anchor: TextPosition {
                        node: second_id,
                        character_index: 3,
                    },
                    focus: TextPosition {
                        node: first_id,
                        character_index: 1,
                    },
                })),
            },
        })
        .join()
        .unwrap();
        let A11yRequest::Action {
            epoch: 2, request, ..
        } = request
        else {
            panic!("expected an action for the active window epoch");
        };
        assert_eq!(
            ids.resolve(request.target_tree, request.target_node),
            Some(field)
        );
        let Some(ActionData::SetTextSelection(range)) = request.data else {
            panic!("expected a backward text selection");
        };
        assert_eq!(
            ids.resolve(request.target_tree, range.anchor.node),
            Some(second)
        );
        assert_eq!(
            ids.resolve(request.target_tree, range.focus.node),
            Some(first)
        );
        assert_eq!(
            (range.anchor.character_index, range.focus.character_index),
            (3, 1)
        );
    }
}
