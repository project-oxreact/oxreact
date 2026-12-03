// SPDX-License-Identifier: MIT
use super::{BODY, Fixture, find};
use squark_layout::StaticDocument;
use squark_types::{
    Rect,
    engine::{DocumentEngine, FrameInput, ScrollbarTheme},
    render::{FrameTick, Viewport, resource_channel},
};
use std::time::Instant;

fn input(theme: ScrollbarTheme) -> FrameInput<'static> {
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
                squark_types::Size { width, height },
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
