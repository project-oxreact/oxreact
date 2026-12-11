// SPDX-License-Identifier: MIT
//! The developer overlays the painter and the compositor prepare: `layout`
//! items, damage flashes and layer rects. Off, none of it exists.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use oxreact_compositor::{Compositor, FrameMailbox, HitSnapshots, Painter};
use oxreact_paint::{Damage, LayerKind};
use oxreact_types::{
    NodeId, Rect, Size,
    fragment::{
        ArtValues, AtomId, Fragment, FragmentContent, FragmentId, FragmentKind, FragmentTree,
        MirrorRead, NodeKind, NodeRead, PaintColor, PaintValues, PropertyValues,
    },
    render::{
        DebugOverlayState, DebugOverlays, FramePainter, FrameTick, ResourceSeq, Viewport,
        resource_channel,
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

fn fragment(id: FragmentId, kind: FragmentKind, rect: Rect, style: PaintValues) -> Fragment {
    Fragment {
        id,
        owner: if id == ROOT { NodeId::NONE } else { TARGET },
        kind,
        parent: (id != ROOT).then_some(ROOT),
        containing_block: (id != ROOT).then_some(ROOT),
        children: if id == ROOT {
            Box::new([BOX])
        } else {
            Box::new([])
        },
        border_box: rect,
        padding: Default::default(),
        margin: Default::default(),
        border: Default::default(),
        first_baseline: None,
        last_baseline: None,
        scrollable_overflow: Rect::default(),
        scroll: None,
        sticky: None,
        content: FragmentContent::None,
        style: Arc::new(style),
    }
}

fn tree(x: f32, opacity: f32, generation: u64) -> FragmentTree {
    let red = PaintValues {
        art: ArtValues {
            background_color: PaintColor::srgb(1.0, 0.0, 0.0, 1.0),
            ..Default::default()
        },
        properties: PropertyValues {
            opacity,
            ..Default::default()
        },
        ..PaintValues::default()
    };
    FragmentTree {
        root: ROOT,
        caret: None,
        ime_area: None,
        nodes: [
            (
                ROOT,
                fragment(
                    ROOT,
                    FragmentKind::Viewport,
                    Rect::new(0.0, 0.0, 200.0, 200.0),
                    PaintValues::default(),
                ),
            ),
            (
                BOX,
                fragment(BOX, FragmentKind::Box, Rect::new(x, 10.0, 20.0, 20.0), red),
            ),
        ]
        .into(),
        generation,
    }
}

fn tick(sequence: u64) -> FrameTick {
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
            epoch: 1,
        },
    }
}

struct Rig {
    painter: Painter,
    compositor: Compositor,
    state: Arc<DebugOverlayState>,
    sequence: u64,
}

impl Rig {
    fn new(mask: DebugOverlays) -> Self {
        let mailbox = Arc::new(FrameMailbox::default());
        let state = Arc::new(DebugOverlayState::new(mask));
        let (sender, _resources) = resource_channel();
        Self {
            painter: Painter::new(mailbox.clone(), sender).with_debug_overlays(state.clone()),
            compositor: Compositor::new(mailbox, Arc::new(HitSnapshots::default()))
                .with_debug_overlays(state.clone()),
            state,
            sequence: 0,
        }
    }

    /// Commits a tree and adopts it, as one render tick does.
    fn commit(&mut self, tree: &FragmentTree) -> Damage {
        self.sequence += 1;
        let tick = tick(self.sequence);
        self.painter.commit(&tick, tree, &Mirror).unwrap();
        self.compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .expect("the commit is adopted")
            .damage
            .clone()
    }
}

#[test]
fn off_nothing_is_built_and_nothing_animates() {
    let mut rig = Rig::new(DebugOverlays::NONE);
    rig.commit(&tree(10.0, 0.5, 5));
    let sample = rig.compositor.latch_animations(Instant::now());
    assert!(!sample.running && !sample.changed);
    let frame = rig.compositor.current().unwrap();
    assert!(frame.debug.is_none());
    assert!(frame.frame.overlay_items.is_none());
}

#[test]
fn a_flash_starts_at_the_damage_and_fades_out_in_half_a_second() {
    let mut rig = Rig::new(DebugOverlays::PAINT_FLASH);
    let t0 = Instant::now();
    // The first frame has no base, so all of it is damage.
    assert_eq!(rig.commit(&tree(10.0, 1.0, 1)), Damage::Full);
    let sample = rig.compositor.latch_animations(t0);
    assert!(sample.running, "a flash keeps frames coming");
    assert!(sample.changed);
    let view = rig.compositor.current().unwrap().debug.clone().unwrap();
    assert_eq!(&*view.flashes, [(Rect::new(0.0, 0.0, 200.0, 200.0), 0.35)]);

    let half = rig
        .compositor
        .latch_animations(t0 + Duration::from_millis(250));
    assert!(half.running && half.changed, "the alpha moved");
    let view = rig.compositor.current().unwrap().debug.clone().unwrap();
    assert!(
        (view.flashes[0].1 - 0.175).abs() < 1e-4,
        "{:?}",
        view.flashes
    );

    // Gone at 500 ms; the frame stops asking for ticks.
    let done = rig
        .compositor
        .latch_animations(t0 + Duration::from_millis(500));
    assert!(!done.running);
    assert!(done.changed, "the last flash disappears from the view");
    assert!(
        rig.compositor
            .current()
            .unwrap()
            .debug
            .as_ref()
            .unwrap()
            .flashes
            .is_empty()
    );
    let idle = rig
        .compositor
        .latch_animations(t0 + Duration::from_millis(516));
    assert!(!idle.running && !idle.changed, "an idle frame stays idle");
}

