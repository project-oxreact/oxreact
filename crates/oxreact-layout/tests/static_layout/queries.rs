// SPDX-License-Identifier: MIT
use std::time::{Duration, Instant};

use oxreact_layout::StaticDocument;
use oxreact_types::{
    Point, Rect,
    engine::{
        AnimationEventType as Event, ColorScheme, CssLength, DecodedBatch, Direction,
        DocumentEngine, EngineError, FrameInput, IntersectionOptions, LogicalSize, MeasureText,
        ParsedNode, Pseudo, Query, QueryValue, ResizeBox, ScrollSync, SelectMode,
    },
    journal::{FOCUS_PREVENT_SCROLL, Opcode, Record},
    render::{FrameTick, Viewport, resource_channel},
};

use super::{BODY, Fixture, NodeId, VIEWPORT};

fn id(raw: u32) -> NodeId {
    NodeId::from_raw(raw)
}
fn input() -> FrameInput<'static> {
    let now = Instant::now();
    FrameInput {
        tick: FrameTick {
            sequence: 1,
            vsync: now,
            present_at: now,
            commit_deadline: now,
            viewport: Viewport {
                css: VIEWPORT,
                device: [640, 480],
                scale: 1.0,
                epoch: 1,
            },
        },
        media: Default::default(),
        scroll: Default::default(),
    }
}

fn record(op: Opcode, a: u32, b: u32, c: u32) -> Record {
    Record {
        op,
        flags: 0,
        a,
        b,
        c,
    }
}
fn flush(engine: &mut StaticDocument<'_>, records: &[Record]) {
    engine
        .flush(DecodedBatch {
            records,
            strings: &[],
            staged_bytes: &[],
        })
        .unwrap();
}

#[test]
fn samples_transitions_and_keyframes_and_delivers_each_boundary_once() {
    let mut f = Fixture::new(
        "
        body { margin: 0 }
        #move { width:20px; height:20px; opacity:1; transition: width 1s linear, opacity 1s linear }
        #pulse { width: 60px; height:20px; animation: pulse 1s linear .1s 2 alternate forwards }
        @keyframes pulse { from { width:20px } to { width:100px } }
    ",
    );
    let moving = f.element(BODY, "div", &[("id", "move")]);
    let pulsing = f.element(BODY, "div", &[("id", "pulse")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let initial = input();
    let at = |ms| {
        let mut frame = initial.clone();
        frame.tick.vsync += Duration::from_millis(ms);
        frame
    };
    let width = |doc: &mut StaticDocument<'_>, time, node| {
        let QueryValue::Rect(rect) = doc.query(&at(time), Query::BoundingRect(id(node))).unwrap()
        else {
            panic!("expected animated bounds");
        };
        rect.size.width
    };
    assert_eq!(width(&mut engine, 0, pulsing), 60.0);
    assert!(engine.has_running_animations());
    assert!(engine.take_animation_events().is_empty());

    let values: Vec<Vec<u16>> = ["width", "100px", "opacity", "0.2"]
        .iter()
        .map(|s| s.encode_utf16().collect())
        .collect();
    let strings: Vec<_> = values.iter().map(Vec::as_slice).collect();
    engine
        .flush(DecodedBatch {
            records: &[
                record(Opcode::DefineAtom, 1000, 0, 3),
                record(Opcode::DefineAtom, 1001, 2, 3),
                record(Opcode::SetStyle, moving, 1000, 1),
                record(Opcode::SetStyle, moving, 1001, 3),
            ],
            strings: &strings,
            staged_bytes: &[],
        })
        .unwrap();
    assert_eq!(width(&mut engine, 0, moving), 20.0);
    let started = engine.take_animation_events();
    assert_eq!(started.len(), 4);
    assert!(started.iter().all(|e| e.target == id(moving)
        && matches!(e.kind, Event::TransitionRun | Event::TransitionStart)));
    assert_eq!(width(&mut engine, 500, moving), 60.0);
    assert!((width(&mut engine, 500, pulsing) - 52.0).abs() < 0.01);
    assert_eq!(
        engine.take_animation_events()[0].kind,
        Event::AnimationStart
    );
    assert_eq!(width(&mut engine, 1000, moving), 100.0);
    assert_eq!(
        engine
            .take_animation_events()
            .iter()
            .filter(|e| e.kind == Event::TransitionEnd)
            .count(),
        2
    );
    assert!((width(&mut engine, 1600, pulsing) - 60.0).abs() < 0.01);
    let iteration = engine.take_animation_events();
    assert_eq!(iteration.len(), 1);
    assert_eq!(iteration[0].kind, Event::AnimationIteration);
    assert_eq!(iteration[0].elapsed_time, 1.0);
    assert_eq!(width(&mut engine, 2200, pulsing), 20.0);
    assert!(!engine.has_running_animations());
    assert_eq!(engine.take_animation_events()[0].kind, Event::AnimationEnd);
    assert_eq!(width(&mut engine, 2300, pulsing), 20.0);
    assert!(engine.take_animation_events().is_empty());
}

#[test]
fn publishes_timed_transform_opacity_and_filter_tracks_for_paint() {
    use oxreact_types::fragment::{AnimatedValue, AnimationDirection, AnimationFill, Easing};
    let mut f = Fixture::new(
        "
        #motion { animation: effect 2s linear .25s 3 alternate-reverse both }
        @keyframes effect {
            from { transform: translateX(0px); opacity: 0.2; filter: blur(0px); }
            50% { opacity: 0.6; animation-timing-function: ease-in; }
            to { transform: translateX(100px); opacity: 1; filter: blur(4px); }
        }
    ",
    );
    let target = id(f.element(BODY, "div", &[("id", "motion")]));
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut frame = input();
    let tracks = |engine: &StaticDocument<'_>| {
        engine
            .snapshot()
            .0
            .nodes
            .values()
            .find(|fragment| {
                fragment.owner == target && !fragment.style.properties.animations.is_empty()
            })
            .expect("animated fragment")
            .style
            .properties
            .animations
            .to_vec()
    };
    engine.update_layout(&frame).unwrap();
    let initial = tracks(&engine);
    assert_eq!(initial.len(), 3);
    let opacity = initial
        .iter()
        .find(|track| matches!(track.keyframes[0].value, AnimatedValue::Opacity(_)))
        .unwrap();
    assert_eq!(opacity.start, frame.tick.vsync);
    assert_eq!(opacity.duration, Duration::from_secs(2));
    assert_eq!(opacity.delay_seconds, 0.25);
    assert_eq!(opacity.iterations, 3.0);
    assert_eq!(opacity.fill, AnimationFill::Both);
    assert_eq!(opacity.direction, AnimationDirection::AlternateReverse);
    assert_eq!(opacity.keyframes.len(), 3);
    assert_eq!(opacity.keyframes[1].offset, 0.5);
    assert_eq!(opacity.keyframes[1].value, AnimatedValue::Opacity(0.6));
    assert_eq!(
        opacity.keyframes[1].easing,
        Easing::CubicBezier([0.42, 0.0, 1.0, 1.0])
    );
    assert_eq!(
        initial
            .iter()
            .filter(|track| track.keyframes.len() == 2)
            .count(),
        2
    );
    frame.tick.vsync += Duration::from_millis(2500);
    engine.update_layout(&frame).unwrap();
    assert_eq!(tracks(&engine), initial);
}

#[test]
fn publishes_a_spinners_full_turn_as_a_rotation_not_a_matrix() {
    use oxreact_types::fragment::{AnimatedValue, Transform};
    // The usual loading spinner. As matrices both ends are the identity, so
    // the compositor needs the angle to turn it.
    let mut f = Fixture::new(
        "
        #spinner { width: 20px; height: 20px; animation: spin 1s linear infinite }
        @keyframes spin { to { transform: rotate(360deg) } }
    ",
    );
    let target = id(f.element(BODY, "div", &[("id", "spinner")]));
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    engine.update_layout(&input()).unwrap();
    let snapshot = engine.snapshot();
    let tracks = &snapshot
        .0
        .nodes
        .values()
        .find(|fragment| {
            fragment.owner == target && !fragment.style.properties.animations.is_empty()
        })
        .expect("animated fragment")
        .style
        .properties
        .animations;
    assert_eq!(tracks.len(), 1);
    let values: Vec<_> = tracks[0]
        .keyframes
        .iter()
        .map(|key| key.value.clone())
        .collect();
    // Stylo fills the implicit 0% keyframe with rotate(0deg).
    let turn = |angle| {
        AnimatedValue::Transform(Box::new([Transform::Rotate {
            axis: [0.0, 0.0, 1.0],
            angle,
        }]))
    };
    assert_eq!(values, [turn(0.0), turn(std::f32::consts::TAU)]);
}

