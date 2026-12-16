// SPDX-License-Identifier: MIT
//! Document-to-render handoff and static frame adoption.

mod caret;
mod overlay;
mod scroll;
mod scrollbars;
pub use scrollbars::ScrollbarTarget;

pub use overlay::DragOverlaySlot;
pub use scroll::ScrollOffsets;

use std::{sync::Arc, time::Instant};

use arc_swap::ArcSwapOption;
use oxreact_paint::{
    AnimationSample, CommittedFrame, Damage, DebugView, DragOverlay, Frame, FramePublication,
    HitSnapshot, build_drag_image_clipped, build_hit_test_for_document,
    build_window_frame_with_overlays, frame_damage, hit_test_tree, hit_test_tree_all,
};
use oxreact_types::{
    DocumentId, NodeId, Point, ScrollOffset,
    fragment::{FragmentTree, MirrorRead},
    render::{
        DebugOverlayState, DebugOverlays, DragImageFallback, DragImageSpec, FrameId, FramePainter,
        FrameTick, PaintError, ResourceSender, ResourceSeq, Viewport,
    },
};

/// How long a damage flash takes to fade out, and its opacity when it starts.
const FLASH_FADE: std::time::Duration = std::time::Duration::from_millis(500);
const FLASH_ALPHA: f32 = 0.35;

/// A single slot. Publishing never queues behind an older pending commit.
#[derive(Debug, Default)]
pub struct FrameMailbox(ArcSwapOption<CommittedFrame>);

impl FrameMailbox {
    pub fn publish(&self, frame: Arc<CommittedFrame>) {
        self.0.store(Some(frame));
    }

    pub fn take_latest(&self) -> Option<Arc<CommittedFrame>> {
        self.0.swap(None)
    }
}

/// Document-side painter. Its previous commit is the base of damage even
/// when the render thread skips that commit.
#[derive(Debug)]
pub struct Painter {
    mailbox: Arc<FrameMailbox>,
    resources: ResourceSender,
    previous: Option<Arc<CommittedFrame>>,
    /// The fragment tree generation `previous` was built from.
    previous_generation: u64,
    caret: caret::BlinkClock,
    caret_visible: bool,
    window_visible: bool,
    previous_menu: Option<(oxreact_types::DocumentId, u64, oxreact_types::Rect, bool)>,
    previous_children: Vec<(oxreact_types::DocumentId, oxreact_types::DocumentNode, u64)>,
    scroll: Arc<ScrollOffsets>,
    hit_snapshots: Arc<HitSnapshots>,
    drag_overlay: Arc<DragOverlaySlot>,
    overlays: Arc<DebugOverlayState>,
    /// The overlay mask `previous` was built with.
    previous_overlays: DebugOverlays,
}

impl Painter {
    /// The hit regions and property trees of the fragments as last presented,
    /// or `None` when the point is outside the root box.
    fn hit_trees(
        &self,
        fragments: &FragmentTree,
        mirror: &dyn MirrorRead,
        point: Point,
    ) -> Option<(oxreact_paint::HitTestTree, oxreact_paint::PropertyTrees)> {
        let root = fragments.nodes.get(&fragments.root)?;
        if !root.border_box.contains(point) {
            return None;
        }
        let presented = self.hit_snapshots.latest();
        let dpr = presented
            .as_ref()
            .map(|frame| frame.viewport.scale)
            .or_else(|| self.previous.as_ref().map(|frame| frame.viewport.scale))
            .unwrap_or(1.0);
        let (hit, mut properties) =
            build_hit_test_for_document(self.document_id(), fragments, mirror, dpr).ok()?;
        self.scroll.apply_presented(&mut properties);
        if let Some(presented) = presented {
            if let Some(at) = presented.sampled_at {
                properties.sample_animations(at);
            }
            for node in properties
                .scrolls
                .iter_mut()
                .filter(|n| n.overlay_scrollbars)
            {
                if let Some(previous) = presented
                    .scrolls
                    .iter()
                    .skip(1)
                    .find(|old| old.owner == node.owner)
                {
                    node.scrollbar_interaction = previous.scrollbar_interaction;
                }
            }
        }
        Some((hit, properties))
    }

