// SPDX-License-Identifier: MIT

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use oxreact_compositor::{Compositor, FrameMailbox, HitSnapshots, Painter, ScrollOffsets};
use oxreact_paint::{Damage, hit_test};
use oxreact_types::{
    NodeId, Point, Rect, ScrollOffset, Size,
    fragment::{
        AnimatedValue, AnimationDirection, AnimationFill, AnimationKeyframe, ArtValues, AtomId,
        CompositorAnimation, Easing, Filter, Fragment, FragmentId, FragmentKind, FragmentTree,
        LengthPercentage, MirrorRead, NodeKind, NodeRead, PaintColor, PaintValues, Position2D,
        ScrollFrame, Transform,
    },
    host::DeltaMode,
    render::{
        FrameId, FramePainter, FrameTick, ResourceSeq, ResourceUpdate, Viewport, resource_channel,
    },
};

const ROOT: FragmentId = FragmentId(1);
const BOX: FragmentId = FragmentId(2);
const TARGET: NodeId = NodeId::from_raw(0x2_000002);

struct Mirror;

impl MirrorRead for Mirror {
    fn document(&self) -> NodeId {
        NodeId::NONE
    }
    fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
        (id == TARGET).then(|| NodeRead {
            kind: NodeKind::Element,
            links: Default::default(),
            name: None,
            attrs: Vec::new(),
            text: None,
            state: Default::default(),
            own: Default::default(),
            descendants: Default::default(),
            listeners: Default::default(),
        })
    }
    fn atom(&self, _: AtomId) -> Option<&[u16]> {
        None
    }
}

fn tree(x: f32) -> FragmentTree {
    let viewport = Fragment {
        id: ROOT,
        owner: NodeId::NONE,
        kind: FragmentKind::Viewport,
        parent: None,
        containing_block: None,
        children: Box::new([BOX]),
        border_box: Rect::new(0.0, 0.0, 200.0, 200.0),
        padding: Default::default(),
        margin: Default::default(),
        border: Default::default(),
        first_baseline: None,
        last_baseline: None,
        scrollable_overflow: Rect::default(),
        scroll: None,
        sticky: None,
        content: oxreact_types::fragment::FragmentContent::None,
        style: Arc::new(PaintValues::default()),
    };
    let child = Fragment {
        id: BOX,
        owner: TARGET,
        kind: FragmentKind::Box,
        parent: Some(ROOT),
        containing_block: Some(ROOT),
        children: Box::new([]),
        border_box: Rect::new(x, 10.0, 20.0, 20.0),
        padding: Default::default(),
        margin: Default::default(),
        border: Default::default(),
        first_baseline: None,
        last_baseline: None,
        scrollable_overflow: Rect::default(),
        scroll: None,
        sticky: None,
        content: oxreact_types::fragment::FragmentContent::None,
        style: Arc::new(PaintValues {
            art: ArtValues {
                background_color: PaintColor::srgb(1.0, 0.0, 0.0, 1.0),
                ..Default::default()
            },
            ..PaintValues::default()
        }),
    };
    FragmentTree {
        root: ROOT,
        caret: None,
        ime_area: None,
        nodes: [(ROOT, viewport), (BOX, child)].into(),
        generation: 0,
    }
}

fn tick(sequence: u64, epoch: u64) -> FrameTick {
    let now = Instant::now();
    FrameTick {
        sequence,
        vsync: now,
        present_at: now,
        commit_deadline: now,
        viewport: Viewport {
            css: Size {
                width: 200.0,
                height: 200.0,
            },
            device: [400, 400],
            scale: 2.0,
            epoch,
        },
    }
}

