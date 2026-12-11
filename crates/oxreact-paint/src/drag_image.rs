// SPDX-License-Identifier: MIT
//! Snapshot an in-page dragged element (or detached `<img>`/`<canvas>`) into a
//! self-contained `Frame` normalized to local `(0, 0)..size` CSS coordinates.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    sync::atomic::{AtomicU64, Ordering},
};

use oxreact_types::{
    DocumentId, DocumentNode, NodeId, Point, Rect, Size,
    fragment::{
        self as css, FragmentId, FragmentKind, FragmentTree, MirrorRead,
        PaintColor as CssPaintColor, PaintValues, PositionKind,
    },
    render::{DragImageFallback, ResourceSeq},
};

use crate::{
    Damage, DisplayItem, Frame, HitTestTree, ImageQuad, ImageSource, ItemId, Primitive,
    PropertyBuilder, PropertyRefs, SamplingMode, properties::translation,
};

/// Translucent alpha applied when compositing an in-page drag image over the
/// viewport (matching Blink's `kDragImageAlpha`).
pub const DRAG_IMAGE_ALPHA: f32 = 0.65;

/// Upper bound in CSS pixels on each axis when building a drag-image snapshot,
/// avoiding oversized offscreen allocations for huge draggable containers.
const MAX_DRAG_IMAGE_CSS: f32 = 2048.0;

static NEXT_DRAG_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

/// A self-contained snapshot of a dragged element, ready for cached offscreen
/// rasterization and compositing.
#[derive(Clone, Debug)]
pub struct DragImage {
    pub id: u64,
    pub size: Size,
    pub frame: Frame,
}

/// Active drag image overlay positioned over the viewport.
#[derive(Clone, Debug)]
pub struct DragOverlay {
    /// Owning document of the dragged element or fallback resource.
    pub document: DocumentId,
    pub image: Arc<DragImage>,
    /// Offset from the drag image's top-left corner to the pointer hotspot, in CSS pixels.
    pub hotspot: Point,
    /// Current pointer position in viewport CSS pixels.
    pub pointer: Point,
}

impl DragOverlay {
    /// Viewport CSS origin of the drag image's top-left corner.
    pub fn origin(&self) -> Point {
        Point {
            x: self.pointer.x - self.hotspot.x,
            y: self.pointer.y - self.hotspot.y,
        }
    }
}