#[test]
fn parses_rules_and_reads_the_new_media_device_before_layout() {
    let mut f = Fixture::new(
        "
        #target {width: 20px} @media (min-width: 700px) { #target {width:40px} }
        @media (prefers-reduced-motion) and (prefers-contrast: more) { #target {width:80px} }
    ",
    );
    let target = f.element(BODY, "div", &[("id", "target")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut frame = input();
    let units = |value: &str| value.encode_utf16().collect::<Vec<_>>();
    let query = units("(min-width:700px) and (prefers-color-scheme: DARK)");
    engine.set_media_state(&frame.tick.viewport, &frame.media);
    let (serialized, matched) = engine.evaluate_media(&query);
    assert!(!matched);
    assert_eq!(
        String::from_utf16(&serialized).unwrap(),
        "(min-width: 700px) and (prefers-color-scheme: dark)"
    );
    frame.tick.viewport.css.width = 800.0;
    frame.media.color_scheme = ColorScheme::Dark;
    engine.set_media_state(&frame.tick.viewport, &frame.media);
    assert!(engine.evaluate_media(&query).1);
    let QueryValue::Rect(rect) = engine
        .query(&frame, Query::BoundingRect(id(target)))
        .unwrap()
    else {
        panic!("expected target rect");
    };
    assert_eq!(rect.size.width, 40.0);
    frame.media.reduced_motion = true;
    frame.media.contrast = oxreact_types::engine::Contrast::More;
    engine.set_media_state(&frame.tick.viewport, &frame.media);
    assert!(
        engine
            .evaluate_media(&units(
                "(prefers-reduced-motion: reduce) and (not (prefers-contrast: less))"
            ))
            .1
    );
    assert!(
        !engine
            .evaluate_media(&units("(prefers-reduced-motion: no-preference)"))
            .1
    );
    let QueryValue::Rect(rect) = engine
        .query(&frame, Query::BoundingRect(id(target)))
        .unwrap()
    else {
        panic!("expected target rect");
    };
    assert_eq!(rect.size.width, 80.0);
    let read = |text: &[u16]| {
        engine
            .parse_rule(text)
            .map(|v| String::from_utf16(&v).unwrap())
    };
    assert_eq!(
        read(&units("div{ margin: 2px; }")).as_deref(),
        Some("div { margin: 2px; }")
    );
    assert!(read(&units("div {color:red} p {color:blue}")).is_none());
    assert!(read(&units("broken selector @ {color:red}")).is_none());
    let QueryValue::Strings(rules) = engine.query(&frame, Query::SheetRules(id(3))).unwrap() else {
        panic!("expected rules");
    };
    assert_eq!(rules.len(), 3);
    assert!(rules[1].starts_with("@media"));
    assert!(rules[2].contains("(prefers-reduced-motion)"));
}

#[test]
fn observer_geometry_retries_shallow_resizes_and_reports_intersection_thresholds() {
    let mut f = Fixture::new("
        body { margin: 0 }
        #port { position: relative; width: 100px; height: 100px; overflow: hidden }
        #child { position:absolute; width: 20px; height: 20px; top:90px; padding: 2px; border:1px solid }
    ");
    let port = f.element(BODY, "div", &[("id", "port")]);
    let child = f.element(port, "div", &[("id", "child")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut frame = input();
    frame.tick.viewport.scale = 2.0;
    engine.observe_resize(1, id(port), ResizeBox::BorderBox);
    engine.observe_resize(1, id(child), ResizeBox::DevicePixelContentBox);
    engine.observe_intersection(
        2,
        id(child),
        IntersectionOptions {
            root: Some(id(port)),
            root_margin: [CssLength::Px(0.0); 4],
            thresholds: vec![0.0, 0.5, 1.0],
        },
    );
    engine.observe_intersection(
        3,
        id(child),
        IntersectionOptions {
            root: Some(id(port)),
            root_margin: [
                CssLength::Px(0.0),
                CssLength::Px(0.0),
                CssLength::Percent(20.0),
                CssLength::Px(0.0),
            ],
            thresholds: vec![1.0],
        },
    );
    engine.update_layout(&frame).unwrap();
    let resizes = engine.resize_entries(0);
    assert_eq!(resizes.entries.len(), 2);
    assert_eq!(
        resizes.entries[1].content_rect,
        Rect::new(2.0, 2.0, 20.0, 20.0)
    );
    assert_eq!(
        resizes.entries[1].device_pixel_content_box,
        [LogicalSize {
            inline_size: 40.0,
            block_size: 40.0
        }]
    );
    assert!(engine.resize_entries(resizes.next_depth).entries.is_empty());
    let first = engine.intersection_entries(frame.tick.vsync);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].intersection.size.height, 10.0);
    assert!((first[0].ratio - 10.0 / 26.0).abs() < 1e-6);
    assert_eq!(first[1].ratio, 1.0);
    assert!(engine.intersection_entries(frame.tick.vsync).is_empty());

    let property: Vec<_> = "height".encode_utf16().collect();
    let height: Vec<_> = "82px".encode_utf16().collect();
    engine
        .flush(DecodedBatch {
            records: &[
                record(Opcode::DefineAtom, 1000, 0, 3),
                record(Opcode::SetStyle, port, 1000, 1),
            ],
            strings: &[&property, &height],
            staged_bytes: &[],
        })
        .unwrap();
    engine.update_layout(&frame).unwrap();
    let skipped = engine.resize_entries(resizes.next_depth);
    assert!(skipped.skipped && skipped.entries.is_empty());
    let retry = engine.resize_entries(0);
    assert_eq!(retry.entries.len(), 1);
    assert_eq!(retry.entries[0].target, id(port));
    let second = engine.intersection_entries(frame.tick.vsync);
    assert_eq!(second.len(), 2);
    assert!(!second[0].is_intersecting);
    engine.unobserve_resize(1, id(port));
    engine.disconnect_resize(1);
    engine.unobserve_intersection(2, id(child));
    engine.disconnect_intersection(3);
    assert!(engine.resize_entries(0).entries.is_empty());
    assert!(engine.intersection_entries(frame.tick.vsync).is_empty());
}

#[test]
fn resolves_geometry_and_styles_after_scroll() {
    let mut f = Fixture::new(
        "
        body { margin: 0 }
        #scroll { position: relative; overflow: auto; width: 200px; height: 100px;
                  padding: 10px; border: 5px solid }
        #scroll::-webkit-scrollbar { width:25px }
        #fixed { position: fixed; left: 12px; top: 20px; width: 20px; height: 10px }
        #target { position: relative; left: 5%; width: 50%; height: 30px;
                  padding: 2% 10px; margin: 0 5%; transform: translateX(7px);
                  --accent: orange }
        #target::before { content: ''; display: block; color: rebeccapurple; height: 2px }
        #spacer { height: 130px }
    ",
    );
    let scroller = f.element(BODY, "div", &[("id", "scroll")]);
    f.element(scroller, "div", &[("id", "spacer")]);
    let target = f.element(scroller, "div", &[("id", "target")]);
    let fixed = f.element(scroller, "div", &[("id", "fixed")]);
    let hidden = f.element(BODY, "div", &[("style", "display:none;width:25%")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let offsets = [oxreact_types::ScrollOffset {
        owner: oxreact_types::DocumentId::ROOT.node(id(scroller)),
        offset: Point { x: 0.0, y: 45.0 },
        generation: 1,
    }];
    let mut frame = input();
    frame.scroll = ScrollSync {
        frame: 4,
        tick: 7,
        offsets: &offsets,
    };
    assert_eq!(
        engine
            .query(&frame, Query::BoundingRect(id(target)))
            .unwrap(),
        QueryValue::Rect(Rect::new(39.5, 100.0, 107.5, 37.0))
    );
    assert_eq!(
        engine
            .query(&frame, Query::BoundingRect(id(fixed)))
            .unwrap(),
        QueryValue::Rect(Rect::new(12.0, 20.0, 20.0, 10.0))
    );
    assert_eq!(
        engine
            .query(&input(), Query::BoundingRect(id(target)))
            .unwrap(),
        QueryValue::Rect(Rect::new(39.5, 100.0, 107.5, 37.0))
    );
    assert_eq!(
        engine
            .query(&frame, Query::ClientRects(id(hidden)))
            .unwrap(),
        QueryValue::Rects(Vec::new())
    );
    let QueryValue::BoxMetrics(metrics) =
        engine.query(&frame, Query::BoxMetrics(id(target))).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(metrics.offset_parent, Some(id(scroller)));
    assert_eq!(
        (
            metrics.offset_left,
            metrics.offset_top,
            metrics.offset_width,
            metrics.offset_height
        ),
        (28, 140, 108, 37)
    );
    assert_eq!((metrics.client_width, metrics.client_height), (108, 37));
    assert_eq!((metrics.scroll_width, metrics.scroll_height), (108, 37));
    let mut style = |node, pseudo, property| {
        engine
            .query(
                &frame,
                Query::ComputedStyle {
                    node: id(node),
                    pseudo,
                    property,
                },
            )
            .unwrap()
    };
    for (property, value) in [
        ("width", "87.5px"),
        ("inline-size", "87.5px"),
        ("left", "8.75px"),
        ("margin", "0px 8.75px"),
        ("padding", "3.5px 10px"),
        ("--accent", "orange"),
        ("transform", "matrix(1, 0, 0, 1, 7, 0)"),
        ("transform-origin", "53.75px 18.5px"),
        ("unknown-property", ""),
    ] {
        assert_eq!(
            style(target, None, property),
            QueryValue::String(value.into()),
            "{property}"
        );
    }
    assert_eq!(
        style(target, Some(Pseudo::Before), "height"),
        QueryValue::String("2px".into())
    );
    assert_eq!(
        style(hidden, None, "width"),
        QueryValue::String("25%".into())
    );
}

#[test]
fn focuses_once_and_keeps_prevent_scroll_and_fixed_geometry() {
    let mut f = Fixture::new(
        "
        body { margin: 0 }
        #scroller { overflow: auto; width: 120px; height: 100px }
        #scroller > div { height: 140px }
        input { display: block; box-sizing: border-box; width: 50px; height: 20px }
    ",
    );
    let scroller = f.element(BODY, "div", &[("id", "scroller")]);
    f.element(scroller, "div", &[]);
    let target = f.element(scroller, "input", &[]);
    f.element(scroller, "div", &[]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let frame = input();
    flush(
        &mut engine,
        &[record(Opcode::Focus, target, FOCUS_PREVENT_SCROLL, 0)],
    );
    assert_eq!(
        engine
            .query(&frame, Query::FocusScroll(id(target)))
            .unwrap(),
        QueryValue::Void
    );
    assert_eq!(
        engine
            .query(&frame, Query::BoundingRect(id(target)))
            .unwrap(),
        QueryValue::Rect(Rect::new(0.0, 140.0, 50.0, 20.0))
    );
    flush(&mut engine, &[record(Opcode::Focus, target, 0, 0)]);
    engine
        .query(&frame, Query::FocusScroll(id(target)))
        .unwrap();
    assert_eq!(
        engine
            .query(&frame, Query::BoundingRect(id(target)))
            .unwrap(),
        QueryValue::Rect(Rect::new(0.0, 40.0, 50.0, 20.0))
    );
    let offsets = [oxreact_types::ScrollOffset {
        owner: oxreact_types::DocumentId::ROOT.node(id(scroller)),
        offset: Point { x: 0.0, y: 80.0 },
        generation: 2,
    }];
    let frame = FrameInput {
        scroll: ScrollSync {
            frame: 3,
            tick: 1,
            offsets: &offsets,
        },
        ..frame
    };
    assert_eq!(
        engine
            .query(&frame, Query::BoundingRect(id(target)))
            .unwrap(),
        QueryValue::Rect(Rect::new(0.0, 60.0, 50.0, 20.0))
    );
}

#[test]
fn focus_respects_the_visible_port_on_each_axis() {
    use oxreact_types::engine::ScrollbarTheme::{Fluent, MacOverlay};
    for (theme, x, y, expected_x, expected_y) in [
        (Fluent, 230, 200, 0.0, 9.0),
        (MacOverlay, 230, 200, 0.0, 0.0),
        (Fluent, 343, 223, 232.0, 128.0),
        (MacOverlay, 343, 223, 0.0, 17.0),
    ] {
        let mut f = Fixture::new(&format!(
            "body {{ margin: 0 }} #scroller {{ width: 358px; height: 238px; overflow: scroll }}
             #track {{ position: relative; width: 1000px; height: 1000px }}
             button {{ position: absolute; left: {x}px; top: {y}px; width: 120px; height: 32px }}"
        ));
        let scroller = f.element(BODY, "div", &[("id", "scroller")]);
        let track = f.element(scroller, "div", &[("id", "track")]);
        let button = f.element(track, "button", &[]);
        let pack = f.pack();
        let (send, _updates) = resource_channel();
        let mut engine =
            StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap()
                .with_visible_scrollbars(true);
        let frame = super::scrollbar_tests::input(theme);
        flush(&mut engine, &[record(Opcode::Focus, button, 0, 0)]);
        engine
            .query(&frame, Query::FocusScroll(id(button)))
            .unwrap();
        assert_eq!(
            engine
                .query(&frame, Query::BoundingRect(id(button)))
                .unwrap(),
            QueryValue::Rect(Rect::new(
                x as f32 - expected_x,
                y as f32 - expected_y,
                120.0,
                32.0
            )),
        );
    }
}

#[test]
fn matches_selectors_uses_tree_order_and_reads_inline_fragments() {
    let mut f = Fixture::new("body { margin: 0 } #list { width: 45px; font: 16px/20px monospace }");
    let list = f.element(BODY, "section", &[("id", "list")]);
    let first = f.element(list, "span", &[("class", "child")]);
    f.text(first, "one two three");
    let second = f.element(list, "span", &[("class", "child")]);
    f.text(second, "four");
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let frame = input();
    let mut select = |scope, selector, mode| {
        engine.query(
            &frame,
            Query::Selector {
                scope: id(scope),
                selector,
                mode,
            },
        )
    };
    assert_eq!(
        select(list, ":scope > .child:first-child", SelectMode::First).unwrap(),
        QueryValue::Node(Some(id(first)))
    );
    assert_eq!(
        select(list, "#list, :scope > .child", SelectMode::All).unwrap(),
        QueryValue::Nodes(vec![id(first), id(second)])
    );
    assert_eq!(
        select(first, ":scope.child", SelectMode::Match).unwrap(),
        QueryValue::Bool(true)
    );
    assert_eq!(
        select(first, "#list", SelectMode::Closest).unwrap(),
        QueryValue::Node(Some(id(list)))
    );
    assert_eq!(
        select(first, ":not(", SelectMode::Match),
        Err(EngineError::InvalidSelector)
    );
    assert_eq!(
        select(999, "span", SelectMode::Match),
        Err(EngineError::MissingNode(id(999)))
    );
    let QueryValue::Rects(rects) = engine.query(&frame, Query::ClientRects(id(first))).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(rects.len(), 3);
    assert!(
        rects
            .windows(2)
            .all(|pair| pair[0].origin.y < pair[1].origin.y)
    );
    flush(
        &mut engine,
        &[
            record(Opcode::Remove, list, second, 0),
            record(Opcode::Insert, list, second, first),
            record(Opcode::Remove, list, first, 0),
        ],
    );
    let select = |scope, selector, mode| Query::Selector {
        scope: id(scope),
        selector,
        mode,
    };
    assert_eq!(
        engine
            .query(
                &frame,
                select(list, ":scope > .child:first-child", SelectMode::First)
            )
            .unwrap(),
        QueryValue::Node(Some(id(second)))
    );
    assert_eq!(
        engine
            .query(&frame, select(first, ".child", SelectMode::Match))
            .unwrap(),
        QueryValue::Bool(true)
    );
    assert_eq!(
        engine
            .query(&frame, Query::BoundingRect(id(first)))
            .unwrap(),
        QueryValue::Rect(Rect::default())
    );
}

#[test]
fn matches_ids_and_classes_given_to_detached_elements_since_the_last_restyle() {
    let mut f = Fixture::new("div { display: block }");
    let host = f.element(BODY, "div", &[]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let frame = input();
    engine.update_layout(&frame).unwrap();

    // A batch that only builds a detached subtree renders nothing, so it
    // runs no restyle, the way a code block is rendered before insertion.
    const NS: u32 = 900;
    const DIV: u32 = 901;
    const CLASS: u32 = 902;
    const ID: u32 = 903;
    const STYLE: u32 = 904;
    const OUTER: u32 = 800;
    const INNER: u32 = 801;
    let strings: Vec<Vec<u16>> = [
        "http://www.w3.org/1999/xhtml",
        "div",
        "class",
        "id",
        "style",
        "outer",
        "code",
        "inner",
        "width: 30px",
    ]
    .iter()
    .map(|text| text.encode_utf16().collect())
    .collect();
    let strings: Vec<&[u16]> = strings.iter().map(Vec::as_slice).collect();
    engine
        .flush(DecodedBatch {
            records: &[
                record(Opcode::DefineAtom, NS, 0, 4),
                record(Opcode::DefineAtom, DIV, 1, 1),
                record(Opcode::DefineAtom, CLASS, 2, 2),
                record(Opcode::DefineAtom, ID, 3, 2),
                record(Opcode::DefineAtom, STYLE, 4, 2),
                record(Opcode::CreateElement, OUTER, DIV, NS),
                record(Opcode::SetAttr, OUTER, CLASS, 5),
                record(Opcode::SetAttr, OUTER, STYLE, 8),
                record(Opcode::CreateElement, INNER, DIV, NS),
                record(Opcode::SetAttr, INNER, CLASS, 6),
                record(Opcode::SetAttr, INNER, ID, 7),
                record(Opcode::Insert, OUTER, INNER, 0),
            ],
            strings: &strings,
            staged_bytes: &[],
        })
        .unwrap();
    let mut select = |scope, selector, mode| {
        engine
            .query(
                &frame,
                Query::Selector {
                    scope: id(scope),
                    selector,
                    mode,
                },
            )
            .unwrap()
    };
    assert_eq!(
        select(OUTER, ".code", SelectMode::First),
        QueryValue::Node(Some(id(INNER)))
    );
    assert_eq!(
        select(OUTER, "#inner", SelectMode::All),
        QueryValue::Nodes(vec![id(INNER)])
    );
    assert_eq!(
        select(INNER, ".outer > #inner.code", SelectMode::Match),
        QueryValue::Bool(true)
    );
    assert_eq!(
        select(INNER, ".outer", SelectMode::Closest),
        QueryValue::Node(Some(id(OUTER)))
    );

    // The query leaves the rest of the elements' data to the restyle that
    // attaching them runs, such as the inline style given while detached.
    flush(&mut engine, &[record(Opcode::Insert, host, OUTER, 0)]);
    engine.update_layout(&frame).unwrap();
    let QueryValue::Rect(rect) = engine
        .query(&frame, Query::BoundingRect(id(OUTER)))
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(rect.size.width, 30.0);
}

#[test]
fn parses_detached_html_in_context_and_round_trips_utf16() {
    let mut f = Fixture::new("");
    let table = f.element(BODY, "table", &[]);
    let select = f.element(BODY, "select", &[]);
    let textarea = f.element(BODY, "textarea", &[]);
    let form = f.element(BODY, "form", &[]);
    let form_context = f.element(form, "div", &[]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    flush(&mut engine, &[record(Opcode::Remove, BODY, table, 0)]);
    let parse = |node, html: &str| {
        engine
            .parse_fragment(id(node), &html.encode_utf16().collect::<Vec<_>>())
            .unwrap()
    };
    let [ParsedNode::Element { name, children, .. }] = &parse(table, "<tr><td>A</td></tr>")[..]
    else {
        panic!("expected tbody");
    };
    assert_eq!(name.local, "tbody");
    assert!(matches!(&children[..], [ParsedNode::Element { name, .. }] if name.local == "tr"));
    let selected = parse(select, "<b>outside</b><option>A<option>B");
    assert!(
        matches!(&selected[..], [ParsedNode::Element { name: bold, .. }, ParsedNode::Element { name, .. }, ParsedNode::Element { name: second, .. }] if bold.local == "b" && name.local == "option" && second.local == "option")
    );
    let text = parse(textarea, "<b>&amp;");
    assert_eq!(text, [ParsedNode::Text("<b>&".encode_utf16().collect())]);
    assert!(
        matches!(&parse(form_context, "<form><input></form>")[..], [ParsedNode::Element { name, .. }] if name.local == "input")
    );
    let html: Vec<_> = "<template><svg viewBox='0 0 2 2'><use xlink:href='#a'/></svg><!--"
        .encode_utf16()
        .chain([0xd801])
        .chain("-->".encode_utf16())
        .chain([0xd800])
        .chain("&#xF0000;</template>".encode_utf16())
        .collect();
    let result = engine.parse_fragment(id(form_context), &html).unwrap();
    let [ParsedNode::Element { name, children, .. }] = &result[..] else {
        panic!("expected template");
    };
    assert_eq!(name.local, "template");
    let [
        ParsedNode::Element {
            name,
            attrs,
            children: svg_children,
        },
        ParsedNode::Comment(comment),
        ParsedNode::Text(text),
    ] = &children[..]
    else {
        panic!("{children:?}");
    };
    assert_eq!(name.namespace, "http://www.w3.org/2000/svg");
    assert_eq!(attrs[0].0.local, "viewBox");
    let [ParsedNode::Element { attrs, .. }] = &svg_children[..] else {
        panic!()
    };
    assert_eq!(attrs[0].0.namespace, "http://www.w3.org/1999/xlink");
    assert_eq!(attrs[0].0.prefix.as_deref(), Some("xlink"));
    assert_eq!(comment, &[0xd801]);
    assert_eq!(text, &[0xd800, 0xdb80, 0xdc00]);

    // KaTeX's MathML: `xmlns` on a foreign element is in the XMLNS namespace
    // with no prefix, and `xmlns:xlink` keeps its prefix.
    let math = parse(
        form_context,
        "<math xmlns='http://www.w3.org/1998/Math/MathML'><mi>x</mi></math>\
         <svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'></svg>",
    );
    let [
        ParsedNode::Element {
            name: math,
            attrs: math_attrs,
            ..
        },
        ParsedNode::Element {
            attrs: svg_attrs, ..
        },
    ] = &math[..]
    else {
        panic!("{math:?}");
    };
    assert_eq!(math.namespace, "http://www.w3.org/1998/Math/MathML");
    let xmlns = &math_attrs[0].0;
    assert_eq!(
        (
            xmlns.namespace.as_str(),
            xmlns.local.as_str(),
            xmlns.prefix.as_deref()
        ),
        ("http://www.w3.org/2000/xmlns/", "xmlns", None)
    );
    assert_eq!(svg_attrs[0].0.prefix, None);
    assert_eq!(svg_attrs[1].0.prefix.as_deref(), Some("xmlns"));
    assert_eq!(svg_attrs[1].0.local, "xlink");
}

#[test]
fn measures_svg_objects_and_shapes_canvas_text_with_font_environment() {
    let mut f = Fixture::new("body { margin: 0; font-size: 20px } text { font: 20px monospace }");
    f.ns = f
        .journal
        .intern(
            oxreact_types::journal::AtomKind::Namespace,
            &"http://www.w3.org/2000/svg"
                .encode_utf16()
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let svg = f.element(
        BODY,
        "svg",
        &[
            ("width", "200"),
            ("height", "100"),
            ("viewBox", "0 0 100 50"),
        ],
    );
    let group = f.element(svg, "g", &[("transform", "translate(5 10)")]);
    let rect = f.element(
        group,
        "rect",
        &[
            ("x", "10"),
            ("y", "12"),
            ("width", "25"),
            ("height", "5"),
            ("transform", "translate(2 3)"),
        ],
    );
    let text = f.element(svg, "text", &[("x", "10"), ("y", "35")]);
    f.text(text, "gA");
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let frame = input();
    assert_eq!(
        engine.query(&frame, Query::SvgBBox(id(rect))).unwrap(),
        QueryValue::Rect(Rect::new(10.0, 12.0, 25.0, 5.0))
    );
    assert_eq!(
        engine.query(&frame, Query::SvgBBox(id(group))).unwrap(),
        QueryValue::Rect(Rect::new(12.0, 15.0, 25.0, 5.0))
    );
    assert_eq!(
        engine.query(&frame, Query::BoundingRect(id(rect))).unwrap(),
        QueryValue::Rect(Rect::new(34.0, 50.0, 50.0, 10.0))
    );
    let units: Vec<_> = "gA".encode_utf16().collect();
    let request = MeasureText {
        font_css: "1em monospace",
        direction: Direction::Ltr,
        text: &units,
        font_environment: Some(id(BODY)),
        letter_spacing: 0.0,
        word_spacing: 0.0,
    };
    let result = engine.measure_text(request).unwrap();
    assert!(result.width > 20.0 && result.width < 30.0, "{result:?}");
    assert!(
        result.actual_ascent > 10.0 && result.actual_descent > 1.0 && result.font_ascent > 0.0,
        "{result:?}"
    );
    assert_eq!(
        engine
            .query(&frame, Query::SvgComputedTextLength(id(text)))
            .unwrap(),
        QueryValue::Number(result.width)
    );
    assert!(
        engine
            .measure_text(MeasureText {
                letter_spacing: 2.0,
                ..request
            })
            .unwrap()
            .width
            > result.width + 1.0
    );
    let empty = engine
        .measure_text(MeasureText {
            text: &[],
            ..request
        })
        .unwrap();
    let QueryValue::Rect(text_bounds) = engine.query(&frame, Query::SvgBBox(id(text))).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(text_bounds.origin.x, 10.0);
    assert!((f64::from(text_bounds.size.width) - result.width).abs() < 0.001);
    let QueryValue::Rect(svg_bounds) = engine.query(&frame, Query::SvgBBox(id(svg))).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(svg_bounds.origin.x, 10.0);
    assert!(svg_bounds.max_y() >= text_bounds.max_y());
    let QueryValue::Rect(text_client) =
        engine.query(&frame, Query::BoundingRect(id(text))).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(text_client.origin.x, 20.0);
    assert!((text_client.size.width - text_bounds.size.width * 2.0).abs() < 0.001);
    assert_eq!(empty.width, 0.0);
    assert_eq!(empty.actual_ascent, 0.0);
    assert_eq!(empty.font_ascent, result.font_ascent);
}

#[cfg(target_os = "macos")]
#[test]
fn uses_blinks_macos_courier_ascent_for_line_boxes_and_canvas() {
    // Chromium 159 tries Courier first for generic monospace on macOS. Its
    // font ascent increases by two CSS pixels at both of these sizes.
    let mut fixture = Fixture::new(
        "body { margin: 0 }
         #code { font: 12px/20px monospace }
         #measure { display: inline-block; font: 13px monospace }",
    );
    let line = fixture.element(BODY, "div", &[]);
    let code = fixture.element(line, "span", &[("id", "code")]);
    fixture.text(code, "code");
    let measure = fixture.element(BODY, "span", &[("id", "measure")]);
    fixture.text(measure, "WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW");
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();

    for (node, height) in [(code, 14.0), (measure, 15.0)] {
        let QueryValue::Rect(rect) = engine
            .query(&input(), Query::BoundingRect(id(node)))
            .unwrap()
        else {
            panic!("expected bounding rect");
        };
        assert_eq!(rect.size.height, height);
    }

    for (font_css, ascent, descent) in [
        ("12px monospace", 11.0, 3.0),
        ("13px monospace", 12.0, 3.0),
        ("13px Helvetica", 12.0, 3.0),
        ("12px Times", 11.0, 3.0),
        ("2px Courier", 1.5078125, 0.4921875),
        ("3px Courier", 2.26171875, 0.73828125),
    ] {
        for text in ["gA", "🦀", ""] {
            let units: Vec<_> = text.encode_utf16().collect();
            let metrics = engine
                .measure_text(MeasureText {
                    font_css,
                    direction: Direction::Ltr,
                    text: &units,
                    font_environment: Some(id(BODY)),
                    letter_spacing: 0.0,
                    word_spacing: 0.0,
                })
                .unwrap();
            assert_eq!(
                (metrics.font_ascent, metrics.font_descent),
                (ascent, descent),
                "{font_css} with {text:?}"
            );
        }
    }
}

#[test]
fn orders_scrolling_per_owner_and_clamps_to_current_layout() {
    use oxreact_types::ScrollOffset;

    let mut fixture = Fixture::new(
        "body { margin: 0 }
         #scroll { width: 100px; height: calc(100vh - 400px); overflow: auto }
         #before { height: 140px } #target { height: 20px } #after { height: 70px }",
    );
    let scroller = fixture.element(BODY, "div", &[("id", "scroll")]);
    fixture.element(scroller, "div", &[("id", "before")]);
    let target = fixture.element(scroller, "div", &[("id", "target")]);
    fixture.element(scroller, "div", &[("id", "after")]);
    let pack = fixture.pack();
    let (send, _receiver) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let offset_at = |y, generation| ScrollOffset {
        owner: oxreact_types::DocumentId::ROOT.node(id(scroller)),
        offset: Point { x: 0.0, y },
        generation,
    };
    let first_sync = [offset_at(45.0, 3)];
    let mut read = input();
    read.scroll = ScrollSync {
        frame: 3,
        tick: 1,
        offsets: &first_sync,
    };
    let geometry = |engine: &mut StaticDocument<'_>, frame: &FrameInput<'_>| {
        let QueryValue::Rect(rect) = engine
            .query(frame, Query::BoundingRect(id(target)))
            .unwrap()
        else {
            unreachable!()
        };
        rect.origin.y
    };
    let offset = |engine: &StaticDocument<'_>| {
        let frame = engine
            .snapshot()
            .0
            .nodes
            .values()
            .filter_map(|fragment| fragment.scroll)
            .find(|frame| frame.owner == id(scroller))
            .unwrap();
        (frame.offset.x, frame.offset.y, frame.generation)
    };
    assert_eq!(geometry(&mut engine, &read), 95.0);
    assert_eq!(offset(&engine), (0.0, 45.0, 3));

    flush(
        &mut engine,
        &[record(
            Opcode::ScrollTo,
            scroller,
            (-10.0f32).to_bits(),
            500.0f32.to_bits(),
        )],
    );
    assert_eq!(geometry(&mut engine, &read), -10.0);
    assert_eq!(offset(&engine), (0.0, 150.0, 4));
    // scrollIntoView computes its alignment in oxreact-dom and journals ScrollTo.
    flush(
        &mut engine,
        &[record(
            Opcode::ScrollTo,
            scroller,
            0.0f32.to_bits(),
            140.0f32.to_bits(),
        )],
    );
    assert_eq!(geometry(&mut engine, &read), 0.0);
    assert_eq!(offset(&engine), (0.0, 140.0, 5));

    let equal_sync = [offset_at(12.0, 5)];
    let mut equal = read.clone();
    equal.scroll = ScrollSync {
        frame: 9,
        tick: 9,
        offsets: &equal_sync,
    };
    assert_eq!(geometry(&mut engine, &equal), 0.0);
    let newer_sync = [offset_at(31.0, 6)];
    read.scroll.offsets = &newer_sync;
    assert_eq!(geometry(&mut engine, &read), 109.0);
    assert_eq!(offset(&engine), (0.0, 31.0, 6));

    read.tick.viewport.css.height = 620.0;
    read.tick.viewport.epoch = 2;
    assert_eq!(geometry(&mut engine, &read), 130.0);
    assert_eq!(offset(&engine), (0.0, 10.0, 7));
}

#[test]
fn zero_duration_keyframes_keep_the_underlying_style_and_emit_no_events() {
    let mut fixture = Fixture::new(
        "
        div { width: 20px; animation: size 0s both }
        @keyframes size { from { width: 30px } to { width: 40px } }
        ",
    );
    let target = fixture.element(BODY, "div", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut frame = input();
    for _ in 0..3 {
        let QueryValue::Rect(rect) = engine
            .query(&frame, Query::BoundingRect(id(target)))
            .unwrap()
        else {
            panic!("expected bounds");
        };
        assert_eq!(rect.size.width, 20.0);
        assert!(!engine.has_running_animations());
        assert!(engine.take_animation_events().is_empty());
        frame.tick.vsync += Duration::from_millis(16);
        frame.tick.sequence += 1;
    }
}

#[test]
fn hover_rules_use_the_pointer_capabilities_supplied_by_the_host() {
    use oxreact_types::{engine::PointerMedia, journal::ElementState};
    let mut fixture = Fixture::new(
        "
        @layer utilities {
            button { width: 20px }
            @media (hover: hover) { button:hover { width: 40px } }
        }
        ",
    );
    let target = fixture.element(BODY, "button", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    flush(
        &mut engine,
        &[record(
            Opcode::SetState,
            target,
            ElementState::HOVER.bits(),
            ElementState::HOVER.bits(),
        )],
    );
    let mut frame = input();
    for (hover, expected) in [(false, 20.0), (true, 40.0), (false, 20.0)] {
        frame.media.primary_pointer = PointerMedia::Fine;
        frame.media.primary_hover = hover;
        engine.set_media_state(&frame.tick.viewport, &frame.media);
        let QueryValue::Rect(rect) = engine
            .query(&frame, Query::BoundingRect(id(target)))
            .unwrap()
        else {
            panic!("expected bounds");
        };
        assert_eq!(rect.size.width, expected);
    }
}

#[test]
fn css_supports_uses_stylo_for_declarations_and_selectors() {
    let pack = Fixture::new("").pack();
    let (send, _updates) = resource_channel();
    let engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let supports = |text: &str| engine.css_supports(&text.encode_utf16().collect::<Vec<_>>());
    assert!(supports("(display: grid)"));
    assert!(!supports("(display: absent-layout-mode)"));
    assert!(supports("selector(figure:has(figcaption))"));
    assert!(!supports("(display: grid) nonsense"));
}

#[test]
fn supports_rules_and_css_supports_say_no_to_what_layout_or_paint_ignore() {
    let mut fixture = Fixture::new(
        "
        div { width: 10px }
        @supports (float: left) { .ignored { width: 20px } }
        @supports not (float: left) { .fallback { width: 30px } }
        @media screen {
            @supports (display: grid) and (not (tab-size: 4)) { .nested { width: 40px } }
        }
        .outer { @supports (clip: rect(0, 0, 0, 0)) { width: 50px } }
        @SUPPORTS (float: none) { .no-op { width: 60px } }
        ",
    );
    let targets = ["ignored", "fallback", "nested", "outer", "no-op"]
        .map(|class| fixture.element(BODY, "div", &[("class", class)]));
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let frame = input();
    engine.update_layout(&frame).unwrap();
    let widths = targets.map(|target| {
        let QueryValue::Rect(rect) = engine
            .query(&frame, Query::BoundingRect(id(target)))
            .unwrap()
        else {
            panic!("expected bounds");
        };
        rect.size.width
    });
    // Floats are not laid out and clips are not painted, so the rules that
    // ask for them stay off and the fallback applies; a value that asks
    // for what the engine does anyway is supported.
    assert_eq!(widths, [10.0, 30.0, 40.0, 10.0, 60.0]);

    let supports = |text: &str| engine.css_supports(&text.encode_utf16().collect::<Vec<_>>());
    assert!(!supports("(float: left)"));
    assert!(!supports("float: LEFT !important"));
    assert!(!supports("(Clip: rect(0, 0, 0, 0))"));
    assert!(!supports("(display: table-caption)"));
    assert!(!supports("(display: grid) and (tab-size: 4)"));
    assert!(supports("(display: grid) or (tab-size: 4)"));
    assert!(supports("not (float: left)"));
    assert!(supports("(float: none)"));
    assert!(supports("(tab-size: 8)"));
    assert!(supports("(float: inherit)"));
    assert!(supports("(display: table-cell)"));
}

#[test]
#[ignore = "release timing probe"]
fn markdown_fragment_parse_timing() {
    use std::{fmt::Write, hint::black_box};

    let mut fixture = Fixture::new("");
    let preview = fixture.element(BODY, "article", &[]);
    let pack = fixture.pack();
    let (sender, _updates) = resource_channel();
    let engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), sender).unwrap();
    let mut markup = String::new();
    for n in 0..400 {
        writeln!(
            markup,
            "<h2>Section {n}</h2>\n<p>Some <em>emphasis</em>, <strong>bold</strong> and <code>code</code> in paragraph {n}, plus <a href=\"https://example.com/{n}\">a link</a>.</p>\n<ul>\n<li>item a</li>\n<li>item b</li>\n</ul>"
        )
        .unwrap();
    }
    let markup: Vec<_> = markup.encode_utf16().collect();
    let mut timings = Vec::new();
    for _ in 0..31 {
        let start = Instant::now();
        let parsed = engine
            .parse_fragment(id(preview), black_box(&markup))
            .unwrap();
        timings.push(start.elapsed());
        assert_eq!(black_box(parsed).len(), 2400);
    }
    timings.remove(0);
    timings.sort_unstable();
    eprintln!(
        "parse 3,600 elements, p50={:?}, p95={:?}",
        timings[timings.len() / 2],
        timings[timings.len() * 95 / 100]
    );
}

#[test]
fn leaves_anonymous_table_boxes_out_of_their_elements_rects() {
    let mut fixture = Fixture::new(
        "body { margin: 0 } .cell { display: table-cell; width: 30px; height: 10px }
         .table { display: table } .box { display: inline-block; width: 40px; height: 10px }",
    );
    // An anonymous table wraps the cells, and an anonymous cell the box.
    let block = fixture.element(BODY, "div", &[]);
    for _ in 0..2 {
        fixture.element(block, "span", &[("class", "cell")]);
    }
    let table = fixture.element(BODY, "div", &[("class", "table")]);
    fixture.element(table, "span", &[("class", "box")]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    let rects = |engine: &mut StaticDocument<'_>, node| {
        let QueryValue::Rects(rects) = engine
            .query(&input(), Query::ClientRects(id(node)))
            .unwrap()
        else {
            panic!("expected client rects");
        };
        rects
    };
    assert_eq!(
        rects(&mut engine, block),
        [Rect::new(0.0, 0.0, VIEWPORT.width, 10.0)]
    );
    let [table_rect] = rects(&mut engine, table)[..] else {
        panic!("expected the table's own box only");
    };
    assert_eq!(
        (
            table_rect.origin.x,
            table_rect.origin.y,
            table_rect.size.width
        ),
        (0.0, 10.0, 40.0)
    );
}

#[test]
fn measures_table_rows_and_sections_from_their_tracks() {
    let mut fixture = Fixture::new(
        "body { margin: 0 } table { border-spacing: 4px; transform: translateX(10px) }
         th, td { width: 60px; height: 20px; padding: 0 }",
    );
    let table = fixture.element(BODY, "table", &[]);
    let head = fixture.element(table, "thead", &[]);
    let heading = fixture.element(head, "tr", &[]);
    for text in ["x", "y"] {
        let cell = fixture.element(heading, "th", &[]);
        fixture.text(cell, text);
    }
    let body = fixture.element(table, "tbody", &[]);
    let first = fixture.element(body, "tr", &[]);
    let last = fixture.element(body, "tr", &[]);
    for row in [first, last] {
        let cell = fixture.element(row, "td", &[]);
        fixture.text(cell, "z");
    }
    let blank = fixture.element(body, "tr", &[]);
    let empty = fixture.element(table, "tbody", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    for (node, y, h) in [
        (head, 4.0, 20.0),
        (heading, 4.0, 20.0),
        (body, 28.0, 48.0),
        (first, 28.0, 20.0),
        (last, 52.0, 20.0),
        (blank, 76.0, 0.0),
        (empty, 76.0, 0.0),
    ] {
        let want = Rect::new(14.0, y, 124.0, h);
        let QueryValue::Rects(rects) = engine
            .query(&input(), Query::ClientRects(id(node)))
            .unwrap()
        else {
            panic!("expected client rects");
        };
        assert_eq!(rects, [want]);
        let QueryValue::Rect(bounds) = engine
            .query(&input(), Query::BoundingRect(id(node)))
            .unwrap()
        else {
            panic!("expected bounding rect");
        };
        assert_eq!(bounds, want);
    }
}

#[test]
fn spells_computed_font_family_names_as_chromium_does() {
    let mut fixture = Fixture::new(
        ".a { font-family: KaTeX_Main, math, Times New Roman, serif }
         .b { font-family: \"Inter\", \"Font Awesome 6\", 'serif', -apple-system, \"--x\", \"default\", Arial, \"SANS-serif\", Math }
         .c { font-family: \"a\\\"b\", 'Segoe UI Emoji', monospace, \"_x1\", \"1x\", \"-1x\", \"é\" }",
    );
    let nodes = ["a", "b", "c"].map(|class| fixture.element(BODY, "div", &[("class", class)]));
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    // What Chromium's getComputedStyle reports for the same rules.
    let expected = [
        r#"KaTeX_Main, math, "Times New Roman", serif"#,
        r#"Inter, "Font Awesome 6", "serif", -apple-system, "--x", "default", Arial, "SANS-serif", math"#,
        r#""a\"b", "Segoe UI Emoji", monospace, _x1, "1x", "-1x", é"#,
    ];
    for (node, expected) in nodes.into_iter().zip(expected) {
        let result = engine
            .query(
                &input(),
                Query::ComputedStyle {
                    node: id(node),
                    pseudo: None,
                    property: "font-family",
                },
            )
            .unwrap();
        assert_eq!(result, QueryValue::String(expected.into()));
    }
}

#[test]
fn negative_inline_margins_pull_the_following_content_back() {
    // KaTeX's patterns: a root index is an inline with margin-left 0.28em and
    // margin-right -0.56em, and `\!` is an empty inline-block with a negative
    // margin-right. Chromium lets both pull what follows back.
    let mut fixture = Fixture::new(
        "body { margin: 0; font: 20px/30px monospace }
         .root { margin-left: 6px; margin-right: -18px }
         .space { display: inline-block; width: 0; margin-right: -12px }",
    );
    let first = fixture.element(BODY, "div", &[]);
    let root = fixture.element(first, "span", &[("class", "root")]);
    fixture.text(root, "ab");
    let radical = fixture.element(first, "span", &[]);
    fixture.text(radical, "c");
    let second = fixture.element(BODY, "div", &[]);
    let preceding = fixture.element(second, "span", &[]);
    fixture.text(preceding, "xy");
    fixture.element(second, "span", &[("class", "space")]);
    let pulled = fixture.element(second, "span", &[]);
    fixture.text(pulled, "z");
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    let mut bounds = |node| {
        let QueryValue::Rect(rect) = engine
            .query(&input(), Query::BoundingRect(id(node)))
            .unwrap()
        else {
            panic!("expected a rect");
        };
        rect
    };
    // Measure the glyphs since the generic monospace font varies by platform.
    let root = bounds(root);
    assert_eq!(root.origin.x, 6.0);
    assert_eq!(bounds(radical).origin.x, root.max_x() - 18.0);
    assert_eq!(bounds(pulled).origin.x, bounds(preceding).max_x() - 12.0);
}

#[test]
fn keeps_fractional_font_sizes_unquantized() {
    // KaTeX's 1.21em of a 14px paragraph. Gecko snaps font sizes to 1/60 px
    // (16.9333px); Chromium keeps the float, and em lengths follow it.
    let mut fixture = Fixture::new(
        "p { font-size: 14px }
         .katex { font: normal 1.21em serif; line-height: 1.2 }
         .strut { display: inline-block; vertical-align: -0.686em }
         .script { font-size: 0.7em }",
    );
    let paragraph = fixture.element(BODY, "p", &[]);
    let katex = fixture.element(paragraph, "span", &[("class", "katex")]);
    let strut = fixture.element(katex, "span", &[("class", "strut")]);
    let script = fixture.element(katex, "span", &[("class", "script")]);
    fixture.text(script, "x");
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    // What Chromium's getComputedStyle reports for the same rules.
    for (node, property, expected) in [
        (katex, "font-size", "16.94px"),
        (katex, "line-height", "20.328px"),
        (strut, "vertical-align", "-11.6208px"),
        (script, "font-size", "11.858px"),
    ] {
        let result = engine
            .query(
                &input(),
                Query::ComputedStyle {
                    node: id(node),
                    pseudo: None,
                    property,
                },
            )
            .unwrap();
        assert_eq!(result, QueryValue::String(expected.into()), "{property}");
    }
}

#[test]
fn spells_used_lengths_with_six_significant_digits() {
    let mut fixture = Fixture::new(
        "body { margin: 0 }
         .r { position: relative; top: calc(100px / 3); left: calc(-1.716 * 16.94px);
              padding-left: calc(10px / 3); margin-top: 0.1234567px }",
    );
    let node = fixture.element(BODY, "div", &[("class", "r")]);
    fixture.text(node, "r");
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    // What Chromium's getComputedStyle reports for the same rules.
    for (property, expected) in [
        ("top", "33.3333px"),
        ("left", "-29.069px"),
        ("padding-left", "3.33333px"),
        ("margin-top", "0.123457px"),
    ] {
        let result = engine
            .query(
                &input(),
                Query::ComputedStyle {
                    node: id(node),
                    pseudo: None,
                    property,
                },
            )
            .unwrap();
        assert_eq!(result, QueryValue::String(expected.into()), "{property}");
    }
}

#[test]
fn applies_chromium_ua_list_markers_and_horizontal_rule_style() {
    let mut fixture = Fixture::new("body { color: red; margin: 0 }");
    let outer = fixture.element(BODY, "ul", &[]);
    let item = fixture.element(outer, "li", &[]);
    fixture.text(item, "outer");
    let middle = fixture.element(item, "menu", &[]);
    let item = fixture.element(middle, "li", &[]);
    fixture.text(item, "middle");
    let ordered = fixture.element(item, "ol", &[]);
    let item = fixture.element(ordered, "li", &[]);
    let inner = fixture.element(item, "ul", &[]);
    let inner_item = fixture.element(inner, "li", &[]);
    fixture.text(inner_item, "inner");
    let rule = fixture.element(BODY, "hr", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    for (node, name, expected) in [
        (outer, "list-style-type", "disc"),
        (middle, "list-style-type", "circle"),
        (ordered, "list-style-type", "decimal"),
        (inner_item, "list-style-type", "square"),
        (rule, "color", "rgb(128, 128, 128)"),
        (rule, "border-top-color", "rgb(128, 128, 128)"),
        (rule, "border-top-style", "inset"),
        (rule, "overflow", "hidden"),
    ] {
        let QueryValue::String(value) = engine
            .query(
                &input(),
                Query::ComputedStyle {
                    node: id(node),
                    pseudo: None,
                    property: name,
                },
            )
            .unwrap()
        else {
            panic!("expected computed style");
        };
        assert_eq!(value, expected);
    }
    let QueryValue::Rect(bounds) = engine
        .query(&input(), Query::BoundingRect(id(rule)))
        .unwrap()
    else {
        panic!("expected rule bounds");
    };
    assert_eq!(bounds.size.height, 2.0);
}

#[test]
fn resolves_pointer_events_keywords_through_variables_and_visibility() {
    use oxreact_types::fragment::{FragmentKind, PointerEvents, Visibility};

    let mut fixture = Fixture::new(
        "#parent { pointer-events: none }
         .hit { pointer-events: var(--clickable); width: 20px; height: 20px }
         .hidden { visibility: hidden }",
    );
    let parent = fixture.element(BODY, "div", &[("id", "parent")]);
    let all = fixture.element(
        parent,
        "div",
        &[("class", "hit"), ("style", "--clickable: all")],
    );
    let hidden = fixture.element(
        parent,
        "div",
        &[("class", "hit hidden"), ("style", "--clickable: all")],
    );
    let inherited = fixture.element(parent, "div", &[("class", "hit")]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    for keyword in [
        "visiblePainted",
        "visibleFill",
        "visibleStroke",
        "visible",
        "painted",
        "fill",
        "stroke",
        "all",
    ] {
        let condition: Vec<_> = format!("(pointer-events: {keyword})")
            .encode_utf16()
            .collect();
        assert!(engine.css_supports(&condition));
    }
    for (node, expected) in [
        (parent, "none"),
        (all, "all"),
        (hidden, "all"),
        (inherited, "none"),
    ] {
        let result = engine
            .query(
                &input(),
                Query::ComputedStyle {
                    node: id(node),
                    pseudo: None,
                    property: "pointer-events",
                },
            )
            .unwrap();
        assert_eq!(result, QueryValue::String(expected.into()));
    }
    engine.update_layout(&input()).unwrap();
    let tree = engine.snapshot().0;
    let values = |node| {
        &tree
            .nodes
            .values()
            .find(|fragment| fragment.owner == id(node) && fragment.kind == FragmentKind::Box)
            .unwrap()
            .style
    };
    assert_eq!(values(all).interaction.pointer_events, PointerEvents::Auto);
    assert_eq!(values(all).stacking.visibility, Visibility::Visible);
    assert_eq!(values(hidden).stacking.visibility, Visibility::Hidden);
    assert_eq!(
        values(inherited).interaction.pointer_events,
        PointerEvents::None
    );
}

#[test]
fn links_inserted_after_load_read_same_origin_sheets_from_the_pack() {
    let mut f = Fixture::new("body { margin: 0 }");
    let loaded = f.element(
        BODY,
        "link",
        &[("rel", "stylesheet"), ("href", "/assets/late%20one.css")],
    );
    let missing = f.element(
        BODY,
        "link",
        &[("rel", "stylesheet"), ("href", "/assets/missing.css")],
    );
    let foreign = f.element(
        BODY,
        "link",
        &[
            ("rel", "stylesheet"),
            ("href", "https://cdn.test/assets/late%20one.css"),
        ],
    );
    let target = f.element(BODY, "div", &[("id", "target")]);
    let pack = f.pack_with_assets(&[(
        "/assets/late one.css",
        3,
        b"#target { width: 42px; height: 1px }",
    )]);
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let frame = input();
    let loaded_state = |engine: &mut StaticDocument, node| {
        engine.query(&frame, Query::SheetLoaded(id(node))).unwrap()
    };
    assert_eq!(loaded_state(&mut engine, loaded), QueryValue::Bool(true));
    assert_eq!(loaded_state(&mut engine, missing), QueryValue::Bool(false));
    assert_eq!(loaded_state(&mut engine, foreign), QueryValue::Bool(false));
    let QueryValue::Rect(rect) = engine
        .query(&frame, Query::BoundingRect(id(target)))
        .unwrap()
    else {
        panic!("expected target rect");
    };
    assert_eq!(rect.size.width, 42.0);
}

const TEXT_CSS: &str = "body { margin: 0; font: 16px/20px 'Liberation Mono', monospace }";

type Updates = std::sync::mpsc::Receiver<oxreact_types::render::ResourceMessage>;

fn text_engine(pack: &oxreact_assets::Pack) -> (StaticDocument<'_>, Updates) {
    let (send, updates) = resource_channel();
    let engine =
        StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    (engine, updates)
}

/// The painted text boxes of a Text node, in line order.
fn text_boxes(engine: &mut StaticDocument<'_>, node: u32) -> Vec<Rect> {
    engine.update_layout(&input()).unwrap();
    let mut boxes: Vec<_> = engine
        .snapshot()
        .0
        .nodes
        .values()
        .filter(|fragment| {
            fragment.owner == id(node)
                && fragment.kind == oxreact_types::fragment::FragmentKind::Text
        })
        .map(|fragment| fragment.border_box)
        .collect();
    boxes.sort_by(|a, b| a.origin.y.total_cmp(&b.origin.y));
    boxes
}

fn text_rects(
    engine: &mut StaticDocument<'_>,
    frame: &FrameInput<'_>,
    node: u32,
    range: [u32; 2],
) -> Vec<Rect> {
    match engine
        .query(
            frame,
            Query::TextRects {
                node: id(node),
                start_utf16: range[0],
                end_utf16: range[1],
            },
        )
        .unwrap()
    {
        QueryValue::Rects(rects) => rects,
        other => panic!("expected rects, got {other:?}"),
    }
}

fn caret_at(
    engine: &mut StaticDocument<'_>,
    frame: &FrameInput<'_>,
    hit: u32,
    x: f32,
    y: f32,
) -> Option<(u32, u32)> {
    match engine
        .query(
            frame,
            Query::CaretAtHit {
                hit: id(hit),
                point: Point { x, y },
            },
        )
        .unwrap()
    {
        QueryValue::Caret(caret) => caret.map(|(node, offset)| (node.raw(), offset)),
        other => panic!("expected a caret, got {other:?}"),
    }
}

#[track_caller]
fn assert_rects(actual: &[Rect], expected: &[Rect]) {
    let close = |a: &Rect, b: &Rect| {
        [
            (a.origin.x, b.origin.x),
            (a.origin.y, b.origin.y),
            (a.size.width, b.size.width),
            (a.size.height, b.size.height),
        ]
        .iter()
        .all(|(a, b)| (a - b).abs() < 0.01)
    };
    assert!(
        actual.len() == expected.len() && actual.iter().zip(expected).all(|(a, b)| close(a, b)),
        "{actual:?} != {expected:?}"
    );
}

/// The advance of one character, checked against Liberation Mono's
/// 1229/2048 em where the test font is installed.
fn advance(text: Rect, chars: f32) -> f32 {
    let advance = text.size.width / chars;
    if !super::liberation_mono_missing_on_windows() {
        assert!((advance - 16.0 * 1229.0 / 2048.0).abs() < 0.01, "{advance}");
    }
    advance
}

#[test]
fn text_rects_cover_one_box_per_line_and_collapse_to_carets() {
    let mut f = Fixture::new(&format!(
        "{TEXT_CSS}
        #tall {{ width: 300px; padding: 10px; line-height: 40px }}
        #narrow {{ width: 60px }}
        #spans {{ width: 300px }}
        #gap {{ padding-left: 5px }}
        #spaces {{ width: 300px; padding-left: 20px }}
        #hidden {{ display: none }}"
    ));
    let tall = f.element(BODY, "div", &[("id", "tall")]);
    f.text(tall, "hello world");
    let narrow = f.element(BODY, "div", &[("id", "narrow")]);
    f.text(narrow, "hello world");
    let spans = f.element(BODY, "div", &[("id", "spans")]);
    f.text(spans, "ab");
    let gap = f.element(spans, "span", &[("id", "gap")]);
    f.text(gap, "cd");
    f.text(spans, "ef");
    let spaces = f.element(BODY, "div", &[("id", "spaces")]);
    f.text(spaces, "x   y");
    let hidden = f.element(BODY, "div", &[("id", "hidden")]);
    f.text(hidden, "gone");
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let frame = input();
    let [tall_text, narrow_text, ab, cd, x_y, gone] = [
        tall + 1,
        narrow + 1,
        spans + 1,
        gap + 1,
        spaces + 1,
        hidden + 1,
    ];

    let [text] = text_boxes(&mut engine, tall_text)[..] else {
        panic!("one text box");
    };
    let em = advance(text, 11.0);
    let (x, y, height) = (text.origin.x, text.origin.y, text.size.height);
    // Chromium sizes a range's rects, collapsed or not, to the text box of
    // the font rather than the 40px line box.
    assert!(height < 40.0 && y > 10.0);
    assert_rects(
        &text_rects(&mut engine, &frame, tall_text, [1, 4]),
        &[Rect::new(x + em, y, 3.0 * em, height)],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, tall_text, [2, 2]),
        &[Rect::new(x + 2.0 * em, y, 0.0, height)],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, tall_text, [11, 11]),
        &[Rect::new(x + 11.0 * em, y, 0.0, height)],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, tall_text, [0, 99]),
        &[Rect::new(x, y, 11.0 * em, height)],
    );

    // The space a soft wrap leaves at the end of a line takes no width.
    let [first, second] = text_boxes(&mut engine, narrow_text)[..] else {
        panic!("two lines");
    };
    assert!(second.origin.y > first.origin.y);
    assert_rects(
        &text_rects(&mut engine, &frame, narrow_text, [0, 11]),
        &[
            Rect::new(first.origin.x, first.origin.y, 5.0 * em, height),
            Rect::new(second.origin.x, second.origin.y, 5.0 * em, height),
        ],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, narrow_text, [3, 8]),
        &[
            Rect::new(first.origin.x + 3.0 * em, first.origin.y, 2.0 * em, height),
            Rect::new(second.origin.x, second.origin.y, 2.0 * em, height),
        ],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, narrow_text, [5, 5]),
        &[Rect::new(
            first.origin.x + 5.0 * em,
            first.origin.y,
            0.0,
            height,
        )],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, narrow_text, [6, 6]),
        &[Rect::new(second.origin.x, second.origin.y, 0.0, height)],
    );

    // A caret at the end of a node stays before the next inline's padding.
    let line = text_boxes(&mut engine, ab)[0];
    assert_rects(
        &text_rects(&mut engine, &frame, ab, [2, 2]),
        &[Rect::new(
            line.origin.x + 2.0 * em,
            line.origin.y,
            0.0,
            height,
        )],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, cd, [0, 0]),
        &[Rect::new(
            line.origin.x + 2.0 * em + 5.0,
            line.origin.y,
            0.0,
            height,
        )],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, cd, [0, 2]),
        &[Rect::new(
            line.origin.x + 2.0 * em + 5.0,
            line.origin.y,
            2.0 * em,
            height,
        )],
    );

    // Collapsed white space maps to the one space that renders.
    let line = text_boxes(&mut engine, x_y)[0];
    assert_eq!(line.origin.x, 20.0);
    assert_rects(
        &text_rects(&mut engine, &frame, x_y, [1, 4]),
        &[Rect::new(20.0 + em, line.origin.y, em, height)],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, x_y, [2, 4]),
        &[Rect::new(20.0 + 2.0 * em, line.origin.y, 0.0, height)],
    );

    assert!(text_rects(&mut engine, &frame, gone, [0, 4]).is_empty());
    assert!(text_rects(&mut engine, &frame, spans, [0, 1]).is_empty());
    flush(&mut engine, &[record(Opcode::Remove, tall, tall_text, 0)]);
    assert!(text_rects(&mut engine, &frame, tall_text, [0, 4]).is_empty());
}

#[test]
fn text_rects_and_carets_follow_transforms_and_scroll_offsets() {
    let mut f = Fixture::new(&format!(
        "{TEXT_CSS}
        #box {{ position: absolute; left: 400px; top: 0; width: 100px;
                transform: translate(10px, 20px) scale(2); transform-origin: 0 0 }}
        #scroller {{ position: absolute; left: 400px; top: 200px; width: 200px; height: 40px;
                     overflow: auto }}
        #spacer {{ height: 60px }}
        #after {{ height: 100px }}"
    ));
    let transformed = f.element(BODY, "div", &[("id", "box")]);
    f.text(transformed, "abcdef");
    let scroller = f.element(BODY, "div", &[("id", "scroller")]);
    f.element(scroller, "div", &[("id", "spacer")]);
    let span = f.element(scroller, "span", &[]);
    f.text(span, "scrolled text");
    f.element(scroller, "div", &[("id", "after")]);
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let offsets = [oxreact_types::ScrollOffset {
        owner: oxreact_types::DocumentId::ROOT.node(id(scroller)),
        offset: Point { x: 0.0, y: 50.0 },
        generation: 1,
    }];
    let mut frame = input();
    frame.scroll = ScrollSync {
        frame: 2,
        tick: 3,
        offsets: &offsets,
    };

    let [text] = text_boxes(&mut engine, transformed + 1)[..] else {
        panic!("one text box");
    };
    let em = advance(text, 6.0);
    assert_eq!(text.origin.x, 400.0);
    let client = |x: f32, y: f32| (410.0 + 2.0 * (x - 400.0), 20.0 + 2.0 * y);
    let (left, top) = client(text.origin.x + em, text.origin.y);
    assert_rects(
        &text_rects(&mut engine, &frame, transformed + 1, [1, 3]),
        &[Rect::new(left, top, 4.0 * em, 2.0 * text.size.height)],
    );
    let middle = text.origin.y + text.size.height / 2.0;
    for (column, offset) in [(1.3, 1), (1.7, 2)] {
        let (x, y) = client(400.0 + column * em, middle);
        assert_eq!(
            caret_at(&mut engine, &frame, transformed, x, y),
            Some((transformed + 1, offset))
        );
    }

    let [text] = text_boxes(&mut engine, span + 1)[..] else {
        panic!("one text box");
    };
    assert!(text.origin.y > 250.0);
    let top = text.origin.y - 50.0;
    assert_rects(
        &text_rects(&mut engine, &frame, span + 1, [0, 3]),
        &[Rect::new(400.0, top, 3.0 * em, text.size.height)],
    );
    for (hit, column, offset) in [(span, 1.3, 1), (scroller, 4.6, 5)] {
        assert_eq!(
            caret_at(
                &mut engine,
                &frame,
                hit,
                400.0 + column * em,
                top + text.size.height / 2.0
            ),
            Some((span + 1, offset))
        );
    }
}