#[test]
fn newest_commit_wins_and_damage_recovers_when_the_base_was_skipped() {
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let mut compositor = Compositor::new(mailbox, snapshots.clone());

    let tick = tick(10, 1);
    assert_eq!(
        painter.commit(&tick, &tree(10.0), &Mirror).unwrap(),
        FrameId(1)
    );
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .unwrap()
            .damage,
        &Damage::Full
    );
    assert!(snapshots.latest().is_none());
    assert!(compositor.mark_presented());
    let first_snapshot = snapshots.latest().unwrap();
    assert_eq!(first_snapshot.frame, FrameId(1));
    assert!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .is_none()
    );
    assert_eq!(compositor.current().unwrap().id, FrameId(1));

    painter.commit(&tick, &tree(30.0), &Mirror).unwrap();
    painter.commit(&tick, &tree(60.0), &Mirror).unwrap();
    let adoption = compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert_eq!(adoption.frame.id, FrameId(3));
    assert_eq!(adoption.damage, &Damage::Full);
    assert!(matches!(
        adoption.frame.frame.damage,
        Damage::Rects {
            base: FrameId(2),
            ..
        }
    ));

    painter.commit(&tick, &tree(80.0), &Mirror).unwrap();
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .unwrap()
            .damage,
        &Damage::Rects {
            base: FrameId(3),
            rects: Box::new([
                Rect::new(59.5, 9.5, 21.0, 21.0),
                Rect::new(79.5, 9.5, 21.0, 21.0)
            ]),
        },
    );
    assert_eq!(snapshots.latest().unwrap().frame, FrameId(1));
    assert!(compositor.mark_presented());
    assert!(!compositor.mark_presented());
    let latest_snapshot = snapshots.latest().unwrap();
    assert_eq!(latest_snapshot.frame, FrameId(4));
    assert_eq!(
        hit_test(&first_snapshot, Point { x: 15.0, y: 15.0 })
            .unwrap()
            .target,
        TARGET
    );
    assert_eq!(
        hit_test(&latest_snapshot, Point { x: 85.0, y: 15.0 })
            .unwrap()
            .target,
        TARGET
    );
    assert!(hit_test(&latest_snapshot, Point { x: 15.0, y: 15.0 }).is_none());
}

#[test]
fn only_a_compatible_viewport_and_applied_resources_can_publish_a_hit_snapshot() {
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let (sender, resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender.clone());
    let mut compositor = Compositor::new(mailbox, snapshots.clone());

    let original = tick(1, 1);
    let resized = tick(2, 2);
    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [200, 200],
        })
        .unwrap();
    painter.commit(&original, &tree(10.0), &Mirror).unwrap();
    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [300, 300],
        })
        .unwrap();
    painter.commit(&resized, &tree(30.0), &Mirror).unwrap();

    assert!(
        compositor
            .adopt_latest(original.viewport, ResourceSeq(2))
            .is_none()
    );
    let applied = resources.try_recv().unwrap().seq;
    assert_eq!(applied, ResourceSeq(1));
    assert!(compositor.adopt_latest(resized.viewport, applied).is_none());
    assert!(snapshots.latest().is_none());
    let applied = resources.try_recv().unwrap().seq;
    assert_eq!(applied, ResourceSeq(2));
    let adoption = compositor.adopt_latest(resized.viewport, applied).unwrap();
    assert_eq!(adoption.frame.id, FrameId(2));
    assert_eq!(adoption.damage, &Damage::Full);
    assert!(compositor.mark_presented());
    assert_eq!(snapshots.latest().unwrap().viewport, resized.viewport);
    assert_eq!(
        painter.hit_test(&tree(30.0), &Mirror, Point { x: 35.0, y: 15.0 }),
        Some(TARGET)
    );
}

#[test]
fn a_rejected_commit_leaves_the_previous_commit_available() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let tick = tick(1, 1);
    painter.commit(&tick, &tree(10.0), &Mirror).unwrap();
    let mut invalid = tree(50.0);
    invalid.nodes.remove(&BOX);
    assert!(painter.commit(&tick, &invalid, &Mirror).is_err());
    assert_eq!(mailbox.take_latest().unwrap().id, FrameId(1));
    assert_eq!(
        painter.commit(&tick, &tree(50.0), &Mirror).unwrap(),
        FrameId(2)
    );
}

