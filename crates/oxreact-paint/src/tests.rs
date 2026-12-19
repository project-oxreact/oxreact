// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Arc};

use crate::{
    ClipShape, DisplayItem, Primitive, RoundedRect, build_resolved_frame, hit_test_tree,
    hit_test_tree_all, input::*,
};
use kurbo::Shape;
use oxreact_types::{
    NodeId, Point, Rect, Size,
    host::ListenerFlags,
    render::{ImageKey, PaintError, ResourceSeq},
};

fn point(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn node(id: u64) -> NodeId {
    NodeId::new(u32::try_from(id).unwrap(), 0).unwrap()
}

fn fragment(id: u64, parent: Option<u64>, children: &[u64], style: PaintValues) -> Fragment {
    Fragment {
        id: FragmentId(id),
        owner: node(id),
        kind: if parent.is_none() {
            FragmentKind::Viewport
        } else {
            FragmentKind::Box
        },
        parent: parent.map(FragmentId),
        containing_block: parent.map(FragmentId),
        children: children.iter().copied().map(FragmentId).collect(),
        border_box: Rect::new(0.0, 0.0, 100.0, 100.0),
        padding: [0.0; 4],
        border: [0.0; 4],
        margin: [0.0; 4],
        scroll: None,
        sticky: None,
        content: FragmentContent::None,
        style: Arc::new(style),
    }
}

fn ink() -> PaintValues {
    PaintValues {
        background: crate::PaintColor::srgb([0.0, 0.0, 1.0, 1.0]),
        ..PaintValues::default()
    }
}

fn tree(fragments: impl IntoIterator<Item = Fragment>) -> FragmentTree {
    FragmentTree {
        document: oxreact_types::DocumentId::ROOT,
        root: FragmentId(1),
        nodes: fragments
            .into_iter()
            .map(|fragment| (fragment.id, fragment))
            .collect(),
    }
}

#[derive(Debug, Default)]
struct Mirror {
    parent: BTreeMap<NodeId, NodeId>,
    listeners: BTreeMap<NodeId, ListenerFlags>,
    hovered: Option<NodeId>,
}

impl MirrorRead for Mirror {
    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.parent.get(&id).copied()
    }

    fn is_element(&self, id: NodeId) -> bool {
        id.slot() > 1
    }

    fn listeners(&self, id: NodeId) -> ListenerFlags {
        self.listeners.get(&id).copied().unwrap_or_default()
    }

    fn is_hovered(&self, id: NodeId) -> bool {
        self.hovered == Some(id)
    }
}

#[test]
fn stacking_contexts_sort_and_group_in_css_paint_order() {
    let tree = tree([
        fragment(1, None, &[2, 3, 4, 5, 6, 7, 8, 9, 10, 13], ink()),
        fragment(
            2,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(3),
                ..ink()
            },
        ),
        fragment(
            3,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(-1),
                ..ink()
            },
        ),
        fragment(
            4,
            Some(1),
            &[],
            PaintValues {
                display: Display::Inline,
                ..ink()
            },
        ),
        fragment(
            5,
            Some(1),
            &[],
            PaintValues {
                floating: true,
                ..ink()
            },
        ),
        fragment(6, Some(1), &[], ink()),
        fragment(
            7,
            Some(1),
            &[11],
            PaintValues {
                position: Position::Relative,
                ..ink()
            },
        ),
        fragment(
            8,
            Some(1),
            &[12],
            PaintValues {
                opacity: 0.5,
                ..ink()
            },
        ),
        fragment(
            9,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(-2),
                ..ink()
            },
        ),
        fragment(
            10,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(3),
                ..ink()
            },
        ),
        fragment(
            11,
            Some(7),
            &[],
            PaintValues {
                position: Position::Relative,
                z_index: Some(5),
                ..ink()
            },
        ),
        fragment(
            12,
            Some(8),
            &[],
            PaintValues {
                position: Position::Relative,
                z_index: Some(99),
                ..ink()
            },
        ),
        fragment(
            13,
            Some(1),
            &[],
            PaintValues {
                top_layer: Some(0),
                ..ink()
            },
        ),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let order: Vec<_> = frame.display_list.iter().map(|item| item.id.0.0).collect();
    assert_eq!(order, [1, 9, 3, 6, 5, 4, 7, 8, 12, 2, 10, 11, 13]);
    let regions: Vec<_> = frame
        .hit_test
        .regions
        .iter()
        .map(|region| region.target.slot())
        .collect();
    assert_eq!(regions, [9, 3, 6, 5, 4, 7, 8, 12, 2, 10, 11, 13]);
    assert_eq!(
        frame.display_list[7].properties.effect,
        frame.display_list[8].properties.effect
    );
    assert_eq!(frame.property_trees.effects[1].opacity, 0.5);
}