#[test]
fn caret_positions_round_to_glyph_edges_and_clamp_to_line_boundaries() {
    let mut f = Fixture::new(&format!(
        "{TEXT_CSS}
        #tall {{ width: 300px; padding: 10px; line-height: 40px }}
        #narrow {{ width: 60px }}
        #spans {{ width: 300px }}
        #gap {{ padding-left: 5px }}
        #empty {{ width: 50px; height: 30px }}
        #outer {{ padding: 10px 0 30px }}
        p {{ margin: 0 0 20px }}
        #block {{ display: inline-block; width: 30px; height: 10px }}
        canvas {{ width: 20px; height: 10px }}"
    ));
    let tall = f.element(BODY, "div", &[("id", "tall")]);
    f.text(tall, "hello world");
    let narrow = f.element(BODY, "div", &[("id", "narrow")]);
    f.text(narrow, "hello world");
    let spans = f.element(BODY, "div", &[("id", "spans")]);
    f.text(spans, "ab");
    let gap = f.element(spans, "span", &[("id", "gap")]);
    f.text(gap, "cd");
    f.text(spans, "ef");
    f.element(spans, "br", &[]);
    f.text(spans, "gh");
    let empty = f.element(BODY, "div", &[("id", "empty")]);
    let objects = f.element(BODY, "div", &[]);
    f.text(objects, "ab");
    let canvas = f.element(objects, "canvas", &[]);
    f.text(objects, "cd");
    let block = f.element(objects, "span", &[("id", "block")]);
    let outer = f.element(BODY, "div", &[("id", "outer")]);
    let first = f.element(outer, "p", &[]);
    f.text(first, "first para");
    let second = f.element(outer, "p", &[]);
    f.text(second, "second");
    let pack = f.pack();
    let (engine, _updates) = text_engine(&pack);
    // Past the top or bottom of a line, Windows differs.
    let mut engine = engine.with_editing_platform(oxreact_layout::EditingPlatform::Unix);
    let frame = input();
    let [text] = text_boxes(&mut engine, tall + 1)[..] else {
        panic!("one text box");
    };
    let em = advance(text, 11.0);
    let tree = engine.snapshot().0;
    let border_box = |node| {
        tree.nodes
            .values()
            .find(|fragment| {
                fragment.owner == id(node)
                    && matches!(
                        fragment.kind,
                        oxreact_types::fragment::FragmentKind::Box
                            | oxreact_types::fragment::FragmentKind::Replaced
                    )
            })
            .unwrap()
            .border_box
    };
    let canvas_box = border_box(canvas);
    let outer_top = border_box(outer).origin.y;
    let mut at = |hit, x, y| caret_at(&mut engine, &frame, hit, x, y);

    // Over a glyph the caret goes to its nearer edge.
    let middle = text.origin.y + text.size.height / 2.0;
    for (column, offset) in [(0.2, 0), (1.3, 1), (1.7, 2), (4.49, 4), (10.6, 11)] {
        assert_eq!(
            at(tall, 10.0 + column * em, middle),
            Some((tall + 1, offset))
        );
    }
    // Beside a line the caret takes its nearer end, and past the top or
    // bottom of the paragraph its first or last position.
    assert_eq!(at(tall, 5.0, middle), Some((tall + 1, 0)));
    assert_eq!(at(tall, 250.0, middle), Some((tall + 1, 11)));
    assert_eq!(at(tall, 250.0, 12.0), Some((tall + 1, 11)));
    assert_eq!(at(tall, 30.0, 2.0), Some((tall + 1, 0)));
    assert_eq!(at(tall, 30.0, 55.0), Some((tall + 1, 11)));

    // Right of a soft-wrapped line is before the space the wrap removed.
    let narrow_lines = [70.0, 90.0];
    assert_eq!(at(narrow, 55.0, narrow_lines[0]), Some((narrow + 1, 5)));
    assert_eq!(at(narrow, 55.0, narrow_lines[1]), Some((narrow + 1, 11)));
    assert_eq!(at(narrow, 2.0, narrow_lines[1]), Some((narrow + 1, 6)));

    // Inline padding belongs to the text after it, and a forced break ends
    // the line at the text before it.
    let lines = [110.0, 130.0];
    let [ab, cd, ef, gh] = [spans + 1, gap + 1, gap + 2, gap + 4];
    assert_eq!(at(spans, 1.7 * em, lines[0]), Some((ab, 2)));
    for hit in [spans, gap] {
        assert_eq!(at(hit, 2.0 * em + 2.0, lines[0]), Some((cd, 0)));
    }
    assert_eq!(at(gap, 2.0 * em + 5.0 + 1.6 * em, lines[0]), Some((cd, 2)));
    assert_eq!(at(spans, 250.0, lines[0]), Some((ef, 2)));
    assert_eq!(at(spans, 250.0, lines[1]), Some((gh, 2)));
    assert_eq!(at(spans, 2.0, lines[1]), Some((gh, 0)));

    // Elements without text give a child index.
    assert_eq!(at(empty, 25.0, 155.0), Some((empty, 0)));
    let line = canvas_box.origin.y + canvas_box.size.height / 2.0;
    let canvas_start = 2.0 * em;
    assert_eq!(canvas_box.origin.x, canvas_start);
    assert_eq!(at(canvas, canvas_start + 4.0, line), Some((objects, 1)));
    assert_eq!(at(canvas, canvas_start + 16.0, line), Some((objects, 2)));
    assert_eq!(at(objects, canvas_start + 16.0, line), Some((objects, 2)));
    let block_start = canvas_start + 20.0 + 2.0 * em;
    assert_eq!(at(block, block_start + 5.0, line), Some((block, 0)));
    assert_eq!(at(objects, block_start + 25.0, line), Some((block, 0)));

    // Block children: the first one that ends below the point.
    assert_eq!(at(outer, 30.0, outer_top + 5.0), Some((first + 1, 0)));
    assert_eq!(at(outer, 30.0, outer_top + 35.0), Some((second + 1, 0)));
    assert_eq!(at(outer, 30.0, outer_top + 45.0), Some((second + 1, 0)));
    assert_eq!(at(outer, 500.0, outer_top + 80.0), Some((second + 1, 6)));
    // A point that misses every element resolves against the document.
    assert_eq!(at(1, 30.0, 470.0), Some((second + 1, 6)));
}