#[test]
fn late_commit_waits_for_the_following_latch() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let mut compositor = Compositor::new(mailbox, Arc::default());
    let tick = tick(1, 1);
    painter.commit(&tick, &tree(10.0), &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();

    let deadline = Instant::now() - Duration::from_millis(1);
    painter.commit(&tick, &tree(30.0), &Mirror).unwrap();
    assert!(
        compositor
            .adopt_before(tick.viewport, ResourceSeq(0), Some(deadline))
            .is_none()
    );
    assert_eq!(compositor.current().unwrap().id, FrameId(1));
    let next = compositor
        .adopt_before(tick.viewport, ResourceSeq(0), Some(Instant::now()))
        .unwrap();
    assert_eq!(next.frame.id, FrameId(2));
}

#[test]
fn retained_animations_publish_the_sampled_transform_and_restore_unfilled_values() {
    let mailbox = Arc::new(FrameMailbox::default());
    let hits = Arc::new(HitSnapshots::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender).with_hit_snapshots(Arc::clone(&hits));
    let mut compositor = Compositor::new(mailbox, Arc::clone(&hits));
    let tick = tick(1, 1);
    let track = |id, from, to| CompositorAnimation {
        id,
        start: tick.vsync,
        delay_seconds: 0.0,
        duration: Duration::from_secs(2),
        iterations: 1.0,
        direction: AnimationDirection::Normal,
        fill: AnimationFill::None,
        keyframes: Box::new([
            AnimationKeyframe {
                offset: 0.0,
                value: from,
                easing: Easing::Linear,
            },
            AnimationKeyframe {
                offset: 1.0,
                value: to,
                easing: Easing::Linear,
            },
        ]),
    };
    let mut tree = tree(10.0);
    Arc::make_mut(&mut tree.nodes.get_mut(&BOX).unwrap().style)
        .properties
        .animations = Box::new([
        track(
            1,
            AnimatedValue::Transform(Box::new([])),
            AnimatedValue::Transform(Box::new([Transform::Translate {
                xy: Position2D {
                    x: LengthPercentage {
                        px: 60.0,
                        fraction: 0.0,
                    },
                    y: Default::default(),
                },
                z: 0.0,
            }])),
        ),
        track(2, AnimatedValue::Opacity(1.0), AnimatedValue::Opacity(0.0)),
        track(
            3,
            AnimatedValue::Filter(Box::new([])),
            AnimatedValue::Filter(Box::new([Filter::Blur(6.0)])),
        ),
    ]);
    let id = painter.commit(&tick, &tree, &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.latch_animations(tick.vsync).running);
    assert!(compositor.mark_presented());
    let old = hits.latest().unwrap();
    let point = Point { x: 45.0, y: 15.0 };
    assert!(hit_test(&old, point).is_none());

    let sample = compositor.latch_animations(tick.vsync + Duration::from_secs(1));
    assert!(sample.running && sample.changed);
    let frame = compositor.current().unwrap();
    assert_eq!(frame.id, id);
    let effect = &frame.frame.property_trees.effects[1];
    assert_eq!(effect.opacity, 0.5);
    assert_eq!(&*effect.filters, &[oxreact_paint::Filter::Blur(3.0)]);
    assert!(hit_test(&hits.latest().unwrap(), point).is_none());
    assert!(compositor.mark_presented());
    assert_eq!(
        hit_test(&hits.latest().unwrap(), point).unwrap().target,
        TARGET
    );
    assert_eq!(painter.hit_test(&tree, &Mirror, point), Some(TARGET));

    let end = compositor.latch_animations(tick.vsync + Duration::from_secs(2));
    assert!(!end.running && end.changed);
    assert!(compositor.mark_presented());
    let effect = &compositor.current().unwrap().frame.property_trees.effects[1];
    assert_eq!(effect.opacity, 1.0);
    assert!(effect.filters.is_empty());
    assert!(hit_test(&hits.latest().unwrap(), point).is_none());
}