    pub fn new(mailbox: Arc<FrameMailbox>, resources: ResourceSender) -> Self {
        Self {
            mailbox,
            resources,
            previous: None,
            previous_generation: 0,
            caret: Default::default(),
            caret_visible: false,
            window_visible: true,
            previous_menu: None,
            previous_children: Vec::new(),
            scroll: Arc::default(),
            hit_snapshots: Arc::default(),
            drag_overlay: Arc::default(),
            overlays: Arc::default(),
            previous_overlays: DebugOverlays::NONE,
        }
    }

    /// A child queries its own layout against the same presentation the user sees.
    pub fn child_painters(&self) -> impl Fn(ResourceSender) -> Self + use<> {
        let scroll = self.scroll.clone();
        let hits = self.hit_snapshots.clone();
        let drag_overlay = self.drag_overlay.clone();
        move |resources| {
            Self::new(Arc::default(), resources)
                .with_scroll_offsets(scroll.clone())
                .with_hit_snapshots(hits.clone())
                .with_drag_overlay(drag_overlay.clone())
        }
    }

    pub fn with_scroll_offsets(mut self, scroll: Arc<ScrollOffsets>) -> Self {
        self.scroll = scroll;
        self
    }

    pub fn with_hit_snapshots(mut self, snapshots: Arc<HitSnapshots>) -> Self {
        self.hit_snapshots = snapshots;
        self
    }

    pub fn with_drag_overlay(mut self, drag_overlay: Arc<DragOverlaySlot>) -> Self {
        self.drag_overlay = drag_overlay;
        self
    }

    /// The developer overlays this painter builds into its frames (`layout`
    /// and `layout-all`; the others are the render thread's).
    pub fn with_debug_overlays(mut self, overlays: Arc<DebugOverlayState>) -> Self {
        self.overlays = overlays;
        self
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        let document = self.resources.document();
        if document != DocumentId::ROOT {
            self.drag_overlay.clear_document(document);
        }
    }
}

impl FramePainter for Painter {
    fn document_id(&self) -> oxreact_types::DocumentId {
        self.resources.document()
    }

    fn presented_document_point(&self, window: Point) -> Option<Point> {
        self.hit_snapshots
            .latest()?
            .document_point(self.document_id(), window)
    }

    fn commit(
        &mut self,
        tick: &FrameTick,
        fragments: &FragmentTree,
        mirror: &dyn MirrorRead,
    ) -> Result<FrameId, PaintError> {
        self.commit_documents(
            tick,
            fragments,
            mirror,
            Default::default(),
            oxreact_types::render::FrameFocus {
                active_document: self.document_id(),
                window_active: true,
            },
        )
    }