#[test]
fn invisible_and_pointer_excluded_regions_pass_hits_through() {
    let tree = tree([
        fragment(1, None, &[2, 3, 4], ink()),
        fragment(2, Some(1), &[], PaintValues::default()),
        fragment(
            3,
            Some(1),
            &[],
            PaintValues {
                pointer_events: false,
                ..ink()
            },
        ),
        fragment(
            4,
            Some(1),
            &[],
            PaintValues {
                visible: false,
                ..ink()
            },
        ),
    ]);
    let mut mirror = Mirror::default();
    mirror.parent.insert(node(2), node(1));
    mirror
        .listeners
        .insert(node(1), ListenerFlags::NON_PASSIVE_WHEEL);
    mirror
        .listeners
        .insert(NodeId::NONE, ListenerFlags::NON_PASSIVE_TOUCHMOVE);
    let frame = build_resolved_frame(&tree, &mirror, ResourceSeq(4)).unwrap();
    assert_eq!(frame.resource_updates, ResourceSeq(4));
    assert_eq!(frame.display_list.len(), 2);
    assert_eq!(frame.hit_test.regions[0].listeners.bits(), 3);
    assert_eq!(
        hit_test_tree(&frame.hit_test, &frame.property_trees, point(5.0, 5.0)),
        Some(node(2))
    );
}

#[test]
fn every_element_under_a_point_is_listed_topmost_first() {
    let tree = tree([
        fragment(1, None, &[2, 3, 4], PaintValues::default()),
        fragment(2, Some(1), &[], ink()),
        fragment(4, Some(1), &[], ink()),
        fragment(
            3,
            Some(1),
            &[],
            PaintValues {
                pointer_events: false,
                ..ink()
            },
        ),
    ]);
    let mut mirror = Mirror::default();
    mirror.parent.insert(node(2), node(1));
    mirror.parent.insert(node(3), node(1));
    mirror.parent.insert(node(4), node(1));
    let frame = build_resolved_frame(&tree, &mirror, ResourceSeq(0)).unwrap();
    let all = hit_test_tree_all(&frame.hit_test, &frame.property_trees, point(5.0, 5.0));
    assert_eq!(
        all,
        [node(4), node(2)],
        "the last painted is topmost; pointer-events: none is left out"
    );
    assert_eq!(
        all.len(),
        all.iter().collect::<std::collections::HashSet<_>>().len()
    );
    assert_eq!(
        hit_test_tree(&frame.hit_test, &frame.property_trees, point(5.0, 5.0)),
        Some(node(4)),
        "the single hit is the first of the list"
    );
    assert!(
        hit_test_tree_all(&frame.hit_test, &frame.property_trees, point(500.0, 500.0)).is_empty()
    );
}

#[test]
fn property_trees_preserve_ancestor_clips_and_transform_spaces() {
    let mut scroller = fragment(
        2,
        Some(1),
        &[3, 4],
        PaintValues {
            transform: Some([
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [50.0, 0.0, 0.0, 1.0],
            ]),
            opacity: 0.6,
            radii: [Size {
                width: 10.0,
                height: 10.0,
            }; 4],
            ..ink()
        },
    );
    scroller.border_box = Rect::new(0.0, 0.0, 50.0, 50.0);
    scroller.scroll = Some(ScrollFrame {
        owner: node(2),
        scrollport: scroller.border_box,
        content: Rect::new(0.0, 0.0, 100.0, 100.0),
        scroll_x: true,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [true; 2],
        offset: point(2.0, 3.0),
        generation: 7,
    });
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        scroller,
        fragment(3, Some(2), &[], ink()),
        fragment(
            4,
            Some(2),
            &[],
            PaintValues {
                transform: Some([[0.0; 4]; 4]),
                position: Position::Relative,
                z_index: Some(1),
                ..ink()
            },
        ),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let props = &frame.property_trees;
    assert_eq!(
        (
            props.transforms.len(),
            props.clips.len(),
            props.effects.len(),
            props.scrolls.len()
        ),
        (4, 2, 2, 2)
    );
    let scroller = &frame.display_list[0];
    let child = &frame.display_list[1];
    assert_eq!(
        props.transforms[child.properties.transform.0 as usize].parent,
        scroller.properties.transform
    );
    assert_eq!(
        props.clips[child.properties.clip.0 as usize].space,
        scroller.properties.transform
    );
    assert_eq!(
        props.scrolls[child.properties.scroll.0 as usize].space,
        scroller.properties.transform
    );
    assert_eq!(child.properties.effect, scroller.properties.effect);
    assert_eq!(
        &*frame.hit_test.regions[1].scroll_chain,
        &[oxreact_types::DocumentId::ROOT.node(node(2))]
    );
    assert_eq!(props.scrolls[1].initial_offset, point(2.0, 3.0));
    assert_eq!(props.scrolls[1].generation, 7);
    let hit = |x, y| hit_test_tree(&frame.hit_test, props, point(x, y));
    assert_eq!(hit(70.0, 20.0), Some(node(3)));
    assert_eq!(hit(51.0, 1.0), None);
    assert_eq!(hit(49.0, 20.0), None);
    assert_eq!(hit(101.0, 20.0), None);
}