#[test]
fn wheel_presents_new_geometry_without_a_document_commit() {
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let scroll = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&scroll));
    let mut compositor =
        Compositor::new(mailbox, Arc::clone(&snapshots)).with_scroll_offsets(Arc::clone(&scroll));
    let tick = tick(1, 1);
    let mut tree = tree(10.0);
    let root = tree.nodes.get_mut(&ROOT).unwrap();
    root.scroll = Some(ScrollFrame {
        owner: root.owner,
        offset: Point::default(),
        generation: 0,
        scrollport: root.border_box,
        content: Rect::new(0.0, 0.0, 200.0, 400.0),
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    });
    tree.generation = 1;
    Arc::make_mut(&mut root.style).box_paint.scrollbars =
        Some(Arc::new(oxreact_types::fragment::ScrollbarAppearance {
            theme: oxreact_types::engine::ScrollbarTheme::MacOverlay,
            overlay: true,
            left: false,
            thin: false,
            thickness: [0., 15.],
            colors: None,
            custom: None,
        }));
    let frame = painter.commit(&tick, &tree, &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.mark_presented());
    let visible = snapshots.latest().unwrap();
    let pointer = Point { x: 15.0, y: 5.0 };
    assert!(hit_test(&visible, pointer).is_none());

    assert!(scroll.wheel(
        &visible,
        &[oxreact_types::DocumentId::ROOT.node(NodeId::NONE)],
        [0.0, 12.0],
        DeltaMode::Pixel
    ));
    assert!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .is_none()
    );
    assert!(compositor.latch_scroll());
    assert!(compositor.take_scroll_echo().is_empty());
    assert!(hit_test(&snapshots.latest().unwrap(), pointer).is_none());
    assert!(compositor.mark_presented());

    let latched = snapshots.latest().unwrap();
    assert_eq!(latched.frame, frame);
    assert_eq!(hit_test(&latched, pointer).unwrap().target, TARGET);
    assert_eq!(painter.hit_test(&tree, &Mirror, pointer), Some(TARGET));
    assert_eq!(
        compositor.take_scroll_echo(),
        [ScrollOffset {
            owner: oxreact_types::DocumentId::ROOT.node(NodeId::NONE),
            offset: Point { x: 0.0, y: 12.0 },
            generation: 1,
        }]
    );
    assert!(!compositor.latch_scroll());
    assert!(!compositor.mark_presented());
    let list = Arc::clone(&compositor.current().unwrap().frame.display_list);
    let now = tick.vsync;
    let sample = compositor.latch_animations(now);
    assert!(sample.changed && sample.running);
    assert!(compositor.mark_presented());
    let state = |hits: &HitSnapshots| hits.latest().unwrap().scrolls[1].scrollbar_interaction[1];
    assert_eq!(state(&snapshots).overlay_opacity, 1.);
    assert_eq!(
        snapshots.latest().unwrap().scrolls[1].scrollbar_interaction[0].overlay_opacity,
        0.
    );
    let thumb = oxreact_compositor::ScrollbarTarget {
        owner: oxreact_types::DocumentId::ROOT.node(NodeId::NONE),
        slot: 1,
        part: oxreact_types::fragment::ScrollbarPart::Thumb,
    };
    compositor.set_scrollbar_targets(Some(thumb), Some(thumb));
    let later = |ms| now + std::time::Duration::from_millis(ms);
    assert!(compositor.latch_animations(later(50)).running);
    compositor.latch_animations(later(200));
    assert!(compositor.mark_presented());
    assert_eq!(state(&snapshots).expansion, 1.);
    // The document still has generation zero and the unfaded rest state.
    painter.commit(&tick, &tree, &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.latch_animations(later(210));
    compositor.mark_presented();
    let stale = snapshots.latest().unwrap();
    assert_eq!(stale.scrolls[1].initial_offset.y, 12.);
    assert_eq!(stale.scrolls[1].generation, 1);
    assert_eq!(
        state(&snapshots).state,
        oxreact_types::fragment::ScrollbarPartState::Pressed
    );
    assert!(Arc::ptr_eq(
        &list,
        &compositor.current().unwrap().frame.display_list
    ));
    compositor.set_scrollbar_targets(None, None);
    assert!(compositor.latch_animations(later(300)).running);
    assert!(compositor.latch_animations(later(925)).running);
    compositor.mark_presented();
    assert!((state(&snapshots).overlay_opacity - 0.5).abs() < 0.001);
    let end = compositor.latch_animations(later(1100));
    assert!(end.changed && !end.running);
    compositor.mark_presented();
    assert_eq!(state(&snapshots).overlay_opacity, 0.);
}