fn next_id() -> u64 {
    NEXT_DRAG_IMAGE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Snapshot `target` from `fragments` (or `fallback` for a detached `<img>` or
/// `<canvas>`) into a standalone `DragImage`.
pub fn build_drag_image(
    fragments: &FragmentTree,
    mirror: &dyn MirrorRead,
    target: DocumentNode,
    fallback: Option<DragImageFallback>,
    resource_updates: ResourceSeq,
    dpr: f64,
) -> Option<DragImage> {
    build_drag_image_clipped(
        fragments,
        mirror,
        target,
        fallback,
        resource_updates,
        dpr,
        None,
        |_, _| None,
    )
    .map(|(image, _)| image)
}

/// Snapshot `target` from `fragments` (or `fallback` for a detached `<img>` or
/// `<canvas>`), clipping in-document elements to their ancestor scrollports and
/// `visible_viewport` (in the owning document's viewport CSS space).
///
/// Returns `(image, clip_offset)` where `clip_offset` is the shift from the
/// element's unclipped top-left corner to the clipped snapshot's top-left
/// corner so callers can keep the pointer hotspot aligned with the grabbed
/// pixel. Elements completely outside the visible clip (such as off-screen
/// custom `setDragImage` nodes) fall back to their unclipped bounds with zero
/// `clip_offset`.
#[allow(clippy::too_many_arguments)]
pub fn build_drag_image_clipped(
    fragments: &FragmentTree,
    mirror: &dyn MirrorRead,
    target: DocumentNode,
    fallback: Option<DragImageFallback>,
    resource_updates: ResourceSeq,
    dpr: f64,
    visible_viewport: Option<Rect>,
    scroll_offset: impl Fn(DocumentNode, u64) -> Option<Point>,
) -> Option<(DragImage, Point)> {
    if let Some(built) = build_from_fragments(
        fragments,
        mirror,
        target,
        resource_updates,
        dpr,
        visible_viewport,
        &scroll_offset,
    ) {
        return Some(built);
    }
    fallback
        .and_then(|fallback| build_from_fallback(fallback, resource_updates))
        .map(|image| (image, Point::default()))
}

fn is_descendant_or_self(mirror: &dyn MirrorRead, mut node: NodeId, ancestor: NodeId) -> bool {
    let mut guard = 0usize;
    while !node.is_none() && guard < 4096 {
        if node == ancestor {
            return true;
        }
        let Some(parent) = mirror.node(node).and_then(|n| n.links.parent) else {
            return false;
        };
        node = parent;
        guard += 1;
    }
    false
}

fn union_rect(a: Option<Rect>, b: Rect) -> Option<Rect> {
    if b.size.width <= 0.0 || b.size.height <= 0.0 {
        return a;
    }
    Some(match a {
        None => b,
        Some(a) => {
            let x0 = a.origin.x.min(b.origin.x);
            let y0 = a.origin.y.min(b.origin.y);
            let x1 = a.max_x().max(b.max_x());
            let y1 = a.max_y().max(b.max_y());
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        }
    })
}

fn clip_axes(rect: Rect, clip: Rect, axes: [bool; 2]) -> Option<Rect> {
    let x0 = if axes[0] {
        rect.origin.x.max(clip.origin.x)
    } else {
        rect.origin.x
    };
    let y0 = if axes[1] {
        rect.origin.y.max(clip.origin.y)
    } else {
        rect.origin.y
    };
    let x1 = if axes[0] {
        rect.max_x().min(clip.max_x())
    } else {
        rect.max_x()
    };
    let y1 = if axes[1] {
        rect.max_y().min(clip.max_y())
    } else {
        rect.max_y()
    };
    (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
}

fn clip_bounds_to_ancestors(
    fragments: &FragmentTree,
    first_root: FragmentId,
    bounds: Rect,
    document: DocumentId,
    visible_viewport: Option<Rect>,
    scroll_offset: &impl Fn(DocumentNode, u64) -> Option<Point>,
) -> (Rect, Point) {
    let mut visible = bounds;
    let mut scroll_acc = Point::default();
    let mut current_id = first_root;
    let mut root_fixed = false;

    for _ in 0..4096 {
        let Some(curr) = fragments.nodes.get(&current_id) else {
            break;
        };
        let next_id = if matches!(
            curr.style.stacking.position,
            PositionKind::Absolute | PositionKind::Fixed
        ) {
            if curr.style.stacking.position == PositionKind::Fixed
                && curr.containing_block.is_none_or(|cb| cb == fragments.root)
            {
                root_fixed = true;
                break;
            }
            curr.containing_block.or(curr.parent)
        } else {
            curr.parent
        };
        let Some(anc_id) = next_id else {
            break;
        };
        let Some(anc) = fragments.nodes.get(&anc_id) else {
            break;
        };
        if let Some(scroll) = anc.scroll {
            let off = scroll_offset(document.node(scroll.owner), scroll.generation)
                .unwrap_or(scroll.offset);
            visible.origin.x -= off.x;
            visible.origin.y -= off.y;
            scroll_acc.x += off.x;
            scroll_acc.y += off.y;
            if scroll.clip_x || scroll.clip_y {
                let Some(next) =
                    clip_axes(visible, scroll.scrollport, [scroll.clip_x, scroll.clip_y])
                else {
                    return (bounds, Point::default());
                };
                visible = next;
            }
        }
        current_id = anc_id;
    }

    if root_fixed
        && let Some(viewport) = fragments.nodes.get(&fragments.root)
        && let Some(scroll) = viewport.scroll
        && (scroll.clip_x || scroll.clip_y)
    {
        let Some(next) = clip_axes(visible, scroll.scrollport, [scroll.clip_x, scroll.clip_y])
        else {
            return (bounds, Point::default());
        };
        visible = next;
    }

    if let Some(vp_clip) = visible_viewport {
        let Some(next) = visible.intersection(&vp_clip) else {
            return (bounds, Point::default());
        };
        visible = next;
    }

    let clipped = Rect::new(
        visible.origin.x + scroll_acc.x,
        visible.origin.y + scroll_acc.y,
        visible.size.width,
        visible.size.height,
    );
    let shift = Point {
        x: clipped.origin.x - bounds.origin.x,
        y: clipped.origin.y - bounds.origin.y,
    };
    (clipped, shift)
}

fn build_from_fragments(
    fragments: &FragmentTree,
    mirror: &dyn MirrorRead,
    target: DocumentNode,
    resource_updates: ResourceSeq,
    dpr: f64,
    visible_viewport: Option<Rect>,
    scroll_offset: &impl Fn(DocumentNode, u64) -> Option<Point>,
) -> Option<(DragImage, Point)> {
    // Walk the fragment tree top-down so top-level roots belonging to `target`
    // are discovered before their descendants.
    let mut roots = Vec::new();
    let mut stack = vec![fragments.root];
    let mut visited = HashSet::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Some(fragment) = fragments.nodes.get(&id) else {
            continue;
        };
        if fragment.kind != FragmentKind::Viewport
            && is_descendant_or_self(mirror, fragment.owner, target.node)
        {
            roots.push(id);
            continue;
        }
        for &child in fragment.children.iter().rev() {
            stack.push(child);
        }
    }
    if roots.is_empty() {
        return None;
    }

    let mut nodes = BTreeMap::new();
    let mut root_bounds: Option<Rect> = None;
    let mut all_bounds: Option<Rect> = None;
    let mut max_id = 0u64;

    let mut collect = Vec::new();
    for &root in &roots {
        if let Some(fragment) = fragments.nodes.get(&root) {
            root_bounds = union_rect(root_bounds, fragment.border_box);
            collect.push(root);
        }
    }
    while let Some(id) = collect.pop() {
        if nodes.contains_key(&id) {
            continue;
        }
        let Some(fragment) = fragments.nodes.get(&id) else {
            continue;
        };
        max_id = max_id.max(id.0);
        all_bounds = union_rect(all_bounds, fragment.border_box);
        nodes.insert(id, fragment.clone());
        for &child in &fragment.children {
            collect.push(child);
        }
    }

    let unclipped_bounds = root_bounds.or(all_bounds)?;
    let (bounds, clip_offset) = clip_bounds_to_ancestors(
        fragments,
        roots[0],
        unclipped_bounds,
        target.document,
        visible_viewport,
        scroll_offset,
    );
    let size = Size {
        width: bounds.size.width.clamp(0.0, MAX_DRAG_IMAGE_CSS),
        height: bounds.size.height.clamp(0.0, MAX_DRAG_IMAGE_CSS),
    };
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }

    let synthetic_root = FragmentId(max_id.saturating_add(1).max(1));
    for &root in &roots {
        if let Some(fragment) = nodes.get_mut(&root) {
            fragment.parent = Some(synthetic_root);
        }
    }
    let mut root_style = PaintValues::default();
    root_style.art.background_color = CssPaintColor::srgb(0.0, 0.0, 0.0, 0.0);
    let root_rect = Rect::new(bounds.origin.x, bounds.origin.y, size.width, size.height);
    nodes.insert(
        synthetic_root,
        css::Fragment {
            id: synthetic_root,
            owner: mirror.document(),
            kind: FragmentKind::Viewport,
            parent: None,
            containing_block: None,
            children: roots.into_boxed_slice(),
            border_box: root_rect,
            padding: Default::default(),
            border: Default::default(),
            margin: Default::default(),
            first_baseline: None,
            last_baseline: None,
            scrollable_overflow: root_rect,
            scroll: None,
            sticky: None,
            content: css::FragmentContent::None,
            style: Arc::new(root_style),
        },
    );

    let sub_tree = FragmentTree {
        root: synthetic_root,
        nodes,
        caret: None,
        ime_area: None,
        generation: 0,
    };
    let mut frame =
        crate::build_frame_for_document(target.document, &sub_tree, mirror, resource_updates, dpr)
            .ok()?;
    if frame.display_list.is_empty() {
        return None;
    }
    for node in frame.property_trees.scrolls.iter_mut().skip(1) {
        if let Some(offset) = scroll_offset(node.owner, node.generation) {
            node.initial_offset = offset;
        }
    }
    let mut transforms = frame.property_trees.transforms.to_vec();
    transforms[0].local = translation(-bounds.origin.x, -bounds.origin.y, 0.0);
    frame.property_trees.transforms = Arc::from(transforms);
    frame.hit_test = HitTestTree::default();
    frame.ime_area = None;

    Some((
        DragImage {
            id: next_id(),
            size,
            frame,
        },
        clip_offset,
    ))
}

fn build_from_fallback(
    fallback: DragImageFallback,
    resource_updates: ResourceSeq,
) -> Option<DragImage> {
    let (document, source, size) = match fallback {
        DragImageFallback::Image {
            document,
            key,
            size,
        } => (document, ImageSource::Decoded(key), size),
        DragImageFallback::Canvas { id, size } => (
            id.document,
            ImageSource::Canvas {
                id: id.node,
                version: resource_updates,
            },
            size,
        ),
    };
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let dst = Rect::new(
        0.0,
        0.0,
        size.width.min(MAX_DRAG_IMAGE_CSS),
        size.height.min(MAX_DRAG_IMAGE_CSS),
    );
    let src = Rect::new(0.0, 0.0, size.width, size.height);
    let item = DisplayItem {
        document,
        id: ItemId(FragmentId(1), 0),
        bounds: dst,
        properties: PropertyRefs::default(),
        primitive: Primitive::Image(ImageQuad {
            source,
            src,
            dst,
            sampling: SamplingMode::Linear,
        }),
    };
    let frame = Frame {
        focus: Default::default(),
        display_list: Arc::new(vec![item]),
        property_trees: PropertyBuilder::new().finish(),
        hit_test: HitTestTree::default(),
        resource_updates,
        damage: Damage::Full,
        ime_area: None,
        overlay_items: None,
    };
    Some(DragImage {
        id: next_id(),
        size: dst.size,
        frame,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oxreact_types::{
        fragment::{
            AtomId, DisplayKind, Edges, Fragment, FragmentContent, Links, NodeKind, NodeRead,
        },
        render::ImageKey,
    };

    use super::*;

    struct TestMirror {
        doc: NodeId,
        parents: BTreeMap<NodeId, NodeId>,
    }

    impl MirrorRead for TestMirror {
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
                    parent: self.parents.get(&id).copied(),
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

    fn box_fragment(
        id: FragmentId,
        owner: NodeId,
        parent: Option<FragmentId>,
        children: &[FragmentId],
        rect: Rect,
        color: CssPaintColor,
    ) -> Fragment {
        let mut style = PaintValues::default();
        style.stacking.display = DisplayKind::Block;
        style.art.background_color = color;
        Fragment {
            id,
            owner,
            kind: if parent.is_none() {
                FragmentKind::Viewport
            } else {
                FragmentKind::Box
            },
            parent,
            containing_block: parent,
            children: children.to_vec().into_boxed_slice(),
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
        }
    }

    #[test]
    fn build_drag_image_extracts_target_subtree_and_normalizes_origin() {
        let doc = NodeId::new(1, 0).unwrap();
        let target = NodeId::new(2, 0).unwrap();
        let child = NodeId::new(3, 0).unwrap();
        let sibling = NodeId::new(4, 0).unwrap();

        let mirror = TestMirror {
            doc,
            parents: BTreeMap::from([(target, doc), (child, target), (sibling, doc)]),
        };
        let nodes = BTreeMap::from([
            (
                FragmentId(1),
                box_fragment(
                    FragmentId(1),
                    doc,
                    None,
                    &[FragmentId(2), FragmentId(4)],
                    Rect::new(0.0, 0.0, 200.0, 200.0),
                    CssPaintColor::srgb(1.0, 1.0, 1.0, 1.0),
                ),
            ),
            (
                FragmentId(2),
                box_fragment(
                    FragmentId(2),
                    target,
                    Some(FragmentId(1)),
                    &[FragmentId(3)],
                    Rect::new(40.0, 60.0, 80.0, 30.0),
                    CssPaintColor::srgb(0.0, 0.0, 1.0, 1.0),
                ),
            ),
            (
                FragmentId(3),
                box_fragment(
                    FragmentId(3),
                    child,
                    Some(FragmentId(2)),
                    &[],
                    Rect::new(50.0, 65.0, 20.0, 10.0),
                    CssPaintColor::srgb(1.0, 0.0, 0.0, 1.0),
                ),
            ),
            (
                FragmentId(4),
                box_fragment(
                    FragmentId(4),
                    sibling,
                    Some(FragmentId(1)),
                    &[],
                    Rect::new(140.0, 20.0, 40.0, 40.0),
                    CssPaintColor::srgb(0.0, 1.0, 0.0, 1.0),
                ),
            ),
        ]);
        let tree = FragmentTree {
            root: FragmentId(1),
            caret: None,
            ime_area: None,
            nodes,
            generation: 1,
        };

        let image = build_drag_image(
            &tree,
            &mirror,
            oxreact_types::DocumentId::ROOT.node(target),
            None,
            ResourceSeq(3),
            1.0,
        )
        .expect("target subtree should produce a drag image");
        assert_eq!(
            image.size,
            Size {
                width: 80.0,
                height: 30.0
            }
        );
        assert!(image.frame.hit_test.regions.is_empty());
        assert_eq!(image.frame.resource_updates, ResourceSeq(3));
        assert_eq!(
            image.frame.property_trees.transforms[0].local,
            translation(-40.0, -60.0, 0.0)
        );
        // Only target + child rects should be painted (sibling excluded).
        assert_eq!(image.frame.display_list.len(), 2);

        let overlay = DragOverlay {
            document: DocumentId::ROOT,
            image: Arc::new(image),
            hotspot: Point { x: 10.0, y: 12.0 },
            pointer: Point { x: 100.0, y: 80.0 },
        };
        assert_eq!(overlay.origin(), Point { x: 90.0, y: 68.0 });
    }

    #[test]
    fn build_drag_image_uses_fallback_for_detached_img_and_canvas() {
        let doc = NodeId::new(1, 0).unwrap();
        let detached = NodeId::new(9, 0).unwrap();
        let mirror = TestMirror {
            doc,
            parents: BTreeMap::new(),
        };
        let tree = FragmentTree {
            root: FragmentId(1),
            caret: None,
            ime_area: None,
            nodes: BTreeMap::from([(
                FragmentId(1),
                box_fragment(
                    FragmentId(1),
                    doc,
                    None,
                    &[],
                    Rect::new(0.0, 0.0, 100.0, 100.0),
                    CssPaintColor::srgb(1.0, 1.0, 1.0, 1.0),
                ),
            )]),
            generation: 1,
        };

        assert!(
            build_drag_image(
                &tree,
                &mirror,
                oxreact_types::DocumentId::ROOT.node(detached),
                None,
                ResourceSeq(1),
                1.0
            )
            .is_none()
        );

        let img = build_drag_image(
            &tree,
            &mirror,
            oxreact_types::DocumentId::ROOT.node(detached),
            Some(DragImageFallback::Image {
                document: oxreact_types::DocumentId::ROOT,
                key: ImageKey(42),
                size: Size {
                    width: 24.0,
                    height: 16.0,
                },
            }),
            ResourceSeq(5),
            1.0,
        )
        .expect("detached image fallback");
        assert_eq!(
            img.size,
            Size {
                width: 24.0,
                height: 16.0
            }
        );
        assert!(matches!(
            &img.frame.display_list[0].primitive,
            Primitive::Image(ImageQuad {
                source: ImageSource::Decoded(ImageKey(42)),
                ..
            })
        ));

        let canvas = build_drag_image(
            &tree,
            &mirror,
            oxreact_types::DocumentId::ROOT.node(detached),
            Some(DragImageFallback::Canvas {
                id: oxreact_types::DocumentId::ROOT.node(detached),
                size: Size {
                    width: 64.0,
                    height: 32.0,
                },
            }),
            ResourceSeq(7),
            1.0,
        )
        .expect("detached canvas fallback");
        for drag in [&img, &canvas] {
            assert_eq!(
                drag.frame.display_list[0].document,
                oxreact_types::DocumentId::ROOT
            );
            assert!(drag.frame.hit_test.regions.is_empty());
        }
        assert_eq!(
            canvas.size,
            Size {
                width: 64.0,
                height: 32.0
            }
        );
        assert!(matches!(
            &canvas.frame.display_list[0].primitive,
            Primitive::Image(ImageQuad {
                source: ImageSource::Canvas {
                    id,
                    version: ResourceSeq(7),
                },
                ..
            }) if *id == detached
        ));
    }

    #[test]
    fn build_drag_image_clipped_accounts_for_child_document_scroll_and_viewport_clip() {
        use oxreact_types::fragment::ScrollFrame;

        let child_doc = DocumentId(2);
        let doc = NodeId::new(1, 0).unwrap();
        let target = NodeId::new(2, 0).unwrap();
        let mirror = TestMirror {
            doc,
            parents: BTreeMap::from([(target, doc)]),
        };
        let mut viewport = box_fragment(
            FragmentId(1),
            doc,
            None,
            &[FragmentId(2)],
            Rect::new(0.0, 0.0, 120.0, 80.0),
            CssPaintColor::srgb(1.0, 1.0, 1.0, 1.0),
        );
        viewport.scroll = Some(ScrollFrame {
            owner: doc,
            scrollport: Rect::new(0.0, 0.0, 120.0, 80.0),
            content: Rect::new(0.0, 0.0, 120.0, 300.0),
            offset: Point { x: 0.0, y: 50.0 },
            generation: 1,
            gutter: Default::default(),
            scroll_x: false,
            scroll_y: true,
            clip_x: true,
            clip_y: true,
        });
        // Target spans layout y=30..90; scrolled by y=50 -> viewport y=-20..40.
        // Parent clip restricts child visible viewport to y=0..25 -> clipped layout y=50..75.
        let card = box_fragment(
            FragmentId(2),
            target,
            Some(FragmentId(1)),
            &[],
            Rect::new(10.0, 30.0, 80.0, 60.0),
            CssPaintColor::srgb(0.0, 0.0, 1.0, 1.0),
        );
        let tree = FragmentTree {
            root: FragmentId(1),
            caret: None,
            ime_area: None,
            nodes: BTreeMap::from([(FragmentId(1), viewport), (FragmentId(2), card)]),
            generation: 1,
        };

        let (image, shift) = build_drag_image_clipped(
            &tree,
            &mirror,
            child_doc.node(target),
            None,
            ResourceSeq(4),
            1.0,
            Some(Rect::new(0.0, 0.0, 120.0, 25.0)),
            |_, _| None,
        )
        .expect("clipped child drag image");
        assert_eq!(shift, Point { x: 0.0, y: 20.0 });
        assert_eq!(
            image.size,
            Size {
                width: 80.0,
                height: 25.0
            }
        );
        assert_eq!(
            image.frame.property_trees.transforms[0].local,
            translation(-10.0, -50.0, 0.0)
        );
        assert_eq!(image.frame.display_list[0].document, child_doc);

        // Off-screen target completely outside visible viewport falls back to unclipped bounds.
        let (offscreen, off_shift) = build_drag_image_clipped(
            &tree,
            &mirror,
            child_doc.node(target),
            None,
            ResourceSeq(4),
            1.0,
            Some(Rect::new(0.0, 200.0, 120.0, 40.0)),
            |_, _| None,
        )
        .expect("off-screen fallback should remain unclipped");
        assert_eq!(off_shift, Point::default());
        assert_eq!(
            offscreen.size,
            Size {
                width: 80.0,
                height: 60.0
            }
        );

        // Detached child canvas fallback stamps child DocumentId.
        let detached = NodeId::new(9, 0).unwrap();
        let (fallback, fb_shift) = build_drag_image_clipped(
            &tree,
            &mirror,
            child_doc.node(detached),
            Some(DragImageFallback::Canvas {
                id: child_doc.node(detached),
                size: Size {
                    width: 32.0,
                    height: 16.0,
                },
            }),
            ResourceSeq(8),
            1.0,
            Some(Rect::new(0.0, 0.0, 120.0, 25.0)),
            |_, _| None,
        )
        .expect("detached child canvas fallback");
        assert_eq!(fb_shift, Point::default());
        assert_eq!(fallback.frame.display_list[0].document, child_doc);
    }
}