#[test]
fn path_clips_respect_even_odd_and_absolute_children_can_escape_overflow() {
    let mut path = kurbo::Rect::new(0.0, 0.0, 100.0, 100.0).to_path(0.01);
    path.extend(kurbo::Rect::new(20.0, 20.0, 80.0, 80.0).path_elements(0.01));
    let mut clipper = fragment(
        2,
        Some(1),
        &[3],
        PaintValues {
            clip: Some(ClipShape::Path(Arc::new(path), crate::FillRule::EvenOdd)),
            ..PaintValues::default()
        },
    );
    clipper.scroll = Some(ScrollFrame {
        owner: node(2),
        scrollport: Rect::new(0.0, 0.0, 10.0, 10.0),
        content: Rect::new(0.0, 0.0, 100.0, 100.0),
        scroll_x: false,
        scroll_y: false,
        clip_x: true,
        clip_y: true,
        wheel_axes: [true; 2],
        offset: Point::default(),
        generation: 0,
    });
    let mut abs = fragment(
        3,
        Some(2),
        &[],
        PaintValues {
            position: Position::Absolute,
            ..ink()
        },
    );
    abs.containing_block = Some(FragmentId(1));
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        clipper,
        abs,
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let hit = |x, y| hit_test_tree(&frame.hit_test, &frame.property_trees, point(x, y));
    assert_eq!(hit(15.0, 15.0), Some(node(3)));
    assert_eq!(hit(40.0, 40.0), None);
}

#[test]
fn cover_uses_bitmap_source_geometry_and_clips_the_content_box() {
    let mut image = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            object_fit: ObjectFit::Cover,
            ..ink()
        },
    );
    image.content = FragmentContent::Image {
        key: ImageKey(5),
        intrinsic_size: Size {
            width: 200.0,
            height: 100.0,
        },
    };
    image.padding = [10.0; 4];
    let tree = tree([fragment(1, None, &[2], PaintValues::default()), image]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(1)).unwrap();
    let image = &frame.display_list[1];
    let Primitive::Image(quad) = image.primitive else {
        panic!("expected replaced image")
    };
    assert_eq!(quad.src, Rect::new(0.0, 0.0, 200.0, 100.0));
    assert_eq!(quad.dst, Rect::new(-30.0, 10.0, 160.0, 80.0));
    assert_eq!(image.bounds, Rect::new(10.0, 10.0, 80.0, 80.0));
    assert_eq!(
        frame.property_trees.clips[image.properties.clip.0 as usize].shape,
        Some(ClipShape::RoundedRect(RoundedRect::new(
            image.bounds,
            [Size::default(); 4]
        ))),
    );
}

#[test]
fn invalid_tree_links_are_rejected_before_any_frame_is_built() {
    let tree = tree([
        fragment(1, None, &[2], ink()),
        fragment(2, Some(1), &[1], ink()),
    ]);
    assert!(matches!(
        build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)),
        Err(PaintError::InvalidFragment(1)),
    ));
}

#[test]
fn outlines_and_text_decorations_keep_their_paint_order() {
    use crate::{BorderSide, BorderStyle, ColorSpace, PaintColor, Shadow};
    use oxreact_types::render::{FontInstanceId, GlyphKey};

    let color = PaintColor {
        space: ColorSpace::Srgb,
        rgba: [0.0, 0.0, 0.0, 1.0],
    };
    let border = BorderSide {
        width: 2.0,
        style: BorderStyle::Dashed,
        color,
        current_color: false,
    };
    let shadow = Shadow {
        offset: point(2.0, 2.0),
        blur: 4.0,
        spread: 0.0,
        color,
        inset: false,
    };
    let panel = fragment(
        2,
        Some(1),
        &[3],
        PaintValues {
            border: [border; 4],
            shadows: Box::new([
                shadow,
                Shadow {
                    inset: true,
                    ..shadow
                },
            ]),
            outline: Some(Outline {
                side: border,
                offset: 1.0,
            }),
            ..ink()
        },
    );
    let key = GlyphKey {
        font: FontInstanceId(42),
        glyph_id: 5,
        phase: [0, 0],
        scale: 1,
    };
    let mut text = fragment(3, Some(2), &[], PaintValues::default());
    text.kind = FragmentKind::Text;
    text.content = FragmentContent::Text(Box::new([PositionedRun {
        glyphs: Box::new([(key, point(3.0, 10.0))]),
        under_and_overlines: Box::new([(Rect::new(3.0, 12.0, 10.0, 1.0), color)]),
        line_through: Box::new([(Rect::new(3.0, 8.0, 10.0, 1.0), color)]),
    }]));
    let tree = tree([fragment(1, None, &[2], PaintValues::default()), panel, text]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(1)).unwrap();
    let items: Vec<_> = frame
        .display_list
        .iter()
        .map(|item| &item.primitive)
        .collect();
    assert!(matches!(
        items.as_slice(),
        [
            Primitive::Shadow { shadow: Shadow { inset: false, .. }, .. },
            Primitive::RoundedRect { .. },
            Primitive::Shadow { shadow: Shadow { inset: true, .. }, .. },
            Primitive::Border { .. },
            Primitive::RoundedRect { .. },
            Primitive::GlyphRun(run),
            Primitive::RoundedRect { .. },
            Primitive::Border { .. },
        ] if *run.glyphs == [(key, point(3.0, 10.0))]
    ));
    assert_eq!(
        frame.display_list.last().unwrap().bounds,
        Rect::new(-3.0, -3.0, 106.0, 106.0)
    );
}