#[test]
fn an_unchanged_tree_reuses_its_paint_and_follows_new_resources() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender.clone());
    let tick = tick(1, 1);
    let generation = |generation| FragmentTree {
        generation,
        ..tree(10.0)
    };
    let mut commit = |tree: &FragmentTree| {
        painter.commit(&tick, tree, &Mirror).unwrap();
        mailbox.take_latest().unwrap()
    };

    let first = commit(&generation(7));
    let same = commit(&generation(7));
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &same.frame.display_list
    ));
    assert_eq!(
        same.frame.damage,
        Damage::Rects {
            base: first.id,
            rects: Box::new([]),
        }
    );

    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [1, 1],
        })
        .unwrap();
    let drawn = commit(&generation(7));
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &drawn.frame.display_list
    ));
    assert_eq!(drawn.frame.resource_updates, sender.watermark());
    assert_eq!(drawn.frame.damage, Damage::Full);

    for tree in [generation(8), generation(0), generation(0)] {
        let rebuilt = commit(&tree);
        assert!(!Arc::ptr_eq(
            &first.frame.display_list,
            &rebuilt.frame.display_list
        ));
    }
}

#[test]
fn nested_wheel_hits_latch_and_echo_to_their_own_documents() {
    use oxreact_types::{DocumentId, render::EmbeddedDocument};
    let (resources, _updates) = resource_channel();
    let child_resources = resources.child_document().unwrap();
    let child_id = child_resources.document();
    let scroll = Arc::<ScrollOffsets>::default();
    let mailbox = Arc::<FrameMailbox>::default();
    let hits = Arc::<HitSnapshots>::default();
    let mut painter = Painter::new(mailbox.clone(), resources)
        .with_scroll_offsets(scroll.clone())
        .with_hit_snapshots(hits.clone());
    let child_painter = painter.child_painters()(child_resources);
    let mut compositor = Compositor::new(mailbox, hits.clone()).with_scroll_offsets(scroll.clone());
    let port = |size, overflow_y| ScrollFrame {
        owner: NodeId::from_raw(1),
        offset: Point::default(),
        generation: 0,
        scrollport: Rect::new(0., 0., size, size),
        content: Rect::new(0., 0., size, size + overflow_y),
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    };
    let mut parent = tree(10.);
    parent.nodes.get_mut(&ROOT).unwrap().scroll = Some(port(200., 100.));
    let iframe = parent.nodes.get_mut(&BOX).unwrap();
    iframe.kind = FragmentKind::EmbeddedDocument;
    iframe.border_box = Rect::new(10., 10., 80., 80.);
    let mut child = tree(10.);
    let child_root = child.nodes.get_mut(&ROOT).unwrap();
    child_root.border_box = Rect::new(0., 0., 80., 80.);
    child_root.scroll = Some(port(80., 5.));
    let tick = tick(1, 1);
    painter
        .commit_documents(
            &tick,
            &parent,
            &Mirror,
            oxreact_types::render::WindowDocuments {
                children: &[EmbeddedDocument {
                    id: child_id,
                    owner: DocumentId::ROOT.node(TARGET),
                    fragments: &child,
                    mirror: &Mirror,
                }],
                menu: None,
            },
            Default::default(),
        )
        .unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.mark_presented());
    let presented = hits.latest().unwrap();
    let hit = hit_test(&presented, Point { x: 30., y: 30. }).unwrap();
    let local = Point { x: 15., y: 7. };
    assert_eq!(child_painter.hit_test(&child, &Mirror, local), None);
    let node = NodeId::from_raw(1);
    assert_eq!(
        &*hit.scroll_chain,
        &[child_id.node(node), DocumentId::ROOT.node(node)]
    );
    assert!(scroll.wheel(&presented, &hit.scroll_chain, [0., 20.], DeltaMode::Pixel));
    assert!(compositor.latch_scroll());
    assert!(compositor.mark_presented());
    assert_eq!(child_painter.hit_test(&child, &Mirror, local), Some(TARGET));
    let echo = compositor.take_scroll_echo();
    assert_eq!(
        echo.iter()
            .map(|o| (o.owner, o.offset.y))
            .collect::<Vec<_>>(),
        [
            (DocumentId::ROOT.node(node), 15.),
            (child_id.node(node), 5.)
        ]
    );
}

