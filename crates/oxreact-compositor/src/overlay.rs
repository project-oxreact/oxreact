// SPDX-License-Identifier: MIT
//! Shared drag image overlay slot between the document thread (`Painter`) and
//! the render thread (`Compositor`).

use std::sync::Mutex;

use oxreact_paint::DragOverlay;
use oxreact_types::{DocumentId, Point};

#[derive(Debug, Default)]
struct State {
    generation: u64,
    overlay: Option<DragOverlay>,
}

/// Latest active drag image overlay and pointer position.
///
/// Updates bump a monotonic generation counter so the compositor only re-blends
/// the overlay when the image changes or the pointer moves, without touching
/// the page's display list, tile cache, or hit-test snapshot.
#[derive(Debug, Default)]
pub struct DragOverlaySlot {
    state: Mutex<State>,
}

impl DragOverlaySlot {
    /// Replace or clear the active drag image overlay.
    pub fn set(&self, overlay: Option<DragOverlay>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if overlay.is_none() && state.overlay.is_none() {
            return;
        }
        state.overlay = overlay;
        state.generation = state.generation.wrapping_add(1);
    }

    /// Move the active drag image overlay to a new viewport pointer position.
    pub fn move_to(&self, pointer: Point) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(overlay) = &mut state.overlay
            && overlay.pointer != pointer
        {
            overlay.pointer = pointer;
            state.generation = state.generation.wrapping_add(1);
        }
    }

    /// Clear the active overlay only if it belongs to `document`.
    pub fn clear_document(&self, document: DocumentId) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .overlay
            .as_ref()
            .is_some_and(|overlay| overlay.document == document)
        {
            state.overlay = None;
            state.generation = state.generation.wrapping_add(1);
        }
    }

    /// Snapshot the current generation and overlay for latching on the render thread.
    pub fn snapshot(&self) -> (u64, Option<DragOverlay>) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.generation, state.overlay.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use oxreact_paint::{DragOverlay, build_drag_image};
    use oxreact_types::{
        DocumentId, NodeId, Point, Rect, Size,
        fragment::{
            AtomId, DisplayKind, Edges, Fragment, FragmentContent, FragmentId, FragmentKind,
            FragmentTree, Links, MirrorRead, NodeKind, NodeRead, PaintColor, PaintValues,
        },
        render::{
            DragImageFallback, DragImageSpec, FramePainter, FrameTick, ImageKey, ResourceSeq,
            Viewport, resource_channel,
        },
    };

    use crate::{Compositor, DragOverlaySlot, FrameMailbox, HitSnapshots, Painter};

    struct DummyMirror(NodeId);

    impl MirrorRead for DummyMirror {
        fn document(&self) -> NodeId {
            self.0
        }

        fn node(&self, _id: NodeId) -> Option<NodeRead<'_>> {
            Some(NodeRead {
                kind: NodeKind::Document,
                links: Links::default(),
                name: None,
                attrs: Vec::new(),
                text: None,
                state: Default::default(),
                own: Default::default(),
                descendants: Default::default(),
                listeners: Default::default(),
            })
        }

        fn atom(&self, _id: AtomId) -> Option<&[u16]> {
            None
        }
    }

    fn minimal_tree(doc: NodeId) -> FragmentTree {
        let mut style = PaintValues::default();
        style.stacking.display = DisplayKind::Block;
        style.art.background_color = PaintColor::srgb(1.0, 1.0, 1.0, 1.0);
        let rect = Rect::new(0.0, 0.0, 100.0, 100.0);
        FragmentTree {
            root: FragmentId(1),
            caret: None,
            ime_area: None,
            nodes: BTreeMap::from([(
                FragmentId(1),
                Fragment {
                    id: FragmentId(1),
                    owner: doc,
                    kind: FragmentKind::Viewport,
                    parent: None,
                    containing_block: None,
                    children: Box::new([]),
                    border_box: rect,
                    padding: Edges::default(),
                    border: Edges::default(),
                    margin: Edges::default(),
                    first_baseline: None,
                    last_baseline: None,
                    scrollable_overflow: rect,
                    scroll: None,
                    sticky: None,
                    content: FragmentContent::None,
                    style: Arc::new(style),
                },
            )]),
            generation: 1,
        }
    }

    #[test]
    fn latch_overlay_tracks_moves_waits_for_resources_and_keeps_hits_clean() {
        let mailbox = Arc::new(FrameMailbox::default());
        let hits = Arc::new(HitSnapshots::default());
        let slot = Arc::new(DragOverlaySlot::default());
        let (sender, _receiver) = resource_channel();

        let mut painter =
            Painter::new(Arc::clone(&mailbox), sender).with_drag_overlay(Arc::clone(&slot));
        let mut compositor =
            Compositor::new(mailbox, Arc::clone(&hits)).with_drag_overlay(Arc::clone(&slot));

        let doc = NodeId::new(1, 0).unwrap();
        let mirror = DummyMirror(doc);
        let tree = minimal_tree(doc);
        let viewport = Viewport {
            css: Size {
                width: 100.0,
                height: 100.0,
            },
            device: [100, 100],
            scale: 1.0,
            epoch: 1,
        };
        let now = std::time::Instant::now();
        let tick = FrameTick {
            sequence: 1,
            viewport,
            vsync: now,
            commit_deadline: now,
            present_at: now,
        };
        painter.commit(&tick, &tree, &mirror).unwrap();
        compositor.adopt_latest(viewport, ResourceSeq(0)).unwrap();
        assert!(compositor.mark_presented());
        let initial_hits = hits.latest().unwrap();

        // No overlay yet -> latch is a no-op.
        assert!(!compositor.latch_overlay(ResourceSeq(0)));

        // Set a detached fallback drag image via Painter.
        let detached = DocumentId::ROOT.node(NodeId::new(5, 0).unwrap());
        painter.set_drag_image(
            &tree,
            &mirror,
            Some(DragImageSpec {
                target: detached,
                hotspot: Point { x: 4.0, y: 6.0 },
                pointer: Point { x: 20.0, y: 30.0 },
                dpr: 1.0,
            }),
            Some(DragImageFallback::Image {
                document: DocumentId::ROOT,
                key: ImageKey(1),
                size: Size {
                    width: 16.0,
                    height: 12.0,
                },
            }),
        );
        assert!(compositor.latch_overlay(ResourceSeq(0)));
        assert_eq!(
            compositor
                .current()
                .unwrap()
                .drag_overlay
                .as_ref()
                .unwrap()
                .origin(),
            Point { x: 16.0, y: 24.0 }
        );
        // Latching the overlay must not mark hit-test snapshots dirty.
        assert!(!compositor.mark_presented());
        assert!(Arc::ptr_eq(&initial_hits, &hits.latest().unwrap()));
        // Repeated latch with no movement is a no-op.
        assert!(!compositor.latch_overlay(ResourceSeq(0)));

        // Moving the pointer updates the overlay on the next latch.
        painter.move_drag_image(Point { x: 50.0, y: 60.0 });
        assert!(compositor.latch_overlay(ResourceSeq(0)));
        assert_eq!(
            compositor
                .current()
                .unwrap()
                .drag_overlay
                .as_ref()
                .unwrap()
                .origin(),
            Point { x: 46.0, y: 54.0 }
        );

        // Adopting a new document commit preserves the latched overlay without flicker.
        painter.commit(&tick, &tree, &mirror).unwrap();
        compositor.adopt_latest(viewport, ResourceSeq(0)).unwrap();
        assert_eq!(
            compositor
                .current()
                .unwrap()
                .drag_overlay
                .as_ref()
                .unwrap()
                .origin(),
            Point { x: 46.0, y: 54.0 }
        );

        // An overlay referencing a future resource prefix waits until applied.
        let future_image = Arc::new(
            build_drag_image(
                &tree,
                &mirror,
                detached,
                Some(DragImageFallback::Image {
                    document: DocumentId::ROOT,
                    key: ImageKey(9),
                    size: Size {
                        width: 10.0,
                        height: 10.0,
                    },
                }),
                ResourceSeq(5),
                1.0,
            )
            .unwrap(),
        );
        let future_id = future_image.id;
        slot.set(Some(DragOverlay {
            document: DocumentId::ROOT,
            image: future_image,
            hotspot: Point { x: 0.0, y: 0.0 },
            pointer: Point { x: 10.0, y: 10.0 },
        }));
        assert!(!compositor.latch_overlay(ResourceSeq(4)));
        assert!(compositor.latch_overlay(ResourceSeq(5)));
        assert_eq!(
            compositor
                .current()
                .unwrap()
                .drag_overlay
                .as_ref()
                .unwrap()
                .image
                .id,
            future_id
        );

        // Clearing removes the overlay.
        painter.set_drag_image(&tree, &mirror, None, None);
        assert!(compositor.latch_overlay(ResourceSeq(5)));
        assert!(compositor.current().unwrap().drag_overlay.is_none());
        assert!(!compositor.latch_overlay(ResourceSeq(5)));
    }

    #[test]
    fn child_painter_shares_drag_overlay_applies_iframe_clip_and_clears_on_drop() {
        use oxreact_types::{fragment::ScrollFrame, render::EmbeddedDocument};

        let mailbox = Arc::new(FrameMailbox::default());
        let hits = Arc::new(HitSnapshots::default());
        let slot = Arc::new(DragOverlaySlot::default());
        let (root_resources, _receiver) = resource_channel();
        let child_resources = root_resources.child_document().unwrap();
        let child_doc_id = child_resources.document();

        let mut root_painter = Painter::new(Arc::clone(&mailbox), root_resources)
            .with_hit_snapshots(Arc::clone(&hits))
            .with_drag_overlay(Arc::clone(&slot));
        let mut child_painter = root_painter.child_painters()(child_resources);
        let mut compositor =
            Compositor::new(mailbox, Arc::clone(&hits)).with_drag_overlay(Arc::clone(&slot));

        // Parent embeds an iframe at (50, 40) of size 100x60 inside a 200x160 viewport.
        let root_doc = NodeId::new(1, 0).unwrap();
        let iframe_owner = NodeId::new(2, 0).unwrap();
        let root_mirror = DummyMirror(root_doc);
        let mut root_style = PaintValues::default();
        root_style.stacking.display = DisplayKind::Block;
        root_style.art.background_color = PaintColor::srgb(1.0, 1.0, 1.0, 1.0);
        let iframe_rect = Rect::new(50.0, 40.0, 100.0, 60.0);
        let root_tree = FragmentTree {
            root: FragmentId(1),
            caret: None,
            ime_area: None,
            nodes: BTreeMap::from([
                (
                    FragmentId(1),
                    Fragment {
                        id: FragmentId(1),
                        owner: root_doc,
                        kind: FragmentKind::Viewport,
                        parent: None,
                        containing_block: None,
                        children: Box::new([FragmentId(2)]),
                        border_box: Rect::new(0.0, 0.0, 200.0, 160.0),
                        padding: Edges::default(),
                        border: Edges::default(),
                        margin: Edges::default(),
                        first_baseline: None,
                        last_baseline: None,
                        scrollable_overflow: Rect::new(0.0, 0.0, 200.0, 160.0),
                        scroll: None,
                        sticky: None,
                        content: FragmentContent::None,
                        style: Arc::new(root_style.clone()),
                    },
                ),
                (
                    FragmentId(2),
                    Fragment {
                        id: FragmentId(2),
                        owner: iframe_owner,
                        kind: FragmentKind::EmbeddedDocument,
                        parent: Some(FragmentId(1)),
                        containing_block: Some(FragmentId(1)),
                        children: Box::new([]),
                        border_box: iframe_rect,
                        padding: Edges::default(),
                        border: Edges::default(),
                        margin: Edges::default(),
                        first_baseline: None,
                        last_baseline: None,
                        scrollable_overflow: iframe_rect,
                        scroll: None,
                        sticky: None,
                        content: FragmentContent::None,
                        style: Arc::new(root_style.clone()),
                    },
                ),
            ]),
            generation: 1,
        };

        // Child document is scrolled by y=30; card spans layout y=20..70 (viewport y=-10..40).
        let child_root = NodeId::new(1, 0).unwrap();
        let card_node = NodeId::new(3, 0).unwrap();
        struct ChildMirror {
            doc: NodeId,
            card: NodeId,
        }
        impl MirrorRead for ChildMirror {
            fn document(&self) -> NodeId {
                self.doc
            }
            fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
                Some(NodeRead {
                    kind: if id == self.doc {
                        NodeKind::Document
                    } else {
                        NodeKind::Element
                    },
                    links: Links {
                        parent: (id == self.card).then_some(self.doc),
                        ..Links::default()
                    },
                    name: None,
                    attrs: Vec::new(),
                    text: None,
                    state: Default::default(),
                    own: Default::default(),
                    descendants: Default::default(),
                    listeners: Default::default(),
                })
            }
            fn atom(&self, _id: AtomId) -> Option<&[u16]> {
                None
            }
        }
        let child_mirror = ChildMirror {
            doc: child_root,
            card: card_node,
        };
        let mut card_style = root_style.clone();
        card_style.art.background_color = PaintColor::srgb(0.0, 0.0, 1.0, 1.0);
        let child_tree = FragmentTree {
            root: FragmentId(1),
            caret: None,
            ime_area: None,
            nodes: BTreeMap::from([
                (
                    FragmentId(1),
                    Fragment {
                        id: FragmentId(1),
                        owner: child_root,
                        kind: FragmentKind::Viewport,
                        parent: None,
                        containing_block: None,
                        children: Box::new([FragmentId(2)]),
                        border_box: Rect::new(0.0, 0.0, 100.0, 60.0),
                        padding: Edges::default(),
                        border: Edges::default(),
                        margin: Edges::default(),
                        first_baseline: None,
                        last_baseline: None,
                        scrollable_overflow: Rect::new(0.0, 0.0, 100.0, 200.0),
                        scroll: Some(ScrollFrame {
                            owner: child_root,
                            scrollport: Rect::new(0.0, 0.0, 100.0, 60.0),
                            content: Rect::new(0.0, 0.0, 100.0, 200.0),
                            offset: Point { x: 0.0, y: 30.0 },
                            generation: 1,
                            gutter: Default::default(),
                            scroll_x: false,
                            scroll_y: true,
                            clip_x: true,
                            clip_y: true,
                        }),
                        sticky: None,
                        content: FragmentContent::None,
                        style: Arc::new(root_style),
                    },
                ),
                (
                    FragmentId(2),
                    Fragment {
                        id: FragmentId(2),
                        owner: card_node,
                        kind: FragmentKind::Box,
                        parent: Some(FragmentId(1)),
                        containing_block: Some(FragmentId(1)),
                        children: Box::new([]),
                        border_box: Rect::new(10.0, 20.0, 40.0, 50.0),
                        padding: Edges::default(),
                        border: Edges::default(),
                        margin: Edges::default(),
                        first_baseline: None,
                        last_baseline: None,
                        scrollable_overflow: Rect::new(10.0, 20.0, 40.0, 50.0),
                        scroll: None,
                        sticky: None,
                        content: FragmentContent::None,
                        style: Arc::new(card_style),
                    },
                ),
            ]),
            generation: 1,
        };

        let viewport = Viewport {
            css: Size {
                width: 200.0,
                height: 160.0,
            },
            device: [200, 160],
            scale: 1.0,
            epoch: 1,
        };
        let now = std::time::Instant::now();
        let tick = FrameTick {
            sequence: 1,
            viewport,
            vsync: now,
            commit_deadline: now,
            present_at: now,
        };
        root_painter
            .commit_documents(
                &tick,
                &root_tree,
                &root_mirror,
                oxreact_types::render::WindowDocuments {
                    children: &[EmbeddedDocument {
                        id: child_doc_id,
                        owner: DocumentId::ROOT.node(iframe_owner),
                        fragments: &child_tree,
                        mirror: &child_mirror,
                    }],
                    menu: None,
                },
                Default::default(),
            )
            .unwrap();
        compositor.adopt_latest(viewport, ResourceSeq(0)).unwrap();
        assert!(compositor.mark_presented());

        let snapshot = hits.latest().unwrap();
        assert_eq!(
            snapshot.document_visible_rect(child_doc_id),
            Some(Rect::new(0.0, 0.0, 100.0, 60.0))
        );
        assert_eq!(
            snapshot.document_to_window(child_doc_id, Point { x: 10.0, y: 5.0 }),
            Some(Point { x: 60.0, y: 45.0 })
        );

        // Grab card at child viewport (20, 15) -> unclipped hotspot = (10, 25);
        // top 10px of card is scrolled above iframe -> clipped size 40x40, hotspot = (10, 15).
        child_painter.set_drag_image(
            &child_tree,
            &child_mirror,
            Some(DragImageSpec {
                target: child_doc_id.node(card_node),
                hotspot: Point { x: 10.0, y: 25.0 },
                pointer: Point { x: 80.0, y: 70.0 },
                dpr: 1.0,
            }),
            None,
        );
        assert!(compositor.latch_overlay(ResourceSeq(0)));
        let overlay = compositor
            .current()
            .unwrap()
            .drag_overlay
            .as_ref()
            .expect("child painter must publish to shared DragOverlaySlot");
        assert_eq!(overlay.document, child_doc_id);
        assert_eq!(overlay.image.frame.display_list[0].document, child_doc_id);
        assert_eq!(
            overlay.image.size,
            Size {
                width: 40.0,
                height: 40.0
            }
        );
        assert_eq!(overlay.hotspot, Point { x: 10.0, y: 15.0 });
        assert_eq!(overlay.origin(), Point { x: 70.0, y: 55.0 });

        // Dropping the child painter (iframe removed mid-drag) clears its overlay.
        drop(child_painter);
        assert!(compositor.latch_overlay(ResourceSeq(0)));
        assert!(compositor.current().unwrap().drag_overlay.is_none());
    }
}
