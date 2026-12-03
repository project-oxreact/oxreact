// SPDX-License-Identifier: MIT
//! Shared drag image overlay slot between the document thread (`Painter`) and
//! the render thread (`Compositor`).

use std::sync::Mutex;

use squark_paint::DragOverlay;
use squark_types::Point;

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

    /// Snapshot the current generation and overlay for latching on the render thread.
    pub fn snapshot(&self) -> (u64, Option<DragOverlay>) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.generation, state.overlay.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use squark_paint::{DragOverlay, build_drag_image};
    use squark_types::{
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
}