    fn commit_documents(
        &mut self,
        tick: &FrameTick,
        fragments: &FragmentTree,
        mirror: &dyn MirrorRead,
        documents: oxreact_types::render::WindowDocuments<'_>,
        focus: oxreact_types::render::FrameFocus,
    ) -> Result<FrameId, PaintError> {
        #[cfg(debug_assertions)]
        puffin::profile_scope!("paint and commit");
        let paint_started = Instant::now();
        let previous_id = self
            .previous
            .as_ref()
            .map_or(FrameId(0), |previous| previous.id);
        let id = FrameId(
            previous_id
                .0
                .checked_add(1)
                .ok_or(PaintError::FrameIdExhausted)?,
        );
        let viewport = tick.viewport;
        let watermark = self.resources.watermark();
        let menu = documents
            .menu
            .map(|m| (m.id, m.fragments.generation, m.app_viewport, m.active));
        let children = documents.children;
        let child_generations = children
            .iter()
            .map(|child| (child.id, child.owner, child.fragments.generation))
            .collect::<Vec<_>>();
        let active_tree = if focus.active_document == self.document_id() {
            Some(fragments)
        } else {
            children
                .iter()
                .find(|child| child.id == focus.active_document)
                .map(|child| child.fragments)
        };
        let insertion = active_tree.and_then(|tree| {
            let caret = tree.caret?;
            (focus.window_active
                && self.window_visible
                && tree.nodes.get(&caret.fragment)?.style.stacking.visibility
                    == oxreact_types::fragment::Visibility::Visible)
                .then_some((focus.active_document, caret))
        });
        let overlays = self
            .overlays
            .get()
            .intersection(DebugOverlays::LAYOUT.union(DebugOverlays::LAYOUT_ALL));
        let mut clock = self.caret;
        let caret_visible = clock.sample(insertion, tick.vsync);
        let frame = match &self.previous {
            // The engine has not changed the tree since the previous commit,
            // so its paint would be the same. Only the resource prefix moves,
            // as when a canvas draws.
            Some(previous)
                if fragments.generation != 0
                    && fragments.generation == self.previous_generation
                    && child_generations == self.previous_children
                    && children.iter().all(|c| c.fragments.generation != 0)
                    && caret_visible == self.caret_visible
                    && menu == self.previous_menu
                    && menu.is_none_or(|(_, generation, _, _)| generation != 0)
                    && previous.frame.focus == focus
                    // The hovered element moves without the tree changing.
                    && !overlays.contains(DebugOverlays::LAYOUT)
                    && overlays == self.previous_overlays
                    && previous.viewport == viewport =>
            {
                let built = &previous.frame;
                Frame {
                    focus,
                    display_list: Arc::clone(&built.display_list),
                    property_trees: built.property_trees.clone(),
                    hit_test: built.hit_test.clone(),
                    resource_updates: watermark,
                    damage: if built.resource_updates == watermark {
                        Damage::Rects {
                            base: previous.id,
                            rects: Box::new([]),
                        }
                    } else {
                        Damage::Full
                    },
                    ime_area: built.ime_area,
                    overlay_items: built.overlay_items.clone(),
                }
            }
            previous => {
                let mut frame = build_window_frame_with_overlays(
                    self.document_id(),
                    fragments,
                    mirror,
                    watermark,
                    tick.viewport.scale,
                    documents,
                    oxreact_paint::SelectionPaint {
                        focus,
                        caret_visible,
                    },
                    overlays,
                )?;
                if let Some(previous) = previous {
                    frame.damage = frame_damage(previous, viewport, &frame);
                }
                frame
            }
        };
        if focus.active_document != self.document_id()
            && !frame.hit_test.contains_document(focus.active_document)
        {
            clock = Default::default();
        }
        self.caret = clock;
        self.caret_visible = caret_visible;
        self.previous_menu = menu;
        self.previous_overlays = overlays;
        self.previous_generation = fragments.generation;
        self.previous_children = child_generations;
        let frame = Arc::new(CommittedFrame {
            id,
            viewport,
            frame,
            publication: Some(FramePublication {
                sequence: tick.sequence,
                paint_started,
                committed: Instant::now(),
            }),
            drag_overlay: None,
            debug: None,
        });
        self.mailbox.publish(Arc::clone(&frame));
        self.previous = Some(frame);
        Ok(id)
    }

    fn next_caret_blink(&self) -> Option<Instant> {
        self.caret.deadline
    }

    fn reset_caret_blink(&mut self, visible: bool) {
        self.window_visible = visible;
        self.caret = Default::default();
    }

    fn hit_test(
        &self,
        fragments: &FragmentTree,
        mirror: &dyn MirrorRead,
        point: Point,
    ) -> Option<NodeId> {
        let (hit, properties) = self.hit_trees(fragments, mirror, point)?;
        hit_test_tree(&hit, &properties, point)
    }

    fn hit_test_all(
        &self,
        fragments: &FragmentTree,
        mirror: &dyn MirrorRead,
        point: Point,
    ) -> Vec<NodeId> {
        self.hit_trees(fragments, mirror, point)
            .map(|(hit, properties)| hit_test_tree_all(&hit, &properties, point))
            .unwrap_or_default()
    }

