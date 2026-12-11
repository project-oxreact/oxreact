// SPDX-License-Identifier: MIT
use super::{BODY, Fixture, find};
use oxreact_layout::StaticDocument;
use oxreact_types::{
    Rect,
    engine::{DocumentEngine, FrameInput, ScrollbarTheme},
    render::{FrameTick, Viewport, resource_channel},
};
use std::time::Instant;

pub(super) fn input(theme: ScrollbarTheme) -> FrameInput<'static> {
    let now = Instant::now();
    let mut frame = FrameInput {
        tick: FrameTick {
            sequence: 1,
            vsync: now,
            present_at: now,
            commit_deadline: now,
            viewport: Viewport {
                css: super::VIEWPORT,
                device: [640, 480],
                scale: 1.0,
                epoch: 1,
            },
        },
        media: Default::default(),
        scroll: Default::default(),
    };
    frame.media.scrollbars.theme = theme;
    frame
}

#[test]
fn gutters_size_the_formatting_context_and_keep_authored_edges() {
    for display in ["block", "flex", "grid", "table-cell"] {
        for (sizing, width, height) in [("content-box", 110.0, 90.0), ("border-box", 100.0, 80.0)] {
            let mut fixture = Fixture::new(&format!("body {{margin:0}} #port {{display:{display}; position:relative;
                width:100px;height:80px;box-sizing:{sizing};overflow:scroll; padding:3px;border:2px solid;}}
                #port::-webkit-scrollbar {{ background:red }}
                #port::-webkit-scrollbar:vertical {{ width:23.7px }}
                #port::-webkit-scrollbar:horizontal {{ height:11px }}
                #abs {{position:absolute;inset:0}}"));
            let port = fixture.element(BODY, "div", &[("id", "port")]);
            let abs = fixture.element(port, "div", &[("id", "abs")]);
            let tree = super::layout(&fixture.pack());
            let f = find(&tree, port);
            assert_eq!(
                f.border_box.size,
                oxreact_types::Size { width, height },
                "{display} {sizing}"
            );
            assert_eq!((f.border.right, f.padding.right), (2.0, 3.0));
            let scroll = f.scroll.unwrap();
            assert_eq!((scroll.gutter.right, scroll.gutter.bottom), (23.0, 11.0));
            assert_eq!(
                scroll.scrollport,
                Rect::new(
                    f.border_box.origin.x + 2.0,
                    f.border_box.origin.y + 2.0,
                    width - 27.0,
                    height - 15.0
                )
            );
            assert_eq!(
                find(&tree, abs).border_box,
                scroll.scrollport,
                "{display} {sizing}"
            );
        }
    }
}