#[test]
fn measures_and_hits_editor_tokens_preserved_spaces_and_rtl_lines() {
    let mut f = Fixture::new(&format!(
        "{TEXT_CSS}
        .lines {{ position: absolute; left: 30px; top: 0; width: 400px; height: 100px;
                  transform: translate3d(0px, 0px, 0px); contain: strict }}
        .line {{ position: absolute; left: 0; width: 100%; height: 19px; line-height: 19px;
                 white-space: pre }}
        #wrap {{ position: absolute; top: 100px; width: 60px; white-space: pre-wrap }}
        #rtl {{ position: absolute; top: 200px; width: 300px; direction: rtl }}"
    ));
    // Monaco's view lines: a line span of token spans in a pre line.
    let lines = f.element(BODY, "div", &[("class", "lines")]);
    let mut tokens = Vec::new();
    for (top, words) in [(0, ["const", " x = ", "1;"]), (19, ["let", "  ", "y"])] {
        let line = f.element(
            lines,
            "div",
            &[("class", "line"), ("style", &format!("top: {top}px"))],
        );
        let content = f.element(line, "span", &[]);
        for word in words {
            let token = f.element(content, "span", &[("class", "token")]);
            f.text(token, word);
            tokens.push(token + 1);
        }
        tokens.push(line);
    }
    let wrap = f.element(BODY, "div", &[("id", "wrap")]);
    f.text(wrap, "hello world");
    let rtl = f.element(BODY, "div", &[("id", "rtl")]);
    f.text(rtl, "abc");
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let frame = input();
    let [konst, assign, one, first_line, _, spaces, y, second_line] = tokens[..] else {
        unreachable!()
    };
    let [text] = text_boxes(&mut engine, konst)[..] else {
        panic!("one text box");
    };
    let em = advance(text, 5.0);
    let (top, height) = (text.origin.y, text.size.height);
    assert_eq!(text.origin.x, 30.0);
    assert_rects(
        &text_rects(&mut engine, &frame, assign, [0, 5]),
        &[Rect::new(30.0 + 5.0 * em, top, 5.0 * em, height)],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, assign, [1, 2]),
        &[Rect::new(30.0 + 6.0 * em, top, em, height)],
    );
    assert_rects(
        &text_rects(&mut engine, &frame, spaces, [0, 2]),
        &[Rect::new(30.0 + 3.0 * em, top + 19.0, 2.0 * em, height)],
    );
    let middle = top + height / 2.0;
    assert_eq!(
        caret_at(&mut engine, &frame, one - 1, 30.0 + 10.3 * em, middle),
        Some((one, 0))
    );
    assert_eq!(
        caret_at(&mut engine, &frame, one - 1, 30.0 + 10.6 * em, middle),
        Some((one, 1))
    );
    assert_eq!(
        caret_at(&mut engine, &frame, assign - 1, 30.0 + 9.7 * em, middle),
        Some((assign, 5))
    );
    assert_eq!(
        caret_at(&mut engine, &frame, first_line, 300.0, middle),
        Some((one, 2))
    );
    assert_eq!(
        caret_at(
            &mut engine,
            &frame,
            second_line,
            30.0 + 4.4 * em,
            middle + 19.0
        ),
        Some((spaces, 1))
    );
    assert_eq!(
        caret_at(&mut engine, &frame, second_line, 300.0, middle + 19.0),
        Some((y, 1))
    );

    // A preserved space hangs past a soft wrap with its width, in a box of
    // its own, and the caret can go after it.
    let [first, second] = text_boxes(&mut engine, wrap + 1)[..] else {
        panic!("two lines");
    };
    assert_rects(
        &text_rects(&mut engine, &frame, wrap + 1, [0, 11]),
        &[
            Rect::new(0.0, first.origin.y, 5.0 * em, height),
            Rect::new(5.0 * em, first.origin.y, em, height),
            Rect::new(0.0, second.origin.y, 5.0 * em, height),
        ],
    );
    assert_eq!(
        caret_at(&mut engine, &frame, wrap, 59.0, 110.0),
        Some((wrap + 1, 6))
    );

    // Left of an RTL line is its end.
    let [text] = text_boxes(&mut engine, rtl + 1)[..] else {
        panic!("one text box");
    };
    assert!((text.max_x() - 300.0).abs() < 0.01);
    assert_rects(
        &text_rects(&mut engine, &frame, rtl + 1, [0, 1]),
        &[Rect::new(300.0 - 3.0 * em, text.origin.y, em, height)],
    );
    assert_eq!(
        caret_at(&mut engine, &frame, rtl, 10.0, 210.0),
        Some((rtl + 1, 3))
    );
    assert_eq!(
        caret_at(&mut engine, &frame, rtl, 300.0 - 0.6 * em, 210.0),
        Some((rtl + 1, 2))
    );
}