    fn set_drag_image(
        &mut self,
        fragments: &FragmentTree,
        mirror: &dyn MirrorRead,
        spec: Option<DragImageSpec>,
        fallback: Option<DragImageFallback>,
    ) {
        let overlay = spec.and_then(|spec| {
            let presented = self.hit_snapshots.latest();
            let visible_viewport = presented
                .as_ref()
                .and_then(|snapshot| snapshot.document_visible_rect(spec.target.document));
            let (image, clip_offset) = build_drag_image_clipped(
                fragments,
                mirror,
                spec.target,
                fallback,
                self.resources.watermark(),
                spec.dpr,
                visible_viewport,
                |owner, generation| self.scroll.presented_offset(owner, generation),
            )?;
            let hotspot = Point {
                x: spec.hotspot.x - clip_offset.x,
                y: spec.hotspot.y - clip_offset.y,
            };
            Some(DragOverlay {
                document: spec.target.document,
                image: Arc::new(image),
                hotspot,
                pointer: spec.pointer,
            })
        });
        self.drag_overlay.set(overlay);
    }

    fn move_drag_image(&mut self, pointer: Point) {
        self.drag_overlay.move_to(pointer);
    }
}

#[derive(Debug, Default)]
pub struct HitSnapshots(ArcSwapOption<HitSnapshot>);

impl HitSnapshots {
    pub fn latest(&self) -> Option<Arc<HitSnapshot>> {
        self.0.load_full()
    }
}

fn eligible(frame: &CommittedFrame, viewport: Viewport, deadline: Option<Instant>) -> bool {
    frame.viewport == viewport
        && !matches!((frame.publication, deadline), (Some(commit), Some(end)) if commit.committed > end)
}

/// Render-thread state. The candidate remains pending until its viewport
/// and resource prefix are available. An adopted commit remains current
/// when the document thread misses a latch.
#[derive(Debug)]
pub struct Compositor {
    mailbox: Arc<FrameMailbox>,
    hit_snapshots: Arc<HitSnapshots>,
    scroll: Arc<ScrollOffsets>,
    drag_overlay: Arc<DragOverlaySlot>,
    overlay_generation: u64,
    debug: Arc<DebugOverlayState>,
    /// Damage the last adoption brought, waiting for the latch that stamps
    /// it with a time.
    flash_births: Vec<oxreact_types::Rect>,
    flashes: Vec<(oxreact_types::Rect, Instant)>,
    pending: Option<Arc<CommittedFrame>>,
    current: Option<CommittedFrame>,
    presentation_dirty: bool,
    sampled_at: Option<Instant>,
    bars: scrollbars::Scrollbars,
}

#[derive(Debug)]
pub struct Adoption<'a> {
    pub frame: &'a CommittedFrame,
    pub damage: &'a Damage,
}

impl Compositor {
    pub fn new(mailbox: Arc<FrameMailbox>, hit_snapshots: Arc<HitSnapshots>) -> Self {
        Self {
            mailbox,
            hit_snapshots,
            scroll: Arc::default(),
            drag_overlay: Arc::default(),
            overlay_generation: 0,
            debug: Arc::default(),
            flash_births: Vec::new(),
            flashes: Vec::new(),
            pending: None,
            current: None,
            presentation_dirty: false,
            sampled_at: None,
            bars: Default::default(),
        }
    }

    pub fn with_scroll_offsets(mut self, scroll: Arc<ScrollOffsets>) -> Self {
        self.scroll = scroll;
        self
    }

    pub fn with_drag_overlay(mut self, drag_overlay: Arc<DragOverlaySlot>) -> Self {
        self.drag_overlay = drag_overlay;
        self
    }

    /// The developer overlays the render thread draws: `paint-flash` and
    /// `layers` are computed here, the rest by the renderer.
    pub fn with_debug_overlays(mut self, overlays: Arc<DebugOverlayState>) -> Self {
        self.debug = overlays;
        self
    }

    pub fn take_scroll_echo(&self) -> Vec<ScrollOffset> {
        self.scroll.take_echo()
    }

    pub fn current(&self) -> Option<&CommittedFrame> {
        self.current.as_ref()
    }