#[test]
fn scrollbar_capture_and_generations_belong_to_the_presented_document() {
    use oxreact_types::{
        DocumentId, engine::ScrollbarTheme, fragment::ScrollbarAppearance, render::EmbeddedDocument,
    };
    let (resources, _updates) = resource_channel();
    let child_resources = resources.child_document().unwrap();
    let child_id = child_resources.document();
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let mut painter = Painter::new(mailbox.clone(), resources).with_scroll_offsets(offsets.clone());
    let mut compositor =
        Compositor::new(mailbox, snapshots.clone()).with_scroll_offsets(offsets.clone());

    // Both viewport scrollers have the same document-local node ID.
    let viewport_tree = |size| {
        let mut tree = tree(10.);
        let root = tree.nodes.get_mut(&ROOT).unwrap();
        root.border_box = Rect::new(0., 0., size, size);
        root.scroll = Some(ScrollFrame {
            owner: TARGET,
            offset: Point::default(),
            generation: 0,
            scrollport: Rect::new(0., 0., size - 15., size),
            content: Rect::new(0., 0., size - 15., size + 400.),
            gutter: oxreact_types::fragment::Edges {
                right: 15.,
                ..Default::default()
            },
            scroll_x: false,
            scroll_y: true,
            clip_x: true,
            clip_y: true,
        });
        Arc::make_mut(&mut root.style).box_paint.scrollbars = Some(Arc::new(ScrollbarAppearance {
            theme: ScrollbarTheme::Fluent,
            overlay: false,
            left: false,
            thin: false,
            thickness: [0., 15.],
            colors: None,
            custom: None,
        }));
        tree
    };
    let mut parent = viewport_tree(200.);
    let iframe = parent.nodes.get_mut(&BOX).unwrap();
    iframe.kind = FragmentKind::EmbeddedDocument;
    iframe.border_box = Rect::new(10., 60., 80., 80.);
    let child = viewport_tree(80.);
    let embedded = [EmbeddedDocument {
        id: child_id,
        owner: DocumentId::ROOT.node(TARGET),
        fragments: &child,
        mirror: &Mirror,
    }];
    let tick = tick(1, 1);
    let frame = painter
        .commit_documents(
            &tick,
            &parent,
            &Mirror,
            oxreact_types::render::WindowDocuments {
                children: &embedded,
                menu: None,
            },
            Default::default(),
        )
        .unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.mark_presented());
    let list = compositor.current().unwrap().frame.display_list.clone();
    let outer = DocumentId::ROOT.node(TARGET);
    let inner = child_id.node(TARGET);
    for (point, owner, value, generation) in [
        (Point { x: 192., y: 30. }, outer, 41., 1),
        (Point { x: 84., y: 50. }, inner, 63., 1),
        (Point { x: 192., y: 80. }, outer, 94., 2),
    ] {
        let snapshot = snapshots.latest().unwrap();
        let hit = snapshot
            .scrollbar_at(point)
            .expect("presented vertical scrollbar");
        assert_eq!(hit.node.owner, owner);
        let axis = hit.axis.unwrap();
        let captured = snapshot
            .captured_scrollbar(owner, axis as usize, Point { x: 170., y: 180. })
            .unwrap();
        assert_eq!(captured.node.owner, owner);
        assert!(offsets.scrollbar(captured.node, axis, value, false));
        assert!(compositor.latch_scroll());
        assert!(compositor.take_scroll_echo().is_empty());
        assert!(compositor.mark_presented());
        assert_eq!(snapshots.latest().unwrap().frame, frame);
        assert!(Arc::ptr_eq(
            &list,
            &compositor.current().unwrap().frame.display_list
        ));
        assert_eq!(
            compositor.take_scroll_echo(),
            [ScrollOffset {
                owner,
                offset: Point { x: 0., y: value },
                generation
            }]
        );
    }
    painter
        .commit_documents(
            &tick,
            &parent,
            &Mirror,
            oxreact_types::render::WindowDocuments {
                children: &embedded,
                menu: None,
            },
            Default::default(),
        )
        .unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.mark_presented();
    let stale = snapshots.latest().unwrap();
    for (owner, value, generation) in [(outer, 94., 2), (inner, 63., 1)] {
        let node = stale
            .scrolls
            .iter()
            .find(|node| node.owner == owner && node.axes[1])
            .unwrap();
        assert_eq!(
            (node.initial_offset.y, node.generation),
            (value, generation)
        );
    }
}