#[test]
fn maps_the_align_attribute_of_table_parts_to_text_align() {
    let mut fixture = Fixture::new(
        "body { margin: 0; font: 20px/30px monospace }
         table { border-spacing: 0 }
         td, th { width: 60px; padding: 0 }",
    );
    let table = fixture.element(BODY, "table", &[]);
    let body = fixture.element(table, "tbody", &[]);
    let row = fixture.element(body, "tr", &[]);
    let mut cells = Vec::new();
    let mut spans = Vec::new();
    for align in [
        "left",
        "CENTER",
        "right",
        "middle",
        "absmiddle",
        "justify",
        "bogus",
        "",
    ] {
        let attrs: &[(&str, &str)] = if align.is_empty() {
            &[]
        } else {
            &[("align", align)]
        };
        let cell = fixture.element(row, "td", attrs);
        let span = fixture.element(cell, "span", &[]);
        fixture.text(span, "ab");
        cells.push(cell);
        spans.push(span);
    }
    let centered_row = fixture.element(body, "tr", &[("align", "center")]);
    let inherited = fixture.element(centered_row, "td", &[]);
    let header = fixture.element(centered_row, "th", &[]);
    let left_header = fixture.element(centered_row, "th", &[("align", "left")]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), send).unwrap();
    let style = |engine: &mut StaticDocument<'_>, node| {
        let QueryValue::String(value) = engine
            .query(
                &input(),
                Query::ComputedStyle {
                    node: id(node),
                    pseudo: None,
                    property: "text-align",
                },
            )
            .unwrap()
        else {
            panic!("expected computed style");
        };
        value
    };
    let horizontal_space = |engine: &mut StaticDocument<'_>, index: usize| {
        let mut rect = |node| {
            let QueryValue::Rect(rect) = engine
                .query(&input(), Query::BoundingRect(id(node)))
                .unwrap()
            else {
                panic!("expected a rect");
            };
            rect
        };
        let text = rect(spans[index]);
        let cell = rect(cells[index]);
        (text.origin.x - cell.origin.x, cell.max_x() - text.max_x())
    };
    // What Chromium's getComputedStyle reports for the same markup.
    let expected = [
        "-webkit-left",
        "-webkit-center",
        "-webkit-right",
        "-webkit-center",
        "center",
        "justify",
        "start",
        "start",
    ];
    for (&cell, value) in cells.iter().zip(expected) {
        assert_eq!(style(&mut engine, cell), value, "cell {cell}");
    }
    assert_eq!(style(&mut engine, inherited), "-webkit-center");
    assert_eq!(style(&mut engine, header), "-webkit-center");
    assert_eq!(style(&mut engine, left_header), "-webkit-left");

    // Compare the space on both sides of the text. The platform's monospace
    // glyph widths determine how much space is available in each cell.
    let (left, right) = horizontal_space(&mut engine, 0);
    assert_eq!(left, 0.0);
    assert!(right > 0.0);
    let (left, right) = horizontal_space(&mut engine, 1);
    assert!(left > 0.0 && (left - right).abs() < 0.01);
    let (left, right) = horizontal_space(&mut engine, 2);
    assert!(left > 0.0 && right.abs() < 0.01);

    // Changing the attribute restyles the cell.
    let align: Vec<_> = "align".encode_utf16().collect();
    let right: Vec<_> = "right".encode_utf16().collect();
    engine
        .flush(DecodedBatch {
            records: &[
                record(Opcode::DefineAtom, 1000, 0, 2),
                record(Opcode::SetAttr, cells[0], 1000, 1),
            ],
            strings: &[&align, &right],
            staged_bytes: &[],
        })
        .unwrap();
    engine.update_layout(&input()).unwrap();
    assert_eq!(style(&mut engine, cells[0]), "-webkit-right");
    let (left, right) = horizontal_space(&mut engine, 0);
    assert!(left > 0.0 && right.abs() < 0.01);
}