    /// Apply pending scroll offsets to the retained frame at the render latch.
    pub fn latch_scroll(&mut self) -> bool {
        let changed = self
            .current
            .as_mut()
            .is_some_and(|frame| self.scroll.latch(&mut frame.frame.property_trees.scrolls));
        self.presentation_dirty |= changed;
        changed
    }

    pub fn set_scrollbar_targets(
        &mut self,
        hover: Option<ScrollbarTarget>,
        pressed: Option<ScrollbarTarget>,
    ) {
        self.bars.hover = hover;
        self.bars.pressed = pressed;
    }

    pub fn latch_animations(&mut self, now: Instant) -> AnimationSample {
        self.sampled_at = Some(now);
        let mut sample = self
            .current
            .as_mut()
            .map_or_default(|frame| frame.frame.property_trees.sample_animations(now));
        if let Some(frame) = self.current.as_mut() {
            let bars = self
                .bars
                .sample(&mut frame.frame.property_trees.scrolls, now);
            sample.changed |= bars.changed;
            sample.running |= bars.running;
        }
        self.presentation_dirty |= sample.changed;
        // Developer overlays never touch hit-test geometry, so they change the
        // sample but not `presentation_dirty`.
        let debug = self.latch_debug(now);
        sample.changed |= debug.0;
        sample.running |= debug.1;
        sample
    }

    /// Updates the frame's developer-overlay view for `now`. Returns whether
    /// it changed and whether a flash is still fading. A frame tick does it
    /// with the rest of the latch; a caller that renders the current frame
    /// without a tick (a screenshot of a paused document) does it alone.
    pub fn latch_debug(&mut self, now: Instant) -> (bool, bool) {
        let mask = self.debug.get();
        let births = std::mem::take(&mut self.flash_births);
        if mask.contains(DebugOverlays::PAINT_FLASH) {
            self.flashes
                .extend(births.into_iter().map(|rect| (rect, now)));
            self.flashes
                .retain(|(_, born)| now.saturating_duration_since(*born) < FLASH_FADE);
        } else {
            self.flashes.clear();
        }
        let Some(frame) = self.current.as_mut() else {
            return (false, false);
        };
        let view = (!mask.is_empty()).then(|| {
            Arc::new(DebugView {
                mask,
                flashes: self
                    .flashes
                    .iter()
                    .map(|(rect, born)| {
                        let age = now.saturating_duration_since(*born).as_secs_f32();
                        (*rect, FLASH_ALPHA * (1.0 - age / FLASH_FADE.as_secs_f32()))
                    })
                    .collect(),
                layers: if mask.contains(DebugOverlays::LAYERS) {
                    oxreact_paint::layers(&frame.frame).into()
                } else {
                    Box::default()
                },
            })
        });
        let changed = frame.debug != view;
        if changed {
            frame.debug = view;
        }
        (changed, !self.flashes.is_empty())
    }

    /// Latch the latest drag image overlay whose resources have been applied.
    /// Does not mark `presentation_dirty`, because the overlay never changes
    /// hit-test geometry.
    pub fn latch_overlay(&mut self, applied: ResourceSeq) -> bool {
        let Some(frame) = &mut self.current else {
            return false;
        };
        let (generation, overlay) = self.drag_overlay.snapshot();
        if generation == self.overlay_generation {
            return false;
        }
        if let Some(ref overlay) = overlay
            && overlay.image.frame.resource_updates > applied
        {
            return false;
        }
        self.overlay_generation = generation;
        frame.drag_overlay = overlay;
        true
    }

    /// Pin the latest on-time candidate before doing expensive resource
    /// work. A concurrent publish can replace the mailbox during the drain.
    /// Never chase the producer past the prefix needed for this latch.
    pub fn latch_prefix(&mut self, viewport: Viewport, deadline: Option<Instant>) -> ResourceSeq {
        if let Some(frame) = self.mailbox.0.load_full()
            && eligible(&frame, viewport, deadline)
        {
            self.pending = Some(frame);
        }
        let frame = self
            .pending
            .as_ref()
            .filter(|frame| eligible(frame, viewport, deadline))
            .map_or(ResourceSeq(0), |frame| frame.frame.resource_updates);
        let (_, overlay) = self.drag_overlay.snapshot();
        overlay.map_or(frame, |overlay| {
            frame.max(overlay.image.frame.resource_updates)
        })
    }