#[test]
fn a_later_commit_flashes_only_what_it_changed() {
    let mut rig = Rig::new(DebugOverlays::PAINT_FLASH);
    let t0 = Instant::now();
    rig.commit(&tree(10.0, 1.0, 1));
    rig.compositor.latch_animations(t0 + Duration::from_secs(1));
    rig.commit(&tree(60.0, 1.0, 2));
    let t1 = t0 + Duration::from_secs(2);
    assert!(rig.compositor.latch_animations(t1).running);
    let view = rig.compositor.current().unwrap().debug.clone().unwrap();
    // The old and the new place of the box, with a device-pixel fringe, and
    // nothing of the rest of the window.
    assert_eq!(view.flashes.len(), 2, "{:?}", view.flashes);
    for (rect, alpha) in view.flashes.iter() {
        assert!(
            rect.size.width < 30.0 && rect.size.height < 30.0,
            "{rect:?}"
        );
        assert_eq!(*alpha, 0.35);
    }
    // An identical commit has no damage and so no new flash.
    rig.commit(&tree(60.0, 1.0, 3));
    let t2 = t1 + Duration::from_secs(1);
    assert!(!rig.compositor.latch_animations(t2).running);
}

#[test]
fn turning_flash_off_drops_the_view_and_the_running_flag() {
    let mut rig = Rig::new(DebugOverlays::PAINT_FLASH);
    let t0 = Instant::now();
    rig.commit(&tree(10.0, 1.0, 1));
    assert!(rig.compositor.latch_animations(t0).running);
    rig.state.set(DebugOverlays::NONE);
    let sample = rig
        .compositor
        .latch_animations(t0 + Duration::from_millis(16));
    assert!(!sample.running && sample.changed);
    assert!(rig.compositor.current().unwrap().debug.is_none());
}

#[test]
fn layers_lists_offscreen_effect_groups_in_window_space() {
    let mut rig = Rig::new(DebugOverlays::LAYERS);
    rig.commit(&tree(10.0, 0.5, 1));
    rig.compositor.latch_animations(Instant::now());
    let view = rig.compositor.current().unwrap().debug.clone().unwrap();
    assert_eq!(
        &*view.layers,
        [(Rect::new(10.0, 10.0, 20.0, 20.0), LayerKind::Effect)]
    );
    assert!(view.flashes.is_empty());

    // The same box with full opacity needs no offscreen surface.
    rig.commit(&tree(10.0, 1.0, 2));
    rig.compositor.latch_animations(Instant::now());
    let view = rig.compositor.current().unwrap().debug.clone().unwrap();
    assert!(view.layers.is_empty());
}

#[test]
fn the_layout_overlay_rebuilds_paint_that_would_otherwise_be_reused() {
    // Without the overlay an unchanged tree reuses the previous display list.
    let mut off = Rig::new(DebugOverlays::NONE);
    off.commit(&tree(10.0, 1.0, 7));
    let first = off.compositor.current().unwrap().frame.display_list.clone();
    off.commit(&tree(10.0, 1.0, 7));
    assert!(Arc::ptr_eq(
        &first,
        &off.compositor.current().unwrap().frame.display_list
    ));

    // With `layout` on, the hovered element can change with no tree change,
    // so every commit rebuilds and carries the overlay list.
    let mut on = Rig::new(DebugOverlays::LAYOUT);
    on.commit(&tree(10.0, 1.0, 7));
    let first = on.compositor.current().unwrap().frame.display_list.clone();
    on.commit(&tree(10.0, 1.0, 7));
    let frame = &on.compositor.current().unwrap().frame;
    assert!(!Arc::ptr_eq(&first, &frame.display_list));
    assert_eq!(
        *first, *frame.display_list,
        "the page's own paint is the same"
    );
    assert!(frame.overlay_items.is_some());

    // Switching it off at runtime stops building it.
    on.state.set(DebugOverlays::NONE);
    on.commit(&tree(10.0, 1.0, 7));
    assert!(
        on.compositor
            .current()
            .unwrap()
            .frame
            .overlay_items
            .is_none()
    );
}