#[test]
fn nested_positioned_auto_boxes_keep_preorder_in_the_outer_context() {
    let positioned = || PaintValues {
        position: Position::Relative,
        ..ink()
    };
    let tree = tree([
        fragment(1, None, &[2, 4], PaintValues::default()),
        fragment(2, Some(1), &[3], positioned()),
        fragment(3, Some(2), &[], positioned()),
        fragment(4, Some(1), &[], positioned()),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let order: Vec<_> = frame.display_list.iter().map(|item| item.id.0.0).collect();
    assert_eq!(order, [2, 3, 4]);
}

#[test]
fn perspective_hit_testing_projects_onto_the_transformed_quad() {
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        fragment(
            2,
            Some(1),
            &[],
            PaintValues {
                transform: Some([
                    [1.0, 0.0, 0.0, 0.01],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ]),
                ..ink()
            },
        ),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let hit = |x, y| hit_test_tree(&frame.hit_test, &frame.property_trees, point(x, y));
    assert_eq!(hit(45.0, 20.0), Some(node(2)));
    assert_eq!(hit(60.0, 20.0), None);
}

#[test]
fn opacity_zero_paints_nothing_but_still_takes_hits() {
    use oxreact_types::fragment::{
        AnimatedValue, AnimationDirection, AnimationFill, AnimationKeyframe, CompositorAnimation,
        Easing,
    };
    let hidden = |id, children: &[u64], animations: &[CompositorAnimation]| {
        fragment(
            id,
            Some(1),
            children,
            PaintValues {
                opacity: 0.0,
                animations: Arc::from(animations),
                ..ink()
            },
        )
    };
    let fade_in = CompositorAnimation {
        id: 1,
        start: std::time::Instant::now(),
        delay_seconds: 0.0,
        duration: std::time::Duration::from_secs(1),
        iterations: 1.0,
        direction: AnimationDirection::Normal,
        fill: AnimationFill::Both,
        keyframes: Box::new([0.0, 1.0].map(|offset| AnimationKeyframe {
            offset,
            value: AnimatedValue::Opacity(offset),
            easing: Easing::Linear,
        })),
    };
    let tree = tree([
        fragment(1, None, &[2, 4, 5], PaintValues::default()),
        hidden(2, &[3], &[]),
        fragment(3, Some(2), &[], ink()),
        hidden(4, &[], std::slice::from_ref(&fade_in)),
        fragment(5, Some(1), &[], ink()),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let mut painted: Vec<_> = frame.display_list.iter().map(|item| item.id.0.0).collect();
    painted.sort_unstable();
    assert_eq!(
        painted,
        [4, 5],
        "the static opacity-0 box and its child paint nothing"
    );
    let mut hits: Vec<_> = frame
        .hit_test
        .regions
        .iter()
        .map(|region| region.target)
        .collect();
    hits.sort_unstable();
    assert_eq!(hits, [node(2), node(3), node(4), node(5)]);
}

#[test]
fn removing_a_document_invalidates_only_its_own_display_item() {
    use crate::{CommittedFrame, Damage, frame_damage};
    use oxreact_types::{
        DocumentId,
        render::{FrameId, Viewport},
    };

    let make_frame = |documents: &[(DocumentId, f32)]| {
        let scene = tree([fragment(1, None, &[], PaintValues::default())]);
        let mut frame = build_resolved_frame(&scene, &Mirror::default(), ResourceSeq(0)).unwrap();
        let items = Arc::get_mut(&mut frame.display_list).unwrap();
        for &(document, x) in documents {
            let mut local = fragment(1, None, &[], ink());
            local.border_box = Rect::new(x, 10.0, 20.0, 20.0);
            let mut child =
                build_resolved_frame(&tree([local]), &Mirror::default(), ResourceSeq(0)).unwrap();
            let child_items = Arc::get_mut(&mut child.display_list).unwrap();
            assert_eq!(child_items.len(), 1);
            child_items[0].document = document;
            items.append(child_items);
        }
        frame
    };
    let viewport = Viewport {
        css: Size {
            width: 200.0,
            height: 100.0,
        },
        device: [200, 100],
        scale: 1.0,
        epoch: 1,
    };
    let left = (DocumentId(1), 10.0);
    let right = (DocumentId(2), 150.0);
    let previous = CommittedFrame {
        id: FrameId(1),
        viewport,
        frame: make_frame(&[left, right]),
        drag_overlay: None,
        debug: None,
        publication: None,
    };
    assert_eq!(
        frame_damage(&previous, viewport, &make_frame(&[right])),
        Damage::Rects {
            base: previous.id,
            rects: Box::new([Rect::new(9.0, 9.0, 22.0, 22.0)]),
        }
    );
}

#[test]
fn presented_overlay_hits_respect_visibility_transforms_and_occlusion() {
    use oxreact_types::{
        engine::ScrollbarTheme,
        fragment::{ScrollbarAppearance, ScrollbarPart},
        render::{FrameId, Viewport},
    };
    let mut scroller = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            transform: Some(crate::properties::translation(20., 0., 0.)),
            scrollbars: Some(Arc::new(ScrollbarAppearance {
                theme: ScrollbarTheme::MacOverlay,
                overlay: true,
                left: false,
                thin: false,
                thickness: [0., 15.],
                colors: None,
                custom: None,
            })),
            ..ink()
        },
    );
    scroller.scroll = Some(ScrollFrame {
        owner: node(2),
        scrollport: scroller.border_box,
        content: Rect::new(0., 0., 100., 400.),
        offset: Point::default(),
        generation: 0,
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [false, true],
    });
    let mut cover = fragment(
        3,
        Some(1),
        &[],
        PaintValues {
            position: Position::Absolute,
            z_index: Some(2),
            ..ink()
        },
    );
    cover.border_box = Rect::new(110., 10., 10., 12.);
    let tree = tree([fragment(1, None, &[2, 3], ink()), scroller, cover]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let mut commit = crate::CommittedFrame {
        id: FrameId(1),
        viewport: Viewport {
            css: Size {
                width: 200.,
                height: 200.,
            },
            device: [200, 200],
            scale: 1.,
            epoch: 1,
        },
        frame,
        publication: None,
        drag_overlay: None,
        debug: None,
    };
    let snapshot = crate::HitSnapshot::new(&commit);
    assert!(snapshot.scrollbar_at(point(115., 6.)).is_none());
    commit.frame.property_trees.scrolls[1].scrollbar_interaction[1].overlay_opacity = 1.;
    let snapshot = crate::HitSnapshot::new(&commit);
    assert_eq!(
        snapshot.scrollbar_at(point(115., 6.)).unwrap().part,
        Some(ScrollbarPart::Thumb)
    );
    assert!(snapshot.scrollbar_at(point(115., 14.)).is_none());
    let outside = snapshot
        .captured_scrollbar(
            oxreact_types::DocumentId::ROOT.node(node(2)),
            1,
            point(160., 250.),
        )
        .unwrap();
    assert_eq!(outside.local, point(140., 250.));
}

#[test]
fn child_paint_and_hits_follow_the_rounded_transformed_iframe_below_an_overlay() {
    use oxreact_types::{
        DocumentId,
        render::{FrameId, Viewport},
    };
    let root = DocumentId::ROOT;
    let child = DocumentId(1);
    let mut iframe = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            position: Position::Relative,
            transform: Some(crate::properties::translation(20., 0., 0.)),
            radii: [Size {
                width: 20.,
                height: 20.,
            }; 4],
            ..ink()
        },
    );
    iframe.kind = FragmentKind::EmbeddedDocument;
    iframe.border_box = Rect::new(10., 10., 80., 80.);
    iframe.border = [2.; 4];
    iframe.padding = [3.; 4];
    let mut overlay = fragment(
        3,
        Some(1),
        &[],
        PaintValues {
            position: Position::Relative,
            z_index: Some(2),
            ..ink()
        },
    );
    overlay.border_box = Rect::new(50., 40., 10., 10.);
    let parent = tree([
        fragment(1, None, &[2, 3], PaintValues::default()),
        iframe,
        overlay,
    ]);
    let mut fixed = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            position: Position::Fixed,
            top_layer: Some(1),
            ..ink()
        },
    );
    fixed.containing_block = None;
    let mut contents = tree([fragment(1, None, &[2], PaintValues::default()), fixed]);
    contents.document = child;
    let frame = crate::build_resolved_documents(
        &parent,
        &Mirror::default(),
        ResourceSeq(0),
        BTreeMap::from([(root.node(node(2)), (contents, Mirror::default()))]),
        None,
        Default::default(),
        Default::default(),
    )
    .unwrap();
    assert_eq!(
        frame
            .display_list
            .iter()
            .map(|i| (i.document, i.id.0.0))
            .collect::<Vec<_>>(),
        [(root, 2), (child, 2), (root, 3)]
    );
    let snapshot = crate::HitSnapshot::new(&crate::CommittedFrame {
        id: FrameId(1),
        frame,
        viewport: Viewport {
            css: Size {
                width: 160.,
                height: 120.,
            },
            device: [160, 120],
            scale: 1.,
            epoch: 0,
        },
        drag_overlay: None,
        debug: None,
        publication: None,
    });
    let hit = |x, y| crate::hit_test(&snapshot, point(x, y));
    let inside = hit(65., 45.).unwrap();
    assert_eq!(
        (inside.document, inside.target, inside.local),
        (child, node(2), point(30., 30.))
    );
    assert_eq!(hit(55., 45.).unwrap().target, node(3));
    assert_eq!(hit(31., 50.).unwrap().document, root);
    assert!(hit(35., 16.).is_none());
    assert!(hit(120., 50.).is_none());
    assert_eq!(
        snapshot.document_point(child, point(120., 50.)),
        Some(point(85., 35.))
    );
    assert_eq!(
        snapshot.document_point(root, point(120., 50.)),
        Some(point(120., 50.))
    );
    assert!(
        snapshot
            .document_point(DocumentId(33), point(0., 0.))
            .is_none()
    );
}