#[test]
fn queries_authored_scrollbar_parts_under_standard_overrides() {
    let mut f = Fixture::new(
        "
        #port { overflow: auto; scrollbar-width: thin; scrollbar-color: red blue; --bar: 23px }
        #port::-webkit-scrollbar { width: var(--bar) }
        #port::-webkit-scrollbar-track { height: 12px }
        #port::-webkit-scrollbar-thumb { width: 8px }
        #port::-webkit-scrollbar-button { width: 13px }
        #port::-webkit-scrollbar-corner { width: 7px }
    ",
    );
    let port = f.element(BODY, "div", &[("id", "port")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut frame = input();
    for (part, property, value) in [
        (Pseudo::WebkitScrollbar, "width", "23px"),
        (Pseudo::WebkitScrollbarTrack, "height", "12px"),
        (Pseudo::WebkitScrollbarThumb, "width", "8px"),
        (Pseudo::WebkitScrollbarButton, "width", "13px"),
        (Pseudo::WebkitScrollbarCorner, "width", "7px"),
    ] {
        assert_eq!(
            engine
                .query(
                    &frame,
                    Query::ComputedStyle {
                        node: id(port),
                        pseudo: Some(part),
                        property
                    }
                )
                .unwrap(),
            QueryValue::String(value.into())
        );
    }
    let generation = engine.snapshot().0.generation;
    frame.media.scrollbars.jump_on_track_click = !frame.media.scrollbars.jump_on_track_click;
    engine.update_layout(&frame).unwrap();
    assert_ne!(generation, engine.snapshot().0.generation);
}

#[test]
fn blank_engines_resolve_local_resources_and_keep_identical_ids_independent() {
    use oxreact_types::pack::QuirksMode;
    let mut entry = Fixture::new("#entry { width: 999px }");
    entry.element(BODY, "div", &[("id", "entry")]);
    let pack = entry.pack_with_assets(&[
        ("/one/style.css", 3, b"div { width: 11px; height: 5px }"),
        ("/two/style.css", 3, b"div { width: 22px; height: 5px }"),
        (
            "/one/pic.svg",
            11,
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="7"/>"#,
        ),
    ]);
    let root = id(1);
    let (send, _updates) = resource_channel();
    let mut engines = ["one", "two"].map(|directory| {
        StaticDocument::blank(
            &pack,
            root,
            QuirksMode::Standards,
            format!("https://app.test/{directory}/page.html")
                .parse()
                .unwrap(),
            send.clone(),
        )
        .unwrap()
    });
    let frame = input();
    let selector = |engine: &mut StaticDocument, selector| {
        engine
            .query(
                &frame,
                Query::Selector {
                    scope: root,
                    selector,
                    mode: SelectMode::First,
                },
            )
            .unwrap()
    };

    let mut owners = Vec::new();
    for (engine, name) in engines.iter_mut().zip(["one", "two"]) {
        assert_eq!(selector(engine, "*"), QueryValue::Node(None));
        let mut tree = Fixture::new("");
        let link = tree.element(
            BODY,
            "link",
            &[("rel", "stylesheet"), ("href", "style.css")],
        );
        let target = tree.element(BODY, "div", &[("id", name)]);
        let image = tree.element(BODY, "img", &[("src", "pic.svg")]);
        super::apply(
            engine,
            &mut oxreact_journal::BatchDecoder::new(root).unwrap(),
            tree.journal,
        );
        engine.observe_resize(1, id(target), ResizeBox::ContentBox);
        engine.update_layout(&frame).unwrap();
        owners.push((id(link), id(target), id(image)));
    }
    assert_eq!(owners[0], owners[1]);
    let (link, target, image) = owners[0];
    for (i, engine) in engines.iter_mut().enumerate() {
        let (own, other, width, size) = if i == 0 {
            ("#one", "#two", 11., Some([4, 7]))
        } else {
            ("#two", "#one", 22., None)
        };
        assert_eq!(selector(engine, own), QueryValue::Node(Some(target)));
        assert_eq!(selector(engine, other), QueryValue::Node(None));
        assert_eq!(selector(engine, "#entry"), QueryValue::Node(None));
        let QueryValue::Strings(rules) = engine.query(&frame, Query::SheetRules(link)).unwrap()
        else {
            panic!("expected CSS rules");
        };
        assert!(rules[0].contains(&format!("{width}px")), "{rules:?}");
        let entries = engine.resize_entries(0).entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (
                entries[0].observer,
                entries[0].target,
                entries[0].content_box[0].inline_size
            ),
            (1, target, width)
        );
        let events = engine.take_image_events();
        assert_eq!(events.len(), 1);
        assert_eq!((events[0].target, events[0].natural_size), (image, size));
    }

    for (html, mode) in [
        ("<!doctype html><p>hello", QuirksMode::Standards),
        ("<p>hello", QuirksMode::Quirks),
    ] {
        let parsed = engines[0]
            .parse_html_document(&html.encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert_eq!(parsed.quirks_mode, mode);
        assert!(
            parsed.nodes.iter().any(
                |node| matches!(node, ParsedNode::Element { name, .. } if name.local == "html")
            )
        );
    }
}

#[test]
fn blank_engine_ignores_entry_stylesheet_metadata_for_a_reused_node_id() {
    use oxreact_assets::{Pack, ScriptKind};
    use oxreact_types::pack::QuirksMode;
    let file = std::fs::File::open(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/pack/basic.oxpak"),
    )
    .unwrap();
    let pack = Pack::open(&file).unwrap();
    let initial = pack.document().unwrap();
    let packed_link = initial
        .scripts()
        .find(|entry| entry.kind == ScriptKind::ExternalStylesheet)
        .unwrap();
    let (resources, _updates) = resource_channel();
    let mut child = StaticDocument::blank(
        &pack,
        id(1),
        QuirksMode::Standards,
        "https://app.test/child/page".parse().unwrap(),
        resources,
    )
    .unwrap();
    let mut tree = Fixture::new("");
    tree.next = packed_link.node.raw() - 1;
    let link = tree.element(
        BODY,
        "link",
        &[("rel", "stylesheet"), ("href", "missing.css")],
    );
    super::apply(
        &mut child,
        &mut oxreact_journal::BatchDecoder::new(id(1)).unwrap(),
        tree.journal,
    );
    assert_eq!(id(link), packed_link.node);
    assert_eq!(
        child.query(&input(), Query::SheetLoaded(id(link))).unwrap(),
        QueryValue::Bool(false)
    );
}

#[test]
fn document_selection_resolves_child_slots_utf16_and_visual_affinity() {
    use super::{Cascade, LayoutEngine, Url, screen};
    use oxreact_layout::Affinity;
    let mut fixture = Fixture::new(
        "body{margin:0;font:20px/28px monospace} #wrap{width:3ch;word-break:break-all}",
    );
    let wrap = fixture.element(BODY, "div", &[("id", "wrap")]);
    fixture.text(wrap, "abcdef");
    let first = id(fixture.next);
    fixture.next += 1;
    let comment = fixture.next;
    fixture
        .journal
        .record(Opcode::CreateNode, 0, comment, 8, "ignored")
        .unwrap();
    fixture
        .journal
        .record(Opcode::Insert, 0, BODY, comment, 0)
        .unwrap();
    let mark = fixture.element(BODY, "b", &[]);
    fixture.text(mark, "a😀  b");
    let marked = id(fixture.next);
    fixture.element(BODY, "br", &[]);
    let rtl = fixture.element(BODY, "span", &[("dir", "rtl")]);
    fixture.text(rtl, "אב");
    fixture.element(BODY, "img", &[("style", "width:20px;height:15px")]);
    let empty = fixture.element(BODY, "div", &[]);
    let media = screen(VIEWPORT.width, VIEWPORT.height, 1.0);
    let pack = fixture.pack();
    let (mut doc, _, mut cascade) = Cascade::from_pack(
        &pack,
        Url::parse("https://app.test/").unwrap(),
        media.clone(),
    )
    .unwrap();
    cascade.update(&mut doc, media).unwrap();
    let mut layout = LayoutEngine::default();
    layout.layout(&doc, &cascade, VIEWPORT);
    let spans = layout.selection_spans(&doc, (id(BODY), 6), (first, 1));
    assert_eq!(
        spans.iter().map(|s| s.text).collect::<Vec<_>>(),
        ["bcdef", "a😀 b", "\n", "אב", ""]
    );
    assert!(spans[0].rects().len() >= 2);
    assert!(spans.last().unwrap().rects()[0].size.width > 0.);
    let forward = layout.selection_spans(&doc, (id(BODY), 2), (marked, 3));
    assert_eq!(forward.len(), 1);
    assert_eq!(forward[0].text, "a😀");
    assert!(
        layout
            .selection_spans(&doc, (marked, 99), (first, 0))
            .is_empty()
    );
    assert!(
        layout
            .selection_spans(&doc, (id(empty), 0), (id(empty), 0))
            .is_empty()
    );
    assert!((1..6).any(|offset| {
        let (_, prev) = layout
            .inline_caret(&doc, (first, offset), Affinity::Upstream)
            .unwrap();
        let (_, next) = layout
            .inline_caret(&doc, (first, offset), Affinity::Downstream)
            .unwrap();
        prev.origin.y < next.origin.y
    }));
    assert_eq!(
        layout.inline_caret(&doc, (id(mark), 0), Affinity::Downstream),
        layout.inline_caret(&doc, (marked, 0), Affinity::Downstream)
    );
}

#[test]
fn document_selection_copies_selectable_spans_and_resolves_pointer_units() {
    use super::{Cascade, LayoutEngine, Url, screen};
    use oxreact_layout::SelectionUnit;
    let mut f = Fixture::new(".none{user-select:none}.text{user-select:text}.all{user-select:all}");
    let parent = f.element(BODY, "div", &[("class", "none")]);
    f.text(parent, "A");
    let a = id(f.next);
    let yes = f.element(parent, "span", &[("class", "text")]);
    f.text(yes, "B");
    let b = id(f.next);
    let no = f.element(parent, "span", &[]);
    f.text(no, "C");
    let c = id(f.next);
    let all = f.element(BODY, "p", &[("class", "all")]);
    f.text(all, "D");
    let d = id(f.next);
    let child = f.element(all, "i", &[]);
    f.text(child, "E");
    let e = id(f.next);
    let editable = f.element(BODY, "div", &[("class", "none"), ("contenteditable", "")]);
    f.text(editable, "editable");
    let edit_text = id(f.next);
    let pack = f.pack();
    let media = screen(VIEWPORT.width, VIEWPORT.height, 1.0);
    let (mut doc, _, mut cascade) = Cascade::from_pack(
        &pack,
        Url::parse("https://app.test/").unwrap(),
        media.clone(),
    )
    .unwrap();
    cascade.update(&mut doc, media).unwrap();
    let mut layout = LayoutEngine::default();
    layout.layout(&doc, &cascade, VIEWPORT);
    assert_eq!(layout.selection_text(&doc, (a, 0), (c, 1)), "B");
    assert_eq!(layout.selection_text(&doc, (e, 1), (a, 0)), "B\nDE");
    assert_eq!(
        layout.selection_text(&doc, (edit_text, 0), (edit_text, 8)),
        "editable"
    );
    let spans = layout.selection_spans(&doc, (a, 0), (c, 1));
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].node, b);
    assert_eq!(layout.selection_unit(&doc, id(no), (c, 0), None), None);
    assert_eq!(
        layout.selection_unit(&doc, id(yes), (b, 0), None),
        Some(SelectionUnit {
            start: (b, 0),
            end: (b, 0)
        })
    );
    assert_eq!(
        layout.selection_unit(&doc, id(child), (e, 1), None),
        Some(SelectionUnit {
            start: (d, 0),
            end: (e, 1)
        })
    );
    let drag = layout
        .selection_unit(&doc, id(no), (c, 1), Some((b, 0)))
        .unwrap();
    assert_eq!(layout.selection_text(&doc, (b, 0), drag.end), "B");
    assert_eq!(layout.selection_text(&doc, (b, 1), (b, 0)), "B");
}

/// The expected strings are what the pinned Chromium's `Selection.toString()`
/// returns for the same markup.
#[test]
fn selection_text_breaks_lines_where_chromium_does() {
    use super::{Cascade, LayoutEngine, Url, screen};
    let mut f = Fixture::new("td{padding:0}.out{position:absolute}.gone{display:none}");
    let root = f.element(BODY, "div", &[]);
    let start = id(root);
    f.text(root, "  alpha \n  <  ");
    f.element(root, "br", &[]);
    f.element(root, "br", &[]);
    // An out-of-flow box breaks no line of its own.
    f.text(root, "in");
    let inline = f.element(root, "span", &[("class", "out")]);
    f.text(inline, "out");
    let gone = f.element(root, "span", &[("class", "gone")]);
    f.text(gone, "gone");
    let paragraph = f.element(root, "p", &[]);
    f.text(paragraph, "p");
    let empty = f.element(root, "div", &[]);
    f.element(empty, "br", &[]);
    let table = f.element(root, "table", &[]);
    let body = f.element(table, "tbody", &[]);
    for cells in [["a", "b"], ["c", ""]] {
        let row = f.element(body, "tr", &[]);
        for cell in cells {
            let td = f.element(row, "td", &[]);
            if !cell.is_empty() {
                f.text(td, cell);
            }
        }
    }
    let last = f.element(root, "div", &[]);
    f.text(last, "z");
    f.element(last, "br", &[]);
    let after = f.element(BODY, "div", &[]);
    f.text(after, "after");
    let pack = f.pack();
    let media = screen(VIEWPORT.width, VIEWPORT.height, 1.0);
    let (mut doc, _, mut cascade) = Cascade::from_pack(
        &pack,
        Url::parse("https://app.test/").unwrap(),
        media.clone(),
    )
    .unwrap();
    cascade.update(&mut doc, media).unwrap();
    let mut layout = LayoutEngine::default();
    layout.layout(&doc, &cascade, VIEWPORT);
    let children = |node| doc.children(node).unwrap().len() as u32;
    let all = "alpha <\n\ninout\np\n\n\na\tb\nc\t\nz";
    assert_eq!(
        layout.selection_text(&doc, (start, 0), (start, children(start))),
        all
    );
    // Only a range that goes on takes the break after its last block.
    assert_eq!(
        layout.selection_text(&doc, (start, 0), (id(BODY), 1)),
        format!("{all}\n")
    );
    assert_eq!(
        layout.selection_text(&doc, (id(last), 0), (id(last), 2)),
        "z"
    );
}