#[test]
fn auto_gutters_settle_overflow_and_reset_on_resize_or_theme_change() {
    let mut f = Fixture::new(
        "body {margin:0} #outer {width:100px;height:100px;overflow:auto}
        #inner {width:100vw;height:100px;overflow:auto} #child {width:100px;height:101px}",
    );
    let outer = f.element(BODY, "div", &[("id", "outer")]);
    let inner = f.element(outer, "div", &[("id", "inner")]);
    f.element(inner, "div", &[("id", "child")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut frame = input(ScrollbarTheme::Fluent);
    for (viewport, theme, inner_gutters, outer_gutters) in [
        (100.0, ScrollbarTheme::Fluent, (15.0, 15.0), (0.0, 0.0)),
        (140.0, ScrollbarTheme::Fluent, (15.0, 0.0), (15.0, 15.0)),
        (140.0, ScrollbarTheme::MacOverlay, (0.0, 0.0), (0.0, 0.0)),
        (100.0, ScrollbarTheme::MacLegacy, (15.0, 15.0), (0.0, 0.0)),
    ] {
        frame.tick.viewport.css.width = viewport;
        frame.media.scrollbars.theme = theme;
        engine.update_layout(&frame).unwrap();
        let (tree, _) = engine.snapshot();
        for (id, want) in [(inner, inner_gutters), (outer, outer_gutters)] {
            let g = find(tree, id).scroll.unwrap().gutter;
            assert_eq!(
                (g.right, g.bottom),
                want,
                "node {id}, viewport {viewport}, {theme:?}"
            );
        }
    }
}

#[test]
fn reserves_stable_inline_edges_and_intrinsic_width() {
    let mut f = Fixture::new(
        "body {margin:0} .p {width:100px;height:80px;scrollbar-gutter:stable both-edges}
       .p::-webkit-scrollbar {width:23px;height:11px} #rtl {direction:rtl;scrollbar-gutter:stable}
       #intr {display:inline-block;overflow-y:scroll} #intr::-webkit-scrollbar {width:12px}
       #intr div {width:52px;height:9px} #table {display:table;overflow:scroll}
       #fit {width:100px;height:80px;overflow:auto;padding:5px} #fit div {width:100%;height:80px}",
    );
    let hidden = f.element(BODY, "div", &[("class", "p"), ("style", "overflow:hidden")]);
    let rtl = f.element(
        BODY,
        "div",
        &[("id", "rtl"), ("class", "p"), ("style", "overflow:auto")],
    );
    let clip = f.element(BODY, "div", &[("class", "p"), ("style", "overflow:clip")]);
    let table = f.element(BODY, "div", &[("id", "table"), ("class", "p")]);
    let fit = f.element(BODY, "div", &[("id", "fit")]);
    f.element(fit, "div", &[]);
    let intr = f.element(BODY, "div", &[("id", "intr")]);
    f.element(intr, "div", &[]);
    let tree = super::layout(&f.pack());
    for (id, left, right) in [
        (hidden, 23.0, 23.0),
        (rtl, 23.0, 0.0),
        (clip, 0.0, 0.0),
        (table, 0.0, 0.0),
        (fit, 0.0, 0.0),
    ] {
        let g = find(&tree, id).scroll.unwrap().gutter;
        assert_eq!((g.left, g.right, g.bottom), (left, right, 0.0), "node {id}");
    }
    assert_eq!(find(&tree, intr).border_box.size.width, 64.0);
}

#[test]
fn standard_overrides_and_small_boxes_bound_the_used_gutter() {
    let mut f = Fixture::new(
        "body{margin:0} .p {width:100px;height:80px;overflow:scroll}
       .p::-webkit-scrollbar {width:23px;height:11px} .tiny {width:5px;height:4px;padding:3px}
       .axis, .custom {width:100px;height:80px;overflow:scroll}
       .axis::-webkit-scrollbar:vertical {width:23px}
       .custom::-webkit-scrollbar {background:red}
       #parent {width:10px;height:10px} #rel {width:50%;height:40%}",
    );
    let axis = f.element(BODY, "div", &[("class", "axis")]);
    let custom = f.element(BODY, "div", &[("class", "custom")]);
    let colored = f.element(
        BODY,
        "div",
        &[("class", "p"), ("style", "scrollbar-color:red blue")],
    );
    let thin = f.element(
        BODY,
        "div",
        &[("class", "p"), ("style", "scrollbar-width:thin")],
    );
    let none = f.element(
        BODY,
        "div",
        &[("class", "p"), ("style", "scrollbar-width:none")],
    );
    let tiny = f.element(BODY, "div", &[("class", "p tiny")]);
    let parent = f.element(BODY, "div", &[("id", "parent")]);
    let rel = f.element(parent, "div", &[("class", "p"), ("id", "rel")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    for theme in [
        ScrollbarTheme::Fluent,
        ScrollbarTheme::MacOverlay,
        ScrollbarTheme::MacLegacy,
    ] {
        engine.update_layout(&input(theme)).unwrap();
        let (tree, _) = engine.snapshot();
        for (node, px) in [
            (axis, theme.gutter(false)),
            (
                custom,
                if theme == ScrollbarTheme::MacOverlay {
                    16.0
                } else {
                    theme.gutter(false)
                },
            ),
            (thin, theme.gutter(true)),
            (none, 0.0),
            (colored, theme.gutter(false)),
        ] {
            let g = find(tree, node).scroll.unwrap().gutter;
            assert_eq!((g.right, g.bottom), (px, px));
        }
        for (node, width, height) in [(tiny, 11.0, 10.0), (rel, 5.0, 4.0)] {
            let f = find(tree, node);
            let g = f.scroll.unwrap().gutter;
            assert_eq!((g.right, g.bottom), (5.0, 4.0));
            assert_eq!(
                (f.border_box.size.width, f.border_box.size.height),
                (width, height)
            );
        }
    }
}

#[test]
fn hidden_scrollbars_keep_the_full_port_and_scrollable_contents() {
    let mut fixture = Fixture::new(
        "#port {width:100px;height:80px;overflow:auto}
        #port::-webkit-scrollbar {width:23px;height:11px}
        #port div {width:150px;height:160px}",
    );
    let port = fixture.element(BODY, "div", &[("id", "port")]);
    fixture.element(port, "div", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    for (visible, width, height) in [(false, 100.0, 80.0), (true, 77.0, 69.0)] {
        engine = engine.with_visible_scrollbars(visible);
        engine
            .update_layout(&input(ScrollbarTheme::Fluent))
            .unwrap();
        let scroll = find(engine.snapshot().0, port).scroll.unwrap();
        assert_eq!(
            (scroll.scrollport.size.width, scroll.scrollport.size.height),
            (width, height)
        );
        assert_eq!(
            (scroll.content.size.width, scroll.content.size.height),
            (150.0, 160.0)
        );
        assert!(scroll.scroll_x && scroll.scroll_y);
    }
}

#[test]
fn viewport_geometry_distinguishes_reserved_space_from_visible_bars() {
    use oxreact_types::{
        NodeId,
        engine::{Query, QueryValue},
    };
    for (html, body, tall, left, right, bottom, client, vw) in [
        ("", "", true, 0., 15., 0., 305, 320.),
        (
            "direction:rtl;scrollbar-width:thin",
            "",
            true,
            0.,
            10.,
            0.,
            310,
            320.,
        ),
        (
            "scrollbar-gutter:stable both-edges",
            "",
            false,
            15.,
            15.,
            0.,
            320,
            290.,
        ),
        (
            "scrollbar-gutter:stable both-edges",
            "",
            true,
            15.,
            15.,
            0.,
            305,
            290.,
        ),
        ("", "overflow:hidden", true, 0., 0., 0., 320, 320.),
        ("overflow:scroll", "", false, 0., 15., 15., 305, 305.),
        ("", "overflow:scroll", false, 0., 15., 15., 305, 320.),
        (
            "overflow:auto",
            "height:100px;overflow:auto",
            true,
            0.,
            0.,
            0.,
            320,
            320.,
        ),
    ] {
        for quirks in [false, true] {
            let height = if tall { 500 } else { 10 };
            let mut fixture = Fixture::new(&format!(
                "html {{{html}}} body {{margin:0;{body}}} #child {{height:{height}px}}
                #fixed {{position:fixed;inset:0}} #units {{position:fixed;width:100vw}}"
            ));
            fixture.quirks = quirks;
            fixture.element(BODY, "div", &[("id", "child")]);
            let fixed = fixture.element(BODY, "div", &[("id", "fixed")]);
            let units = fixture.element(BODY, "div", &[("id", "units")]);
            let pack = fixture.pack();
            let (send, _updates) = resource_channel();
            let mut engine =
                StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send)
                    .unwrap();
            let mut frame = input(ScrollbarTheme::Fluent);
            frame.tick.viewport.css = oxreact_types::Size {
                width: 320.,
                height: 220.,
            };
            engine.update_layout(&frame).unwrap();
            let tree = engine.snapshot().0;
            let root = tree.nodes[&tree.root].scroll.unwrap();
            assert_eq!(
                (root.gutter.left, root.gutter.right, root.gutter.bottom),
                (left, right, bottom),
                "{html} / {body} quirks {quirks}"
            );
            assert_eq!(find(tree, fixed).border_box, root.scrollport);
            assert_eq!(find(tree, units).border_box.size.width, vw);
            assert_eq!(
                engine
                    .query(&frame, Query::Scrollport(NodeId::from_raw(1)))
                    .unwrap(),
                QueryValue::Rect(root.scrollport)
            );
            let owner = if quirks { BODY } else { super::HTML };
            let QueryValue::BoxMetrics(metrics) = engine
                .query(&frame, Query::BoxMetrics(NodeId::from_raw(owner)))
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(
                (metrics.client_width, metrics.client_height),
                (client, 220 - bottom as i32)
            );
        }
    }
}

#[test]
fn documents_reconcile_their_own_root_scroll_offsets_after_resize() {
    use oxreact_types::{NodeId, Point, ScrollOffset};
    let pack = Fixture::new("html{direction:rtl}body{margin:0;width:400px;height:500px}").pack();
    let open = || {
        let (send, _updates) = resource_channel();
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap()
    };
    let (mut parent, mut child) = (open(), open());
    let mut frame = input(ScrollbarTheme::Fluent);
    let mut other = input(ScrollbarTheme::MacOverlay);
    frame.tick.viewport.css.width = 300.;
    frame.tick.viewport.css.height = 200.;
    let offsets = [ScrollOffset {
        owner: oxreact_types::DocumentId::ROOT.node(NodeId::from_raw(1)),
        offset: Point { x: -250., y: 400. },
        generation: 7,
    }];
    frame.scroll.offsets = &offsets;
    parent.update_layout(&frame).unwrap();
    other.tick.viewport.css = frame.tick.viewport.css;
    child.update_layout(&other).unwrap();
    let root = |engine: &StaticDocument<'_>| {
        let tree = engine.snapshot().0;
        tree.nodes[&tree.root].scroll.unwrap()
    };
    assert_eq!(root(&parent).offset, Point { x: -115., y: 315. });
    assert_eq!(root(&child).offset, Point::default());
    assert_eq!(root(&child).gutter.right, 0.);
    frame.tick.viewport.css = super::VIEWPORT;
    frame.scroll.offsets = &[];
    parent.update_layout(&frame).unwrap();
    assert_eq!(root(&parent).offset, Point { x: 0., y: 20. });
    assert!(root(&parent).generation > 7);
}

#[test]
fn publishes_used_scrollbar_parts_and_their_interaction_styles() {
    use oxreact_types::fragment::{PaintColor, ScrollbarPart as Part};
    let mut f = Fixture::new(
        "body{margin:0} .port{overflow:scroll;width:100px;height:100px}
        .port::-webkit-scrollbar{width:16px;height:13px}
        .port::-webkit-scrollbar-thumb{background:red;border:2px solid black;border-radius:3px}
        .port::-webkit-scrollbar-thumb:hover{background:lime}
        .port::-webkit-scrollbar-thumb:active{background:yellow}
        .port::-webkit-scrollbar-button:vertical:start:increment{display:block;height:8px}
        .port::-webkit-scrollbar-button:horizontal{display:none}
        #standard{scrollbar-color:blue lime} #none{scrollbar-width:none}",
    );
    let custom = f.element(BODY, "div", &[("class", "port")]);
    f.element(custom, "div", &[("style", "width:200px;height:200px")]);
    let standard = f.element(BODY, "div", &[("class", "port"), ("id", "standard")]);
    let none = f.element(BODY, "div", &[("class", "port"), ("id", "none")]);
    let tree = super::layout(&f.pack());
    let bars = find(&tree, custom)
        .style
        .box_paint
        .scrollbars
        .as_ref()
        .unwrap();
    assert_eq!(bars.thickness, [13., 16.]);
    let parts = bars.custom.as_ref().unwrap();
    assert_eq!(
        parts[1][Part::Corner as usize][0]
            .as_ref()
            .unwrap()
            .background,
        PaintColor::srgb(1., 1., 1., 1.)
    );
    let states = &parts[1][Part::Thumb as usize];
    let rgb = |r, g, b| PaintColor::srgb(r, g, b, 1.);
    for (style, color) in states
        .iter()
        .zip([rgb(1., 0., 0.), rgb(0., 1., 0.), rgb(1., 1., 0.)])
    {
        let style = style.as_ref().unwrap();
        assert_eq!(style.background, color);
        assert_eq!(style.widths, [2.; 4]);
        assert_eq!(style.radii[0].x.px, 3.);
    }
    assert_eq!(
        parts[1][Part::StartIncrement as usize][0]
            .as_ref()
            .unwrap()
            .length,
        8.
    );
    assert!(parts[0][Part::StartDecrement as usize][0].is_none());
    let standard = find(&tree, standard)
        .style
        .box_paint
        .scrollbars
        .as_ref()
        .unwrap();
    assert_eq!(standard.colors, Some([rgb(0., 0., 1.), rgb(0., 1., 0.)]));
    assert!(standard.custom.is_none());
    assert!(find(&tree, none).style.box_paint.scrollbars.is_none());
}

#[test]
fn custom_buttons_and_thumb_minima_follow_the_platform() {
    use oxreact_types::fragment::ScrollbarPart as Part;
    let mut f=Fixture::new("#p{width:100px;height:120px;overflow:scroll}#p::-webkit-scrollbar{width:14px}
        #p::-webkit-scrollbar-thumb{background:red}#p::-webkit-scrollbar-button{height:12px;background:lime}
        #p::-webkit-scrollbar-button:end:increment{display:block}");
    let port = f.element(BODY, "div", &[("id", "p")]);
    f.element(port, "div", &[("style", "height:10000px")]);
    let pack = f.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    for (theme, minimum, default_button) in [
        (ScrollbarTheme::Fluent, 17., true),
        (ScrollbarTheme::MacLegacy, 20., false),
        (ScrollbarTheme::MacOverlay, 26., false),
    ] {
        engine.update_layout(&input(theme)).unwrap();
        let skin = find(engine.snapshot().0, port)
            .style
            .box_paint
            .scrollbars
            .as_ref()
            .unwrap();
        let vertical = &skin.custom.as_ref().unwrap()[1];
        assert_eq!(
            vertical[Part::Thumb as usize][0].as_ref().unwrap().length,
            minimum
        );
        assert_eq!(
            vertical[Part::StartDecrement as usize][0].is_some(),
            default_button
        );
        assert!(vertical[Part::EndIncrement as usize][0].is_some());
    }
}

/// A `position: fixed` box whose containing block is the viewport is not part
/// of the root's scrollable overflow, however far it reaches past the window.
#[test]
fn a_fixed_box_larger_than_the_viewport_adds_no_scrollbars_to_the_root() {
    use oxreact_types::{
        NodeId,
        engine::{Query, QueryValue},
    };
    for (style, quirks) in [
        ("top:0;left:0;width:340px;height:240px", false),
        ("top:-4px;left:-4px;width:328px;height:228px", false),
        ("inset:0;margin:-4px;padding:4px", true),
        ("top:0;left:0;width:340px;height:240px", true),
    ] {
        let mut fixture = Fixture::new(&format!(
            "html,body {{margin:0}} #child {{height:10px}} #fixed {{position:fixed;{style}}}"
        ));
        fixture.quirks = quirks;
        fixture.element(BODY, "div", &[("id", "child")]);
        fixture.element(BODY, "div", &[("id", "fixed")]);
        let pack = fixture.pack();
        let (send, _updates) = resource_channel();
        let mut engine =
            StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
        let mut frame = input(ScrollbarTheme::Fluent);
        frame.tick.viewport.css = oxreact_types::Size {
            width: 320.,
            height: 220.,
        };
        engine.update_layout(&frame).unwrap();
        let tree = engine.snapshot().0;
        let root = tree.nodes[&tree.root].scroll.unwrap();
        assert_eq!(
            (root.gutter.right, root.gutter.bottom),
            (0., 0.),
            "{style} quirks {quirks}"
        );
        let owner = if quirks { BODY } else { super::HTML };
        let QueryValue::BoxMetrics(metrics) = engine
            .query(&frame, Query::BoxMetrics(NodeId::from_raw(owner)))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (metrics.client_width, metrics.client_height),
            (320, 220),
            "{style} quirks {quirks}"
        );
        assert_eq!(
            (metrics.scroll_width, metrics.scroll_height),
            (320, 220),
            "{style} quirks {quirks}"
        );
    }
}