#[test]
fn a_private_menu_shares_the_frame_and_offsets_app_hits_and_ime() {
    use oxreact_types::{
        DocumentId,
        fragment::ImeArea,
        render::{MenuSnapshot, WindowDocuments},
    };
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _receiver) = resource_channel();
    let menu_sender = sender.child_document().unwrap();
    let menu_id = menu_sender.document();
    let snapshots = Arc::new(HitSnapshots::default());
    let overlay = Arc::new(oxreact_compositor::DragOverlaySlot::default());
    let mut compositor = Compositor::new(mailbox.clone(), snapshots.clone());
    let mut painter = Painter::new(mailbox.clone(), sender)
        .with_hit_snapshots(snapshots.clone())
        .with_drag_overlay(overlay.clone());
    let mut app = tree(10.);
    let area = Rect::new(15., 12., 1., 14.);
    app.ime_area = Some(ImeArea::Field(area));
    app.caret = Some(oxreact_types::fragment::InsertionCaret {
        fragment: BOX,
        host: TARGET,
        focus: (TARGET, 0),
        upstream: false,
        edit_revision: 0,
    });
    app.nodes.get_mut(&BOX).unwrap().content =
        oxreact_types::fragment::FragmentContent::EditingRect(PaintColor::BLACK);
    app.generation = 1;
    let mut menu = tree(10.);
    menu.generation = 1;
    let tick = tick(1, 1);
    let docs = WindowDocuments {
        children: &[],
        menu: Some(MenuSnapshot {
            id: menu_id,
            fragments: &menu,
            mirror: &Mirror,
            app_viewport: Rect::new(0., 24., 200., 176.),
            active: true,
        }),
    };
    painter
        .commit_documents(&tick, &app, &Mirror, docs, Default::default())
        .unwrap();
    let first = compositor
        .adopt_latest(tick.viewport, menu_sender.watermark())
        .unwrap()
        .frame
        .clone();
    compositor.mark_presented();
    assert_eq!(
        first.frame.window_ime_area(),
        Some(Rect::new(15., 36., 1., 14.))
    );
    assert_eq!(first.frame.focus.active_document, DocumentId::ROOT);
    let hits = oxreact_paint::HitSnapshot::new(&first);
    assert_eq!(hits.regions.active_menu, Some(menu_id));
    assert_eq!(
        hit_test(&hits, Point { x: 15., y: 15. }).unwrap().document,
        menu_id
    );
    let hit = hit_test(&hits, Point { x: 15., y: 39. }).unwrap();
    assert_eq!(
        (hit.document, hit.local),
        (DocumentId::ROOT, Point { x: 15., y: 15. })
    );
    painter
        .commit_documents(&tick, &app, &Mirror, docs, Default::default())
        .unwrap();
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &mailbox.take_latest().unwrap().frame.display_list
    ));
    // Taking keyboard input in the menu preserves the app field's blink
    // deadline and its candidate rectangle, including during the off phase.
    let off_tick = FrameTick {
        vsync: painter.next_caret_blink().unwrap(),
        ..tick
    };
    painter
        .commit_documents(&off_tick, &app, &Mirror, docs, Default::default())
        .unwrap();
    let off = mailbox.take_latest().unwrap();
    assert_eq!(
        off.frame.display_list.len() + 1,
        first.frame.display_list.len()
    );
    assert_eq!(off.frame.window_ime_area(), first.frame.window_ime_area());
    assert_eq!(off.frame.hit_test.active_menu, Some(menu_id));
    let mut dismissed = docs;
    dismissed.menu.as_mut().unwrap().active = false;
    painter
        .commit_documents(&off_tick, &app, &Mirror, dismissed, Default::default())
        .unwrap();
    let closed = mailbox.take_latest().unwrap();
    assert!(closed.frame.hit_test.active_menu.is_none());
    assert_eq!(closed.frame.window_ime_area(), off.frame.window_ime_area());
    // Drag pointers arrive in window coordinates (the DOM reports screenX and
    // screenY, which already include the menu bar), so the overlay uses them
    // unchanged.
    let pointer = Point { x: 15., y: 36. };
    painter.set_drag_image(
        &app,
        &Mirror,
        Some(oxreact_types::render::DragImageSpec {
            target: oxreact_types::DocumentId::ROOT.node(TARGET),
            hotspot: Point::default(),
            pointer,
            dpr: 2.,
        }),
        None,
    );
    assert_eq!(
        overlay.snapshot().1.unwrap().pointer,
        Point { x: 15., y: 36. }
    );
    painter.move_drag_image(Point { x: 65., y: 42. });
    assert_eq!(
        overlay.snapshot().1.unwrap().pointer,
        Point { x: 65., y: 42. }
    );
    painter.commit(&off_tick, &app, &Mirror).unwrap();
    let cleared = mailbox.take_latest().unwrap();
    assert_eq!(cleared.frame.window_ime_area(), Some(area));
    assert!(cleared.frame.hit_test.active_menu.is_none());
}