#[test]
fn journal_selection_paints_partial_runs_and_inherits_highlight_channels() {
    use super::{FragmentContent, PaintColor};
    let mut f = Fixture::new(
        "body{margin:0;font:20px/30px monospace;color:purple} div::selection{background:lime;color:red} b::selection{color:blue}",
    );
    let outer = f.element(BODY, "div", &[]);
    f.text(outer, "first");
    let a = f.next;
    let inner = f.element(outer, "b", &[]);
    f.text(inner, "second");
    let b = f.next;
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut doc =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let frame = input();
    doc.update_layout(&frame).unwrap();
    let original = doc.snapshot().0.generation;
    let project = record(Opcode::DocumentSelection, b, a, 0);
    doc.flush(DecodedBatch {
        records: &[project],
        strings: &[&[3, 0, 2, 0, 0, 0]],
        staged_bytes: &[],
    })
    .unwrap();
    doc.update_layout(&frame).unwrap();
    let tree = doc.snapshot().0;
    assert_ne!(tree.generation, original);
    let lime = PaintColor::srgb(0., 1., 0., 1.);
    for (node, ink) in [
        (a, PaintColor::srgb(1., 0., 0., 1.)),
        (b, PaintColor::srgb(0., 0., 1., 1.)),
    ] {
        let owned = || tree.nodes.values().filter(|f| f.owner == id(node));
        assert!(
            owned().any(|f| matches!(&f.content, FragmentContent::EditingRect(c) if *c == lime))
        );
        assert!(
            owned().any(|f| matches!(f.content, FragmentContent::Text(_))
                && f.style.art.color == ink
                && f.style.properties.clip.is_some())
        );
        assert!(
            owned()
                .any(|f| matches!(f.content, FragmentContent::Text(_)) && f.style.art.color != ink)
        );
    }
    flush(
        &mut doc,
        &[record(Opcode::DocumentSelection, 0, 0, u32::MAX)],
    );
    doc.update_layout(&frame).unwrap();
    assert!(
        !doc.snapshot()
            .0
            .nodes
            .values()
            .any(|f| f.style.properties.clip.is_some())
    );
}

#[test]
fn editing_host_caret_and_candidate_share_empty_and_wrapped_geometry() {
    use oxreact_types::fragment::{FragmentContent, ImeArea, PaintColor};
    use oxreact_types::journal::DocumentSelection;
    let mut f = Fixture::new(
        "body{margin:0} div{font:20px/32px monospace;color:blue;caret-color:currentColor} #empty{width:100px;min-height:32px;border:2px solid;padding:4px;text-align:right;transform:translateX(20px)} #wrap{width:2.5ch;word-break:break-all}",
    );
    let empty = f.element(BODY, "div", &[("contenteditable", ""), ("id", "empty")]);
    let wrap = f.element(BODY, "div", &[("contenteditable", ""), ("id", "wrap")]);
    f.text(wrap, "abcdef");
    let text = f.next;
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let frame = input();
    let position = |engine: &mut StaticDocument<'_>, host, node, offset: u16, upstream| {
        let mut set = record(Opcode::DocumentSelection, node, node, 0);
        set.flags = DocumentSelection::CARET
            | if upstream {
                DocumentSelection::UPSTREAM
            } else {
                0
            };
        engine
            .flush(DecodedBatch {
                records: &[record(Opcode::Focus, host, FOCUS_PREVENT_SCROLL, 0), set],
                strings: &[&[offset, 0, offset, 0, host as u16, 0]],
                staged_bytes: &[],
            })
            .unwrap();
        engine.update_layout(&frame).unwrap();
        let Some(ImeArea::EditingHost(area)) = engine.snapshot().0.ime_area else {
            panic!("missing editing host candidate")
        };
        assert_eq!(
            engine
                .query(&frame, Query::CaretRect(id(node), offset.into()))
                .unwrap(),
            QueryValue::Rect(area)
        );
        area
    };
    let rect = position(&mut engine, empty, empty, 0, false);
    assert_eq!(rect.origin.x, 125.);
    assert_eq!(rect.size.width, 1.);
    assert!(rect.origin.y >= 6. && rect.size.height > 0.);
    let blue = PaintColor::srgb(0., 0., 1., 1.);
    let painted = engine
        .snapshot()
        .0
        .nodes
        .values()
        .find(|f| matches!(&f.content,FragmentContent::EditingRect(c) if *c == blue))
        .unwrap();
    let insertion = engine.snapshot().0.caret.unwrap();
    assert_eq!(insertion.fragment, painted.id);
    assert_eq!(insertion.focus, (id(empty), 0));
    assert_eq!(painted.border_box.origin.x + 20., rect.origin.x);
    assert_eq!(painted.border_box.size, rect.size);
    assert!((1..6).any(|offset| {
        let up = position(&mut engine, wrap, text, offset, true);
        let down = position(&mut engine, wrap, text, offset, false);
        up.origin.y < down.origin.y
    }));
    let before = engine.snapshot().0.caret.unwrap();
    let replacement = "ghijkl".encode_utf16().collect::<Vec<_>>();
    engine
        .flush(DecodedBatch {
            records: &[record(Opcode::SetText, text, 0, 0)],
            strings: &[&replacement],
            staged_bytes: &[],
        })
        .unwrap();
    engine.update_layout(&frame).unwrap();
    let edited = engine.snapshot().0.caret.unwrap();
    assert_eq!(edited.focus, before.focus);
    assert_ne!(edited.edit_revision, before.edit_revision);
    flush(
        &mut engine,
        &[record(
            Opcode::Focus,
            wrap,
            oxreact_types::journal::FOCUS_BLUR,
            0,
        )],
    );
    engine.update_layout(&frame).unwrap();
    assert_eq!(engine.snapshot().0.ime_area, None);
    assert!(engine.snapshot().0.caret.is_none());
}

#[test]
fn reveal_committed_host_caret_walks_scrollports_once() {
    use oxreact_types::fragment::ImeArea;
    let mut f = Fixture::new(
        "body{margin:0} #outer{width:160px;height:100px;overflow:auto} #pad{height:160px} #inner{width:100px;height:48px;overflow:auto;transform:translateX(4px)} #host{width:320px;white-space:pre;font:16px/20px monospace}",
    );
    let outer = f.element(BODY, "div", &[("id", "outer")]);
    f.element(outer, "div", &[("id", "pad")]);
    let inner = f.element(outer, "div", &[("id", "inner")]);
    let host = f.element(inner, "div", &[("id", "host"), ("contenteditable", "")]);
    let value = "a\nb\nc\nlong line with the caret at the far end";
    f.text(host, value);
    let node = f.next;
    let end = value.len() as u16;
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut doc =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let mut set = record(Opcode::DocumentSelection, node, node, 0);
    set.flags = oxreact_types::journal::DocumentSelection::CARET;
    doc.flush(DecodedBatch {
        records: &[record(Opcode::Focus, host, FOCUS_PREVENT_SCROLL, 0), set],
        strings: &[&[end, 0, end, 0, host as u16, 0]],
        staged_bytes: &[],
    })
    .unwrap();
    let frame = super::scrollbar_tests::input(oxreact_types::engine::ScrollbarTheme::Fluent);
    doc.update_layout(&frame).unwrap();
    let offset = |doc: &StaticDocument<'_>, owner| {
        super::find(doc.snapshot().0, owner).scroll.unwrap().offset
    };
    assert_eq!(offset(&doc, outer), Point::default());
    let reveal = |offset| Query::RevealCaret {
        host: id(host),
        focus: (id(node), offset),
    };
    assert_eq!(
        doc.query(&frame, reveal(0)).unwrap(),
        QueryValue::Bool(false)
    );
    assert_eq!(
        doc.query(&frame, reveal(end.into())).unwrap(),
        QueryValue::Bool(true)
    );
    assert!(offset(&doc, inner).x > 0. && offset(&doc, inner).y > 0. && offset(&doc, outer).y > 0.);
    let Some(ImeArea::EditingHost(caret)) = doc.snapshot().0.ime_area else {
        panic!("missing candidate")
    };
    assert!(caret.max_y() <= 100.01 && caret.origin.y >= 0.);
    assert_eq!(
        doc.query(&frame, reveal(end.into())).unwrap(),
        QueryValue::Bool(false)
    );
    flush(&mut doc, &[record(Opcode::ScrollTo, outer, 0, 0)]);
    doc.update_layout(&frame).unwrap();
    assert_eq!(offset(&doc, outer), Point::default());
}

#[test]
fn caret_move_uses_platform_word_breaks_and_graphemes_across_marks() {
    use oxreact_layout::EditingPlatform;
    use oxreact_types::engine::{
        Affinity, CaretAlter, CaretDirection as D, CaretGranularity as G, CaretMove, CaretPosition,
    };
    let mut f = Fixture::new("body{white-space:pre-wrap}");
    let host = f.element(BODY, "div", &[("contenteditable", "true")]);
    f.text(host, "one  two, three");
    let words = f.next;
    let wrap = f.element(host, "div", &[]);
    f.text(wrap, "a");
    let a = f.next;
    let mark = f.element(wrap, "b", &[]);
    f.text(mark, "\u{301}👩‍🚀🇬🇷");
    let b = f.next;
    let island = f.element(wrap, "span", &[("contenteditable", "false")]);
    f.text(island, "x");
    f.text(wrap, "z");
    let z = f.next;
    let pack = f.pack();
    let position = |n, offset| CaretPosition {
        node: id(n),
        offset,
        affinity: Affinity::Downstream,
    };
    for (platform, expected) in [
        (EditingPlatform::Mac, vec![3, 8, 9, 15]),
        (EditingPlatform::Unix, vec![3, 8, 9, 15]),
        (EditingPlatform::Windows, vec![5, 8, 10, 15]),
    ] {
        let (tx, _rx) = resource_channel();
        let mut engine = StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx)
            .unwrap()
            .with_editing_platform(platform);
        let frame = input();
        let mut step = |anchor, from, dir, gran| {
            let q = CaretMove {
                anchor,
                from,
                scope: Some(id(host)),
                alter: CaretAlter::Move,
                direction: dir,
                granularity: gran,
                x_hint: None,
            };
            let QueryValue::CaretMove(Some(v)) = engine.query(&frame, Query::CaretMove(q)).unwrap()
            else {
                panic!("missing {q:?}")
            };
            v.focus
        };
        let mut p = position(words, 0);
        for offset in expected {
            p = step(p, p, D::Forward, G::Word);
            assert_eq!((p.node, p.offset), (id(words), offset));
        }
        for offset in [10, 8, 5, 0] {
            p = step(p, p, D::Backward, G::Word);
            assert_eq!((p.node, p.offset), (id(words), offset));
        }
        let mut p = position(a, 0);
        for (n, off) in [(b, 1), (b, 6), (b, 10), (z, 0), (z, 1)] {
            p = step(p, p, D::Forward, G::Character);
            assert_eq!((p.node, p.offset), (id(n), off));
        }
        let p = step(position(b, 6), position(b, 1), D::Forward, G::Character);
        assert_eq!((p.node, p.offset), (id(b), 6));
    }
}

#[test]
fn macos_extensions_grow_to_boundaries_and_stop_at_the_anchor() {
    use oxreact_layout::EditingPlatform;
    use oxreact_types::engine::{
        Affinity, CaretAlter, CaretDirection as D, CaretGranularity as G, CaretMove, CaretPosition,
    };
    let mut f = Fixture::new("body{margin:0;font:20px/25px monospace} div{width:30ch}");
    let host = f.element(BODY, "div", &[("contenteditable", "")]);
    f.text(host, "alpha bravo charlie delta echo foxtrot");
    let t = f.next;
    let pack = f.pack();
    let at = |offset| CaretPosition {
        node: id(t),
        offset,
        affinity: Affinity::Downstream,
    };
    // (anchor, focus), direction, granularity, then Chromium's result per platform.
    let cases = [
        ((2, 9), D::Backward, G::LineBoundary, (0, 9), (2, 0)),
        ((9, 2), D::Forward, G::LineBoundary, (31, 2), (9, 31)),
        ((9, 2), D::Backward, G::LineBoundary, (9, 0), (9, 0)),
        ((2, 9), D::Backward, G::DocumentBoundary, (0, 9), (2, 0)),
        ((2, 9), D::Backward, G::SentenceBoundary, (2, 0), (2, 0)),
        ((8, 12), D::Backward, G::Word, (8, 8), (8, 6)),
        ((8, 5), D::Forward, G::Word, (8, 8), (8, 6)),
        ((8, 14), D::Backward, G::Line, (8, 8), (8, 0)),
        ((8, 8), D::Backward, G::Word, (8, 6), (8, 6)),
    ];
    for platform in [EditingPlatform::Mac, EditingPlatform::Windows] {
        let (tx, _rx) = resource_channel();
        let mut engine = StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx)
            .unwrap()
            .with_editing_platform(platform);
        for ((anchor, focus), direction, granularity, mac, other) in cases {
            let q = CaretMove {
                anchor: at(anchor),
                from: at(focus),
                scope: Some(id(host)),
                alter: CaretAlter::Extend,
                direction,
                granularity,
                x_hint: None,
            };
            let QueryValue::CaretMove(Some(moved)) =
                engine.query(&input(), Query::CaretMove(q)).unwrap()
            else {
                panic!("missing {q:?}")
            };
            let anchor = moved.canonical_anchor.map_or(anchor, |p| p.offset);
            let expected = if platform == EditingPlatform::Mac {
                mac
            } else {
                other
            };
            assert_eq!((anchor, moved.focus.offset), expected, "{platform:?} {q:?}");
        }
    }
}

#[test]
fn caret_move_keeps_preferred_x_across_short_and_empty_lines() {
    use oxreact_types::engine::{
        Affinity, CaretAlter, CaretDirection as D, CaretGranularity as G, CaretMove, CaretPosition,
    };
    let mut f = Fixture::new(
        "body{margin:0;font:20px/26px monospace} .short{margin-left:1ch} .empty{height:26px}",
    );
    let host = f.element(BODY, "section", &[("contenteditable", "")]);
    let para = f.element(host, "div", &[]);
    f.text(para, "abcdefghij");
    let a = f.next;
    let para = f.element(host, "div", &[("class", "short")]);
    f.text(para, "xy");
    let b = f.next;
    let e = f.element(host, "div", &[("class", "empty")]);
    let para = f.element(host, "div", &[]);
    f.text(para, "First.  Next one! End.");
    let c = f.next;
    let pack = f.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut step = |from: CaretPosition, dir, gran, x_hint| {
        let q = CaretMove {
            anchor: from,
            from,
            scope: Some(id(host)),
            alter: CaretAlter::Extend,
            direction: dir,
            granularity: gran,
            x_hint,
        };
        let QueryValue::CaretMove(Some(v)) = engine.query(&input(), Query::CaretMove(q)).unwrap()
        else {
            panic!("missing {q:?}")
        };
        v
    };
    let pos = |n, offset| CaretPosition {
        node: id(n),
        offset,
        affinity: Affinity::Downstream,
    };
    let mut r = step(pos(a, 7), D::Down, G::Line, None);
    assert_eq!((r.focus.node, r.focus.offset), (id(b), 2));
    let hint = r.x_hint.unwrap();
    assert!(hint > 0.);
    for (dir, n, offset) in [
        (D::Down, e, 0),
        (D::Down, c, 7),
        (D::Up, e, 0),
        (D::Up, b, 2),
        (D::Up, a, 7),
    ] {
        r = step(r.focus, dir, G::Line, r.x_hint);
        assert_eq!((r.focus.node, r.focus.offset), (id(n), offset));
        assert_eq!(r.x_hint, Some(hint));
    }
    let start = step(pos(c, 3), D::Backward, G::DocumentBoundary, None);
    assert_eq!(
        (start.focus.node, start.focus.offset, start.x_hint),
        (id(a), 0, None)
    );
    let end = step(pos(c, 3), D::Forward, G::SentenceBoundary, None);
    // Normal white-space collapses the pair after the full stop.
    assert_eq!((end.focus.node, end.focus.offset), (id(c), 7));
    let end = step(pos(c, 3), D::Forward, G::ParagraphBoundary, None);
    assert_eq!((end.focus.node, end.focus.offset), (id(c), 22));
}