#[test]
fn host_candidate_geometry_does_not_activate_a_native_composition_session() {
    use oxreact_types::{DocumentId, fragment::ImeArea};
    let tree = tree([fragment(1, None, &[], ink())]);
    let mut frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let rect = Rect::new(5., 8., 1., 14.);
    frame.ime_area = Some((DocumentId::ROOT, ImeArea::EditingHost(rect)));
    assert_eq!(frame.window_candidate_area(), Some(rect));
    assert_eq!(frame.window_ime_area(), None);
    frame.ime_area = Some((DocumentId::ROOT, ImeArea::Field(rect)));
    assert_eq!(frame.window_ime_area(), Some(rect));
}

#[test]
fn a_fixed_box_stays_in_the_document_viewport_while_an_absolute_sibling_scrolls() {
    let mut viewport = fragment(1, None, &[2, 3], PaintValues::default());
    viewport.scroll = Some(ScrollFrame {
        owner: NodeId::NONE,
        scrollport: viewport.border_box,
        content: Rect::new(0., 0., 100., 400.),
        offset: point(0., 200.),
        generation: 1,
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [false, true],
    });
    let positioned = |id, position, y| {
        let mut item = fragment(id, Some(1), &[], PaintValues { position, ..ink() });
        item.border_box = Rect::new(0., y, 20., 20.);
        item
    };
    let tree = tree([
        viewport,
        positioned(2, Position::Fixed, 5.),
        positioned(3, Position::Absolute, 240.),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let hit = |y| hit_test_tree(&frame.hit_test, &frame.property_trees, point(5., y));
    assert_eq!(hit(10.), Some(node(2)));
    assert_eq!(hit(45.), Some(node(3)));
}

#[test]
fn viewport_fixed_content_keeps_gutter_clips_but_escapes_inner_overflow() {
    let mut viewport = fragment(1, None, &[2], PaintValues::default());
    let port = Rect::new(15., 0., 70., 100.);
    let root_scroll = ScrollFrame {
        owner: NodeId::NONE,
        scrollport: port,
        content: Rect::new(15., 0., 70., 400.),
        offset: point(0., 200.),
        generation: 1,
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [false, true],
    };
    viewport.scroll = Some(root_scroll);
    let mut inner = fragment(2, Some(1), &[3, 4], PaintValues::default());
    inner.scroll = Some(ScrollFrame {
        owner: node(2),
        scrollport: Rect::new(30., 0., 40., 100.),
        offset: Point::default(),
        ..root_scroll
    });
    let positioned = |id, position, y| {
        let mut item = fragment(id, Some(2), &[], PaintValues { position, ..ink() });
        item.containing_block = Some(FragmentId(1));
        item.border_box = Rect::new(0., y, 100., 20.);
        item
    };
    let tree = tree([
        viewport,
        inner,
        positioned(3, Position::Fixed, 5.),
        positioned(4, Position::Absolute, 240.),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    for (owner, y) in [(3, 10.), (4, 45.)] {
        let hit = |x| hit_test_tree(&frame.hit_test, &frame.property_trees, point(x, y));
        assert_eq!(hit(14.), None);
        assert_eq!(hit(15.), Some(node(owner)));
        assert_eq!(hit(84.), Some(node(owner)));
        assert_eq!(hit(86.), None);
        let item = frame
            .display_list
            .iter()
            .find(|i| i.id.0 == FragmentId(owner))
            .unwrap();
        let clip = &frame.property_trees.clips[item.properties.clip.0 as usize];
        assert_eq!(
            clip.shape,
            Some(ClipShape::RoundedRect(RoundedRect::new(
                port,
                Default::default()
            )))
        );
    }
}

// The developer overlays: a box with every layer of the box model, placed at
// (20, 20) 60x40 with a 2px border, 3px padding and a 5px margin.
fn box_model_tree(style: PaintValues) -> FragmentTree {
    let mut boxed = fragment(2, Some(1), &[], style);
    boxed.border_box = Rect::new(20.0, 20.0, 60.0, 40.0);
    boxed.border = [2.0; 4];
    boxed.padding = [3.0; 4];
    boxed.margin = [5.0; 4];
    let mut other = fragment(3, Some(1), &[], ink());
    other.border_box = Rect::new(0.0, 80.0, 10.0, 10.0);
    tree([
        fragment(1, None, &[2, 3], PaintValues::default()),
        boxed,
        other,
    ])
}

fn build_with(
    tree: &FragmentTree,
    mirror: &Mirror,
    overlays: oxreact_types::render::DebugOverlays,
) -> crate::Frame {
    crate::build_resolved_documents(
        tree,
        mirror,
        ResourceSeq(0),
        BTreeMap::<oxreact_types::DocumentNode, (FragmentTree, Mirror)>::new(),
        None,
        Default::default(),
        overlays,
    )
    .unwrap()
}

fn ring_widths(item: &DisplayItem) -> [f32; 4] {
    let Primitive::Border { sides, .. } = &item.primitive else {
        panic!("not a ring: {item:?}");
    };
    sides.map(|side| side.width)
}

#[test]
fn overlays_off_build_the_frame_the_old_way() {
    use oxreact_types::render::DebugOverlays;
    let tree = box_model_tree(ink());
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let off = build_with(&tree, &mirror, DebugOverlays::NONE);
    assert!(off.overlay_items.is_none());
    // Overlays never enter the page's own display list, property trees or
    // hit tree.
    let on = build_with(
        &tree,
        &mirror,
        DebugOverlays::LAYOUT.union(DebugOverlays::LAYOUT_ALL),
    );
    assert_eq!(*on.display_list, *off.display_list);
    assert_eq!(on.property_trees, off.property_trees);
    assert_eq!(on.hit_test.regions, off.hit_test.regions);
    assert!(on.overlay_items.is_some());
    // The other overlays are not paint's: asking for them builds nothing here.
    assert!(
        build_with(&tree, &mirror, DebugOverlays::TILES)
            .overlay_items
            .is_none()
    );
}

#[test]
fn layout_overlay_draws_the_hovered_boxes_four_layers() {
    use oxreact_types::render::DebugOverlays;
    let tree = box_model_tree(ink());
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let frame = build_with(&tree, &mirror, DebugOverlays::LAYOUT);
    let items = frame.overlay_items.unwrap();
    assert_eq!(
        items.len(),
        4,
        "margin, border, padding and content only: {items:#?}"
    );
    let rect = |item: &DisplayItem| match &item.primitive {
        Primitive::Border { shape, .. } | Primitive::RoundedRect { shape, .. } => shape.rect,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        rect(&items[0]),
        Rect::new(15.0, 15.0, 70.0, 50.0),
        "margin box"
    );
    assert_eq!(ring_widths(&items[0]), [5.0; 4]);
    assert_eq!(
        rect(&items[1]),
        Rect::new(20.0, 20.0, 60.0, 40.0),
        "border box"
    );
    assert_eq!(ring_widths(&items[1]), [2.0; 4]);
    assert_eq!(
        rect(&items[2]),
        Rect::new(22.0, 22.0, 56.0, 36.0),
        "padding box"
    );
    assert_eq!(ring_widths(&items[2]), [3.0; 4]);
    assert_eq!(
        rect(&items[3]),
        Rect::new(25.0, 25.0, 50.0, 30.0),
        "content box"
    );
    // Four distinct colours, each translucent so the page shows through.
    let colors: Vec<_> = items
        .iter()
        .map(|item| match &item.primitive {
            Primitive::Border { sides, .. } => sides[0].color,
            Primitive::RoundedRect { color, .. } => *color,
            _ => unreachable!(),
        })
        .collect();
    for (index, color) in colors.iter().enumerate() {
        assert!(color.rgba[3] > 0.0 && color.rgba[3] < 1.0);
        assert!(colors[..index].iter().all(|other| other.rgba != color.rgba));
    }
    // Item ids stay out of the page's slot range.
    assert!(items.iter().all(|item| item.id.1 >= 1 << 30));
}

#[test]
fn a_full_paint_with_the_layout_overlays_off_visits_no_fragment_for_them() {
    use crate::debug_overlay::VISITED;
    use oxreact_types::render::DebugOverlays;
    let visited = |mask| {
        VISITED.with(|count| count.set(0));
        let _ = build_with(&box_model_tree(ink()), &Mirror::default(), mask);
        VISITED.with(|count| count.get())
    };
    assert_eq!(visited(DebugOverlays::default()), 0);
    assert_eq!(
        visited(DebugOverlays::TILES.union(DebugOverlays::LAYERS)),
        0,
        "overlays that are not display items do not walk fragments either"
    );
    assert!(visited(DebugOverlays::LAYOUT_ALL) > 0);
    assert!(visited(DebugOverlays::LAYOUT) > 0);
}

#[test]
fn layout_overlay_without_a_hovered_element_is_an_empty_list() {
    use oxreact_types::render::DebugOverlays;
    let frame = build_with(
        &box_model_tree(ink()),
        &Mirror::default(),
        DebugOverlays::LAYOUT,
    );
    assert_eq!(frame.overlay_items.unwrap().len(), 0);
}

#[test]
fn layout_overlay_follows_the_hovered_elements_transform_and_scroll_parent() {
    use oxreact_types::render::DebugOverlays;
    let style = PaintValues {
        transform: Some([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [50.0, 0.0, 0.0, 1.0],
        ]),
        ..ink()
    };
    let tree = box_model_tree(style);
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let frame = build_with(&tree, &mirror, DebugOverlays::LAYOUT);
    let owner = frame
        .display_list
        .iter()
        .find(|item| item.id.0 == FragmentId(2))
        .expect("the element paints its background");
    assert_ne!(
        owner.properties.transform,
        Default::default(),
        "the element is transformed"
    );
    for item in frame.overlay_items.unwrap().iter() {
        assert_eq!(
            item.properties, owner.properties,
            "an overlay item uses the owning fragment's property refs"
        );
    }
}

#[test]
fn layout_all_outlines_every_box_once() {
    use oxreact_types::render::DebugOverlays;
    let frame = build_with(
        &box_model_tree(ink()),
        &Mirror::default(),
        DebugOverlays::LAYOUT_ALL,
    );
    let items = frame.overlay_items.unwrap();
    // The viewport is not outlined; the two boxes are, with a 1px ring on
    // their border box.
    assert_eq!(items.len(), 2, "{items:#?}");
    for item in items.iter() {
        assert_eq!(ring_widths(item), [1.0; 4]);
    }
    let bounds: Vec<_> = items.iter().map(|item| item.bounds).collect();
    assert!(bounds.contains(&Rect::new(20.0, 20.0, 60.0, 40.0)));
    assert!(bounds.contains(&Rect::new(0.0, 80.0, 10.0, 10.0)));
    // Both together: the outlines plus the hovered box's four layers.
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let both = build_with(
        &box_model_tree(ink()),
        &mirror,
        DebugOverlays::LAYOUT.union(DebugOverlays::LAYOUT_ALL),
    );
    assert_eq!(both.overlay_items.unwrap().len(), 6);
}

#[test]
fn layout_overlay_clamps_negative_margins_and_collapsed_boxes() {
    use oxreact_types::render::DebugOverlays;
    let mut tree = box_model_tree(ink());
    {
        let boxed = tree.nodes.get_mut(&FragmentId(2)).unwrap();
        boxed.margin = [-4.0, 5.0, 5.0, 5.0];
        boxed.border_box = Rect::new(20.0, 20.0, 4.0, 4.0); // smaller than its padding
    }
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let items = build_with(&tree, &mirror, DebugOverlays::LAYOUT)
        .overlay_items
        .unwrap();
    // No ring gets a negative width and nothing has negative size; empty
    // boxes are dropped rather than drawn.
    for item in items.iter() {
        assert!(item.bounds.size.width > 0.0 && item.bounds.size.height > 0.0);
        if let Primitive::Border { .. } = item.primitive {
            assert!(ring_widths(item).iter().all(|width| *width >= 0.0));
        }
    }
}

#[test]
fn hover_comes_from_the_mirrors_element_state() {
    use crate::input::MirrorRead as _;
    use oxreact_types::{
        fragment::{AtomId, Links, MirrorRead as CssMirror, NodeKind, NodeRead},
        journal::ElementState,
    };

    // document(1) > html(2) > [head(3), body(4) > [a(5), b(6) > c(7)]]; the
    // hover chain is html, body, b, c, as the engine sets it (every ancestor
    // of the element under the pointer is :hover).
    struct Tree;
    const HOVER: [u64; 4] = [2, 4, 6, 7];
    impl CssMirror for Tree {
        fn document(&self) -> NodeId {
            node(1)
        }
        fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
            let (parent, first, next) = match id.slot() {
                1 => (None, Some(2), None),
                2 => (Some(1), Some(3), None),
                3 => (Some(2), None, Some(4)),
                4 => (Some(2), Some(5), None),
                5 => (Some(4), None, Some(6)),
                6 => (Some(4), Some(7), None),
                7 => (Some(6), None, None),
                _ => return None,
            };
            let slot = |value: Option<u64>| value.map(node);
            let hovered = HOVER.contains(&u64::from(id.slot()));
            Some(NodeRead {
                kind: if id.slot() == 1 {
                    NodeKind::Document
                } else {
                    NodeKind::Element
                },
                links: Links {
                    parent: slot(parent),
                    first: slot(first),
                    next: slot(next),
                    ..Links::default()
                },
                name: None,
                attrs: Vec::new(),
                text: None,
                state: if hovered {
                    ElementState::HOVER
                } else {
                    ElementState::default()
                },
                own: Default::default(),
                descendants: Default::default(),
                listeners: Default::default(),
            })
        }
        fn atom(&self, _: AtomId) -> Option<&[u16]> {
            None
        }
    }
    let mirror = crate::shared::Mirror(&Tree);
    let hovered: Vec<u64> = (1..=7)
        .filter(|&slot| mirror.is_hovered(node(slot)))
        .collect();
    assert_eq!(hovered, HOVER, "only elements with the :hover state");
}

#[test]
fn the_layout_overlay_highlights_a_shadow_child_not_its_host() {
    use oxreact_types::{
        fragment::{AtomId, Links, MirrorRead as CssMirror, NodeKind, NodeRead},
        journal::ElementState,
        render::DebugOverlays,
    };

    // document(1) > html(2) > body(3) > host(4), which hosts a shadow root(5)
    // holding child(6). The root's event parent is the host, and the child's
    // is the root. The host's own child links do not lead into the shadow
    // tree. The pointer is over the child, so html, body, host and child are
    // :hover.
    struct Shadowed;
    impl CssMirror for Shadowed {
        fn document(&self) -> NodeId {
            node(1)
        }
        fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
            let (kind, parent, first, next) = match id.slot() {
                1 => (NodeKind::Document, None, Some(2), None),
                2 => (NodeKind::Element, Some(1), Some(3), None),
                3 => (NodeKind::Element, Some(2), Some(4), None),
                4 => (NodeKind::Element, Some(3), None, None),
                5 => (NodeKind::Fragment, Some(4), Some(6), None),
                6 => (NodeKind::Element, Some(5), None, None),
                _ => return None,
            };
            let slot = |value: Option<u64>| value.map(node);
            Some(NodeRead {
                kind,
                links: Links {
                    parent: slot(parent),
                    first: slot(first),
                    next: slot(next),
                    ..Links::default()
                },
                name: None,
                attrs: Vec::new(),
                text: None,
                state: if [2, 3, 4, 6].contains(&id.slot()) {
                    ElementState::HOVER
                } else {
                    ElementState::default()
                },
                own: Default::default(),
                descendants: Default::default(),
                listeners: Default::default(),
            })
        }
        fn atom(&self, _: AtomId) -> Option<&[u16]> {
            None
        }
    }

    let mut host = fragment(4, Some(1), &[6], ink());
    host.border_box = Rect::new(0.0, 0.0, 180.0, 120.0);
    let mut child = fragment(6, Some(4), &[], ink());
    child.border_box = Rect::new(0.0, 0.0, 60.0, 50.0);
    let tree = tree([fragment(1, None, &[4], PaintValues::default()), host, child]);
    let frame = crate::build_resolved_documents(
        &tree,
        &crate::shared::Mirror(&Shadowed),
        ResourceSeq(0),
        BTreeMap::<oxreact_types::DocumentNode, (FragmentTree, crate::shared::Mirror)>::new(),
        None,
        Default::default(),
        DebugOverlays::LAYOUT,
    )
    .unwrap();
    let items = frame.overlay_items.unwrap();
    assert!(!items.is_empty(), "the pointer's element has an overlay");
    assert!(
        items.iter().all(|item| item.bounds.size.width <= 60.0),
        "the overlay is the 60x50 shadow child, not the 180x120 host: {items:#?}"
    );
}