#[test]
fn a_continuous_stream_of_late_commits_still_advances_every_latch() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let mut compositor = Compositor::new(mailbox.clone(), Arc::default());
    let tick = tick(1, 1);
    for index in 1..=10 {
        let cutoff = tick.vsync + Duration::from_millis(index * 16);
        painter.commit(&tick, &tree(index as f32), &Mirror).unwrap();
        let mut frame = mailbox.take_latest().unwrap();
        Arc::make_mut(&mut frame)
            .publication
            .as_mut()
            .unwrap()
            .committed = cutoff + Duration::from_millis(1);
        mailbox.publish(frame);
        let frame = compositor.adopt_before(tick.viewport, ResourceSeq(0), Some(cutoff));
        assert_eq!(
            frame.map(|a| a.frame.id),
            (index > 1).then_some(FrameId(index - 1))
        );
        assert!(compositor.has_pending_frame());
    }
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .unwrap()
            .frame
            .id,
        FrameId(10)
    );
    assert!(!compositor.has_pending_frame());
}

#[test]
fn a_publish_during_drain_cannot_displace_the_frame_whose_prefix_was_drained() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender.clone());
    let mut compositor = Compositor::new(mailbox, Arc::default());
    let tick = tick(1, 1);
    painter.commit(&tick, &tree(10.0), &Mirror).unwrap();
    let through = compositor.latch_prefix(tick.viewport, None);
    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [300, 300],
        })
        .unwrap();
    painter.commit(&tick, &tree(20.0), &Mirror).unwrap();
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, through)
            .unwrap()
            .frame
            .id,
        FrameId(1)
    );
    let through = compositor.latch_prefix(tick.viewport, None);
    assert_eq!(through, ResourceSeq(1));
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, through)
            .unwrap()
            .frame
            .id,
        FrameId(2)
    );
}