#[test]
fn pointer_selection_resolves_words_click_halves_and_wrapped_paragraphs() {
    use oxreact_types::engine::{Affinity, PointerUnit as Unit};
    let mut f = Fixture::new(
        "body {margin:0;font:16px/24px monospace} section {transform:translate(9px,13px);width:9ch;white-space:pre-wrap}",
    );
    let host = f.element(BODY, "section", &[("contenteditable", "true")]);
    let first = f.element(host, "div", &[]);
    f.text(first, "one  two, three");
    let t = f.next;
    let last = f.element(host, "div", &[]);
    f.text(last, "next");
    let overlay = f.element(BODY, "div", &[("style", "position:fixed;inset:0")]);
    f.text(BODY, "unrelated text after the overlay");
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let frame = input();
    let mut hit = |offset, fraction, unit| {
        let bounds = text_rects(&mut engine, &frame, t, [offset, offset + 1])[0];
        let p = Point {
            x: bounds.origin.x + bounds.size.width * fraction,
            y: bounds.origin.y + bounds.size.height / 2.,
        };
        let QueryValue::HitSelection(Some(hit)) = engine
            .query(
                &frame,
                Query::SelectionAtHit {
                    hit: id(first),
                    point: p,
                    unit,
                    anchor: None,
                },
            )
            .unwrap()
        else {
            panic!("no selection at {p:?}");
        };
        hit
    };
    for (offset, fraction, unit, lo, hi) in [
        (1, 0.1, Unit::Character, 1, 1),
        (1, 0.9, Unit::Character, 2, 2),
        (2, 0.9, Unit::Word, 3, 5),
        (3, 0.1, Unit::Word, 3, 5),
        (5, 0.1, Unit::Word, 5, 8),
        (8, 0.1, Unit::Word, 8, 9),
        (12, 0.1, Unit::Word, 10, 15),
    ] {
        let h = hit(offset, fraction, unit);
        assert_eq!(
            (h.start.node, h.start.offset, h.end.node, h.end.offset),
            (id(t), lo, id(t), hi),
            "{offset} {fraction}"
        );
    }
    let paragraph = hit(12, 0.5, Unit::Paragraph);
    assert_eq!((paragraph.start.node, paragraph.start.offset), (id(t), 0));
    assert_eq!(
        (
            paragraph.end.node,
            paragraph.end.offset,
            paragraph.end.affinity
        ),
        (id(last), 0, Affinity::Downstream)
    );
    for unit in [Unit::Word, Unit::Paragraph] {
        let selection = engine
            .query(
                &frame,
                Query::SelectionAtHit {
                    hit: id(overlay),
                    point: Point { x: 10., y: 10. },
                    unit,
                    anchor: None,
                },
            )
            .unwrap();
        assert_eq!(selection, QueryValue::HitSelection(None));
    }
}

#[test]
fn pointer_affinity_distinguishes_the_two_sides_of_a_soft_wrap() {
    use oxreact_types::engine::{Affinity, PointerUnit};
    let mut f = Fixture::new(
        "body{margin:0;font:20px/25px monospace} #wrap{width:4ch;word-break:break-all}",
    );
    let host = f.element(BODY, "div", &[("id", "wrap"), ("contenteditable", "true")]);
    f.text(host, "abcdefgh");
    let t = f.next;
    let second_host = f.element(BODY, "div", &[("contenteditable", "true")]);
    f.text(second_host, "separate host");
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let frame = input();
    let lines = text_rects(&mut engine, &frame, t, [0, 8]);
    assert!(lines.len() >= 2);
    let wrap = (1..8)
        .find(|&offset| {
            text_rects(&mut engine, &frame, t, [offset, offset + 1])[0]
                .origin
                .y
                > lines[0].origin.y
        })
        .unwrap();
    let mut select = |x, y, unit| {
        let QueryValue::HitSelection(Some(h)) = engine
            .query(
                &frame,
                Query::SelectionAtHit {
                    hit: id(host),
                    point: Point { x, y },
                    unit,
                    anchor: None,
                },
            )
            .unwrap()
        else {
            panic!("missing hit");
        };
        h
    };
    let before = select(
        lines[0].max_x() - 0.1,
        lines[0].origin.y + 3.,
        PointerUnit::Character,
    );
    let after = select(
        lines[1].origin.x + 0.1,
        lines[1].origin.y + 3.,
        PointerUnit::Character,
    );
    assert_eq!(
        (before.end.offset, before.end.affinity),
        (wrap, Affinity::Upstream)
    );
    assert_eq!(
        (after.start.offset, after.start.affinity),
        (wrap, Affinity::Downstream)
    );
    let triple = select(
        lines[0].origin.x + 1.,
        lines[0].origin.y + 3.,
        PointerUnit::Paragraph,
    );
    assert_eq!(
        (
            triple.start.node,
            triple.start.offset,
            triple.end.node,
            triple.end.offset
        ),
        (id(t), 0, id(t), 8)
    );
}

#[test]
fn backward_movement_across_a_br_after_lf_stays_before_the_br() {
    use oxreact_types::engine::{
        Affinity, CaretAlter, CaretDirection, CaretGranularity, CaretMove, CaretPosition,
    };
    let mut f = Fixture::new("");
    let pre = f.element(BODY, "pre", &[]);
    f.text(pre, "foo\n");
    f.element(pre, "br", &[]);
    f.text(pre, "\nbar\n");
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let start = CaretPosition {
        node: id(pre),
        offset: 2,
        affinity: Affinity::Downstream,
    };
    let QueryValue::CaretMove(Some(moved)) = engine
        .query(
            &input(),
            Query::CaretMove(CaretMove {
                anchor: start,
                from: start,
                scope: None,
                alter: CaretAlter::Move,
                direction: CaretDirection::Backward,
                granularity: CaretGranularity::Character,
                x_hint: None,
            }),
        )
        .unwrap()
    else {
        panic!("missing caret");
    };
    assert_eq!((moved.focus.node, moved.focus.offset), (id(pre), 1));
}

#[test]
fn line_end_passes_a_soft_wraps_space_but_stops_before_a_break_or_the_blocks_end() {
    use oxreact_types::engine::{
        Affinity, CaretAlter, CaretDirection as D, CaretGranularity as G, CaretMove, CaretPosition,
    };
    let mut f = Fixture::new("body{margin:0;font:20px/25px monospace} div{width:10ch}");
    let wrapped = f.element(BODY, "div", &[("contenteditable", "")]);
    f.text(wrapped, "one two three four");
    let wrap = f.next;
    let broken = f.element(BODY, "div", &[("contenteditable", "")]);
    f.text(broken, "one two ");
    let before_br = f.next;
    f.element(broken, "br", &[]);
    f.text(broken, "three");
    let ending = f.element(BODY, "div", &[("contenteditable", "")]);
    f.text(ending, "one two ");
    let end = f.next;
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let mut step = |host, from: CaretPosition, direction, granularity| {
        let QueryValue::CaretMove(Some(moved)) = engine
            .query(
                &input(),
                Query::CaretMove(CaretMove {
                    anchor: from,
                    from,
                    scope: Some(id(host)),
                    alter: CaretAlter::Move,
                    direction,
                    granularity,
                    x_hint: None,
                }),
            )
            .unwrap()
        else {
            panic!("missing caret");
        };
        moved.focus
    };
    let at = |node, offset| CaretPosition {
        node: id(node),
        offset,
        affinity: Affinity::Downstream,
    };
    // Chromium's End lands after "one two " on the first line, and Home and
    // a further End stay on that line.
    let line_end = step(wrapped, at(wrap, 1), D::Forward, G::LineBoundary);
    assert_eq!(
        (line_end.node, line_end.offset, line_end.affinity),
        (id(wrap), 8, Affinity::Upstream)
    );
    assert_eq!(
        step(wrapped, line_end, D::Forward, G::LineBoundary),
        line_end
    );
    assert_eq!(
        step(wrapped, line_end, D::Backward, G::LineBoundary).offset,
        0
    );
    let next = step(wrapped, line_end, D::Forward, G::Character);
    assert_eq!(next.offset, 9);
    assert_eq!(step(wrapped, next, D::Forward, G::LineBoundary).offset, 18);
    // Right from "two|" passes the collapsed space to the next line's start.
    let wrapped_to = step(wrapped, at(wrap, 7), D::Forward, G::Character);
    assert_eq!(
        (wrapped_to.offset, wrapped_to.affinity),
        (8, Affinity::Downstream)
    );
    assert_eq!(
        step(wrapped, wrapped_to, D::Backward, G::LineBoundary).offset,
        8
    );
    // A collapsed space before a break or at the block's end is not passed.
    for (host, text, from) in [
        (broken, before_br, 1),
        (ending, end, 1),
        (broken, before_br, 8),
    ] {
        let moved = step(host, at(text, from), D::Forward, G::LineBoundary);
        assert_eq!((moved.node, moved.offset), (id(text), 7));
    }
}

#[test]
fn extending_at_inline_text_joins_returns_the_anchor_on_the_selected_side() {
    use oxreact_types::engine::{
        Affinity, CaretAlter, CaretDirection as D, CaretGranularity, CaretMove, CaretPosition,
    };
    let mut f = Fixture::new("");
    let host = f.element(BODY, "div", &[("contenteditable", "")]);
    f.text(host, "one ");
    let prefix = f.next;
    let bold = f.element(host, "b", &[]);
    f.text(bold, "two");
    let a = f.next;
    f.text(host, " next");
    let b = f.next;
    let pack = f.pack();
    let (mut engine, _updates) = text_engine(&pack);
    let pos = |node, offset, affinity| CaretPosition {
        node: id(node),
        offset,
        affinity,
    };
    let left = pos(a, 3, Affinity::Upstream);
    let right = pos(b, 0, Affinity::Downstream);
    let mut extend = |anchor, from, direction| {
        let QueryValue::CaretMove(Some(movement)) = engine
            .query(
                &input(),
                Query::CaretMove(CaretMove {
                    anchor,
                    from,
                    direction,
                    scope: Some(id(host)),
                    alter: CaretAlter::Extend,
                    granularity: CaretGranularity::Character,
                    x_hint: None,
                }),
            )
            .unwrap()
        else {
            panic!("missing movement")
        };
        movement
    };
    let fwd = extend(left, left, D::Forward);
    assert_eq!(fwd.canonical_anchor, Some(right));
    assert_eq!((fwd.focus.node, fwd.focus.offset), (id(b), 1));
    let collapsed = extend(right, fwd.focus, D::Backward);
    assert_eq!(collapsed.canonical_anchor, Some(left));
    assert_eq!(collapsed.focus, left);
    let back = extend(right, right, D::Backward);
    assert_eq!(back.canonical_anchor, Some(left));
    assert_eq!((back.focus.node, back.focus.offset), (id(a), 2));
    assert_eq!(extend(right, right, D::Forward).canonical_anchor, None);
    let word = engine
        .query(
            &input(),
            Query::CaretMove(CaretMove {
                anchor: left,
                from: back.focus,
                direction: D::Backward,
                scope: Some(id(host)),
                alter: CaretAlter::Move,
                granularity: CaretGranularity::Word,
                x_hint: None,
            }),
        )
        .unwrap();
    let QueryValue::CaretMove(Some(word)) = word else {
        panic!("missing word boundary")
    };
    assert_eq!(word.focus, pos(prefix, 4, Affinity::Upstream));
}

#[test]
fn only_windows_keeps_the_horizontal_position_past_the_first_and_last_lines() {
    use oxreact_layout::EditingPlatform;
    let mut f = Fixture::new("body{margin:0;font:20px/20px Ahem} div{margin:40px 0 0 40px}");
    let host = f.element(BODY, "div", &[("contenteditable", "")]);
    f.text(host, "abcdef");
    let first = f.next;
    f.element(host, "br", &[]);
    f.text(host, "ghijkl");
    let second = f.next;
    let pack = f.pack();
    // Above and below the lines, then left of the second and right of the first.
    let (x, lines) = (70.0, [50.0, 70.0]);
    let points = [(x, 10.0), (x, 120.0), (10.0, lines[1]), (300.0, lines[0])];
    let beside = [(second, 0), (first, 6)];
    for platform in [
        EditingPlatform::Mac,
        EditingPlatform::Unix,
        EditingPlatform::Windows,
    ] {
        let (tx, _rx) = resource_channel();
        let mut engine = StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx)
            .unwrap()
            .with_editing_platform(platform);
        let frame = input();
        let past = if platform == EditingPlatform::Windows {
            let inside = lines.map(|y| caret_at(&mut engine, &frame, host, x, y).unwrap());
            assert!(inside[0].0 == first && (1..6).contains(&inside[0].1));
            assert!(inside[1].0 == second && (1..6).contains(&inside[1].1));
            inside
        } else {
            [(first, 0), (second, 6)]
        };
        for ((x, y), expected) in points.into_iter().zip(past.into_iter().chain(beside)) {
            assert_eq!(
                caret_at(&mut engine, &frame, host, x, y),
                Some(expected),
                "{platform:?} at {x},{y}"
            );
        }
    }
}

#[test]
fn caret_move_ends_a_paragraph_at_line_breaks() {
    use oxreact_types::engine::{
        Affinity, CaretAlter, CaretDirection as D, CaretGranularity as G, CaretMove, CaretPosition,
    };
    let mut f = Fixture::new("body{margin:0;font:20px/26px monospace} pre{margin:0}");
    let host = f.element(BODY, "section", &[("contenteditable", "")]);
    f.text(host, "abc");
    let a = f.next;
    f.element(host, "br", &[]);
    f.text(host, "defgh");
    let b = f.next;
    f.element(host, "br", &[]);
    f.element(host, "br", &[]);
    f.text(host, "ij");
    let pre = f.element(host, "pre", &[]);
    f.text(pre, "kl\nmn");
    let c = f.next;
    let pack = f.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    for (node, offset, start, end) in [
        (a, 1, 0, 3),
        (a, 0, 0, 3),
        (a, 3, 0, 3),
        (b, 2, 0, 5),
        (b, 0, 0, 5),
        (b, 5, 0, 5),
        (c, 4, 3, 5),
        (c, 3, 3, 5),
        (c, 2, 0, 2),
    ] {
        let from = CaretPosition {
            node: id(node),
            offset,
            affinity: Affinity::Downstream,
        };
        for (direction, expected) in [(D::Backward, start), (D::Forward, end)] {
            let query = CaretMove {
                anchor: from,
                from,
                scope: Some(id(host)),
                alter: CaretAlter::Move,
                direction,
                granularity: G::ParagraphBoundary,
                x_hint: None,
            };
            let QueryValue::CaretMove(Some(moved)) =
                engine.query(&input(), Query::CaretMove(query)).unwrap()
            else {
                panic!("missing {query:?}")
            };
            assert_eq!(
                (moved.focus.node, moved.focus.offset),
                (id(node), expected),
                "{offset} {direction:?}"
            );
        }
    }
}

#[test]
fn inherited_style_reads_leave_dirty_geometry_for_the_first_used_value() {
    let mut f = Fixture::new("div { width: 300px } section { width:50%; color:var(--ink, red) }");
    let parent = f.element(BODY, "div", &[]);
    let child = f.element(parent, "section", &[]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut doc =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let frame = input();
    doc.update_layout(&frame).unwrap();
    let generation = doc.snapshot().0.generation;
    let values = ["--ink", "blue", "width", "400px"].map(|s| s.encode_utf16().collect::<Vec<_>>());
    doc.flush(DecodedBatch {
        records: &[
            record(Opcode::DefineAtom, 1000, 0, 3),
            record(Opcode::DefineAtom, 1001, 2, 3),
            record(Opcode::SetStyle, parent, 1000, 1),
            record(Opcode::SetStyle, parent, 1001, 3),
        ],
        strings: &values.each_ref().map(Vec::as_slice),
        staged_bytes: &[],
    })
    .unwrap();
    let read = |doc: &mut StaticDocument<'_>, property| {
        doc.query(
            &frame,
            Query::ComputedStyle {
                node: id(child),
                pseudo: None,
                property,
            },
        )
        .unwrap()
    };
    assert_eq!(read(&mut doc, "--ink"), QueryValue::String("blue".into()));
    assert_eq!(
        read(&mut doc, "color"),
        QueryValue::String("rgb(0, 0, 255)".into())
    );
    assert_eq!(generation, doc.snapshot().0.generation);
    assert_eq!(
        read(&mut doc, "inline-size"),
        QueryValue::String("200px".into())
    );
    assert_ne!(generation, doc.snapshot().0.generation);
}