    /// A drag overlay can pin an intermediate resource prefix of its own.
    pub fn can_batch_frame(&self, prefix: ResourceSeq) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|frame| frame.frame.resource_updates == prefix)
            && self.drag_overlay.snapshot().1.is_none()
    }

    /// A late publication needs a second render tick even when the
    /// document has gone idle and no new input will wake the window.
    pub fn has_pending_frame(&self) -> bool {
        self.pending.is_some()
    }

    /// Call at the render latch after applying the available resource prefix.
    pub fn adopt_latest(
        &mut self,
        viewport: Viewport,
        applied: ResourceSeq,
    ) -> Option<Adoption<'_>> {
        self.adopt_before(viewport, applied, None)
    }

    pub fn adopt_before(
        &mut self,
        viewport: Viewport,
        applied: ResourceSeq,
        deadline: Option<Instant>,
    ) -> Option<Adoption<'_>> {
        let ready = |frame: &CommittedFrame| {
            eligible(frame, viewport, deadline) && frame.frame.resource_updates <= applied
        };
        let previous = self
            .pending
            .take()
            .filter(|f| f.viewport.epoch >= viewport.epoch);
        let latest = self
            .mailbox
            .take_latest()
            .filter(|f| f.viewport.epoch >= viewport.epoch);
        let candidate = match latest {
            Some(frame) if ready(&frame) => frame,
            other => {
                // Keep a late or not-yet-uploaded frame for the next tick,
                // but let its ready predecessor reach the screen now.
                self.pending = other;
                match previous {
                    Some(frame) if ready(&frame) => frame,
                    waiting => {
                        self.pending = self.pending.take().or(waiting);
                        return None;
                    }
                }
            }
        };
        let mut frame = (*candidate).clone();
        self.scroll.latch(&mut frame.frame.property_trees.scrolls);
        // Preserve the previously latched overlay across document commits;
        // `latch_overlay` applies any newer overlay generation right after.
        frame.drag_overlay = self
            .current
            .as_ref()
            .and_then(|previous| previous.drag_overlay.clone());
        frame.debug = self
            .current
            .as_ref()
            .and_then(|previous| previous.debug.clone());
        self.presentation_dirty = true;
        let previous = self.current.replace(frame);
        let frame = self.current.as_ref().expect("candidate was adopted");
        let damage = match (&frame.frame.damage, previous.as_ref()) {
            (damage @ Damage::Rects { base, .. }, Some(previous))
                if *base == previous.id
                    && frame.viewport == previous.viewport
                    && frame.frame.property_trees.scrolls
                        == previous.frame.property_trees.scrolls =>
            {
                damage
            }
            _ => &Damage::Full,
        };
        if self.debug.get().contains(DebugOverlays::PAINT_FLASH) {
            match damage {
                Damage::Full => self.flash_births.push(oxreact_types::Rect::new(
                    0.0,
                    0.0,
                    frame.viewport.css.width,
                    frame.viewport.css.height,
                )),
                Damage::Rects { rects, .. } => self.flash_births.extend(rects.iter().copied()),
            }
        }
        Some(Adoption { frame, damage })
    }

    /// Publish input geometry for a frame after the render surface accepts it.
    /// A failed or skipped presentation leaves the previous geometry visible.
    pub fn mark_presented(&mut self) -> bool {
        let Some(frame) = &self.current else {
            return false;
        };
        if !std::mem::take(&mut self.presentation_dirty) {
            return false;
        }
        self.scroll.presented(&frame.frame.property_trees.scrolls);
        let mut snapshot = HitSnapshot::new(frame);
        snapshot.sampled_at = self.sampled_at;
        self.hit_snapshots.0.store(Some(Arc::new(snapshot)));
        true
    }
}
