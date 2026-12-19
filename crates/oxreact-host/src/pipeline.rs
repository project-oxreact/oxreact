// SPDX-License-Identifier: MIT

use std::{
    sync::{Arc, mpsc},
    time::Instant,
};

use oxreact_compositor::{
    Compositor, DragOverlaySlot, FrameMailbox, HitSnapshots, Painter, ScrollOffsets,
};
use oxreact_gpu::StaticRenderer;
use oxreact_js::document::{DocumentError, DocumentTask, InputResult};
use oxreact_paint::{CommittedFrame, Damage, HitSnapshot};
use oxreact_types::{
    host::InputTask,
    render::{FrameId, FrameTick, ResourceMessage, ResourceSender, resource_channel},
};
use winit::dpi::PhysicalPosition;

use crate::canvas::{Backend, PendingCanvasRequests, ReadCanvas};
use crate::{HostError, failure, input::PresentedMouse, wheel::InputQueue};

pub(crate) fn deliver_canvas_losses(
    renderer: &mut StaticRenderer,
    tasks: &mpsc::Sender<DocumentTask>,
) {
    for target in renderer.take_lost_canvases() {
        let _ = tasks.send(DocumentTask::CanvasLost(target));
    }
}

pub(crate) enum StartupReplay {
    Disabled,
    UntilFirstPresent,
}

pub(crate) fn connect(
    startup: StartupReplay,
) -> (DocumentPipeline, RenderPipeline, Arc<HitSnapshots>) {
    connect_with(startup, Arc::default())
}

/// [`connect`] with the window's developer overlay state, which both threads
/// read.
pub(crate) fn connect_with(
    startup: StartupReplay,
    overlays: Arc<oxreact_types::render::DebugOverlayState>,
) -> (DocumentPipeline, RenderPipeline, Arc<HitSnapshots>) {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, receiver) = resource_channel();
    let hits = Arc::new(HitSnapshots::default());
    let scroll = Arc::new(ScrollOffsets::default());
    let drag_overlay = Arc::new(DragOverlaySlot::default());
    let document = DocumentPipeline {
        painter: Painter::new(mailbox.clone(), sender.clone())
            .with_scroll_offsets(Arc::clone(&scroll))
            .with_hit_snapshots(Arc::clone(&hits))
            .with_drag_overlay(Arc::clone(&drag_overlay))
            .with_debug_overlays(Arc::clone(&overlays)),
        resources: sender,
        canvas: None,
        pending_canvas: Arc::new(PendingCanvasRequests::default()),
    };
    let render = RenderPipeline {
        compositor: Compositor::new(mailbox, Arc::clone(&hits))
            .with_scroll_offsets(Arc::clone(&scroll))
            .with_drag_overlay(drag_overlay)
            .with_debug_overlays(overlays),
        hits: Arc::clone(&hits),
        mouse: PresentedMouse::default(),
        receiver,
        startup_resources: match startup {
            StartupReplay::Disabled => None,
            StartupReplay::UntilFirstPresent => Some(Vec::new()),
        },
        bars: crate::scrollbar_input::ScrollbarInput::new(Arc::clone(&scroll)),
        input: InputQueue::new(scroll),
    };
    (document, render, hits)
}

pub(crate) struct DocumentPipeline {
    pub painter: Painter,
    pub resources: ResourceSender,
    pub canvas: Option<Backend>,
    pending_canvas: Arc<PendingCanvasRequests>,
}

impl DocumentPipeline {
    pub fn pending_canvas(&self) -> Arc<PendingCanvasRequests> {
        Arc::clone(&self.pending_canvas)
    }

    /// Reads canvases back through `send`, each within `budget`'s readback
    /// bound.
    pub fn with_canvas(
        mut self,
        budget: crate::control::ReplyBudget,
        send: impl Fn(ReadCanvas) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.canvas = Some(Backend::new(
            self.resources.clone(),
            Arc::clone(&self.pending_canvas),
            budget,
            send,
        ));
        self
    }
}

pub(crate) struct RenderPipeline {
    compositor: Compositor,
    hits: Arc<HitSnapshots>,
    mouse: PresentedMouse,
    receiver: mpsc::Receiver<ResourceMessage>,
    /// Resources drained before the first frame presents, retained briefly so
    /// a pre-first-frame GPU backend fallback can replay them onto a new device.
    startup_resources: Option<Vec<ResourceMessage>>,
    pub input: InputQueue,
    bars: crate::scrollbar_input::ScrollbarInput,
}

pub(crate) struct LatchedFrame<'a> {
    pub frame: &'a CommittedFrame,
    pub changed: bool,
    pub animating: bool,
    /// The earlier frame this adoption shows pixel for pixel: the document
    /// found no damage since that commit, and the compositor latched the same
    /// scroll offsets onto both.
    pub repaints: Option<FrameId>,
}

impl LatchedFrame<'_> {
    /// Whether the scene rendered for `rendered` already shows this frame, so
    /// encoding it again would draw the same pixels. Compositor animations are
    /// sampled here, outside the document's damage, so a frame that animates,
    /// or one shown after a frame that did, is always drawn.
    pub fn shows_rendered(&self, rendered: Option<FrameId>, rendered_animating: bool) -> bool {
        !self.changed
            && !self.animating
            && !rendered_animating
            && self.repaints.is_some()
            && self.repaints == rendered
    }
}

#[derive(Default)]
pub(crate) struct Presentation {
    pub published_hits: bool,
    pub scrolled: bool,
    pub boundary_updated: bool,
}

impl RenderPipeline {
    pub fn has_pending_frame(&self) -> bool {
        self.compositor.has_pending_frame()
    }

    pub fn clear_startup_resources(&mut self) {
        self.startup_resources = None;
    }

    pub fn replay_startup_resources(&self, renderer: &mut StaticRenderer) -> Result<(), HostError> {
        if let Some(resources) = &self.startup_resources
            && !resources.is_empty()
        {
            renderer
                .apply_resources(resources.iter().cloned())
                .map_err(|error| failure("GpuError", error))?;
        }
        Ok(())
    }

    pub fn read_canvas(
        &mut self,
        renderer: &mut StaticRenderer,
        request: ReadCanvas,
        tasks: Option<&mpsc::Sender<DocumentTask>>,
    ) {
        let pending = request
            .through
            .0
            .saturating_sub(renderer.applied_resources().0);
        // ResourceSender publishes its watermark after enqueuing. The
        // captured prefix is already readable, even while the document is
        // blocked inside its readback call and has no committed frame.
        let batch: Vec<ResourceMessage> = self.receiver.try_iter().take(pending as usize).collect();
        if let Some(log) = &mut self.startup_resources {
            log.extend(batch.iter().cloned());
        }
        let pixels = renderer
            .apply_resources(batch)
            .and_then(|_| {
                renderer.read_document_canvas(
                    request.document,
                    request.id,
                    request.through,
                    request.region,
                )
            })
            .map_err(|error| error.to_string());
        let _ = request.reply.send(pixels);
        if let Some(tasks) = tasks {
            deliver_canvas_losses(renderer, tasks);
        }
    }

    /// Adopt the newest commit without a renderer, for tests that compare
    /// what the painter built. It drains the resource stream, so a renderer
    /// that needs the resources must not follow.
    #[cfg(test)]
    pub(crate) fn adopt_without_renderer(
        &mut self,
        viewport: oxreact_types::render::Viewport,
    ) -> Option<&CommittedFrame> {
        let applied = self
            .receiver
            .try_iter()
            .last()
            .map(|message| message.seq)
            .unwrap_or_default();
        self.compositor.adopt_latest(viewport, applied)?;
        self.compositor.current()
    }

    pub fn current(&self) -> Option<&CommittedFrame> {
        self.compositor.current()
    }

    /// Brings the current frame's developer-overlay view up to date with the
    /// mask, for a render that no frame tick asked for.
    pub fn latch_debug(&mut self, now: Instant) {
        self.compositor.latch_debug(now);
    }

    pub fn mark_presented(
        &mut self,
        tick: u64,
        time: Instant,
        tasks: &mpsc::Sender<DocumentTask>,
    ) -> Result<Presentation, HostError> {
        if !self.compositor.mark_presented() {
            return Ok(Presentation::default());
        }
        let offsets = self.compositor.take_scroll_echo();
        let scrolled = !offsets.is_empty();
        if scrolled {
            tasks
                .send(DocumentTask::ScrollSync {
                    frame: self.compositor.current().unwrap().id,
                    tick,
                    offsets: offsets.into_boxed_slice(),
                })
                .map_err(|_| failure("DocumentError", "document thread closed"))?;
        }
        let snapshot = self
            .hits
            .latest()
            .expect("a presentation published its hits");
        let bar_changed = self.bars.presented(&snapshot);
        let (hover, press) = self.bars.targets();
        self.compositor.set_scrollbar_targets(hover, press);
        let boundary = if press.is_some() {
            None
        } else {
            self.mouse.boundary_update(&snapshot, time)
        };
        let boundary_updated = boundary.is_some() || bar_changed;
        if let Some(task) = boundary {
            self.input.dispatch(tasks, task, Some(snapshot), None)?;
        }
        Ok(Presentation {
            published_hits: true,
            scrolled,
            boundary_updated,
        })
    }

    pub fn dispatch_input(
        &mut self,
        tasks: &mpsc::Sender<DocumentTask>,
        mut task: InputTask,
        mouse: Option<PhysicalPosition<f64>>,
        snapshot: Option<Arc<HitSnapshot>>,
        decision: Option<mpsc::Sender<Result<InputResult, DocumentError>>>,
    ) -> Result<(), HostError> {
        if matches!(task.input, oxreact_types::host::Input::Pointer { .. })
            && let Some(hits) = snapshot.clone().or_else(|| self.hits.latest())
        {
            let outside_menu = hits
                .regions
                .active_menu
                .is_some_and(|menu| menu != task.document);
            let deliver = outside_menu || self.bars.pointer(&mut task, mouse.is_some(), &hits);
            let (hover, pressed) = self.bars.targets();
            self.compositor.set_scrollbar_targets(hover, pressed);
            if !deliver {
                return Ok(());
            }
        }
        self.mouse.record(&mut task, mouse);
        self.input.dispatch(tasks, task, snapshot, decision)
    }

    pub fn adopt(
        &mut self,
        renderer: &mut StaticRenderer,
        tick: FrameTick,
        paced: bool,
    ) -> Result<Option<LatchedFrame<'_>>, HostError> {
        let viewport = tick.viewport;
        let deadline = (paced
            && self
                .current()
                .is_some_and(|frame| frame.viewport == viewport))
        .then_some(tick.commit_deadline);
        let prefix = self.compositor.latch_prefix(viewport, deadline);
        let count = prefix.0.saturating_sub(renderer.applied_resources().0);
        let batch = self.receiver.try_iter().take(count as usize);
        let applied = if let Some(log) = &mut self.startup_resources {
            let batch: Vec<_> = batch.collect();
            log.extend(batch.iter().cloned());
            renderer.apply_resources(batch)
        } else if count > 1 && self.compositor.can_batch_frame(prefix) {
            renderer.apply_frame_resources(batch)
        } else {
            renderer.apply_resources(batch)
        }
        .map_err(|error| failure("GpuError", error))?;
        let mut repaints = None;
        if let Some(adoption) = self.compositor.adopt_before(viewport, applied, deadline) {
            renderer
                .retire_resources(adoption.frame.frame.resource_updates)
                .map_err(|error| failure("GpuError", error))?;
            if let Damage::Rects { base, rects } = adoption.damage
                && rects.is_empty()
            {
                repaints = Some(*base);
            }
        }
        if self
            .current()
            .is_none_or(|frame| frame.viewport != viewport)
        {
            return Ok(None);
        }
        let repeat = self
            .hits
            .latest()
            .is_some_and(|snapshot| self.bars.repeat(&snapshot, tick.vsync));
        let scrolled = self.compositor.latch_scroll();
        let animation = self.compositor.latch_animations(tick.vsync);
        let overlay_changed = self.compositor.latch_overlay(applied);
        Ok(self.current().map(|frame| LatchedFrame {
            frame,
            changed: scrolled || animation.changed || overlay_changed,
            animating: animation.running || repeat,
            repaints,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use oxreact_layout::StaticDocument;
    use oxreact_types::{
        Point, Size,
        engine::{DocumentEngine, FrameInput},
        host::{Input, PointerKind},
        render::FramePainter,
    };
    use winit::event::{DeviceId, WindowEvent};

    use super::*;
    use crate::{control, input::InputRouter};

    #[test]
    fn only_window_startup_keeps_a_resource_replay_log() {
        let (_, headless, _) = connect(StartupReplay::Disabled);
        assert!(headless.startup_resources.is_none());
        let (_, mut window, _) = connect(StartupReplay::UntilFirstPresent);
        assert!(window.startup_resources.is_some());
        window.clear_startup_resources();
        assert!(window.startup_resources.is_none());
    }

    #[test]
    fn an_unchanged_commit_shows_the_scene_already_rendered() {
        let (mut document, mut render, _) = connect(StartupReplay::Disabled);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-control.oxpak");
        let pack = crate::document::open_pack(&fixture).unwrap();
        let url = url::Url::parse("http://oxreact.invalid/").unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, document.resources.clone()).unwrap();
        let viewport = |epoch, width| oxreact_types::render::Viewport {
            css: Size {
                width,
                height: 60.0,
            },
            device: [width as u32, 60],
            scale: 1.0,
            epoch,
        };
        let mut commit = |viewport| {
            let tick = crate::static_tick(viewport);
            engine
                .update_layout(&FrameInput {
                    tick,
                    media: Default::default(),
                    scroll: Default::default(),
                })
                .unwrap();
            let (tree, mirror) = engine.snapshot();
            let id = document.painter.commit(&tick, tree, mirror).unwrap();
            (tick, id)
        };
        let latch = |render: &mut RenderPipeline, tick: FrameTick| {
            let latched = render
                .compositor
                .adopt_latest(tick.viewport, document.resources.watermark())
                .map(|adoption| match adoption.damage {
                    Damage::Rects { base, rects } if rects.is_empty() => Some(*base),
                    _ => None,
                })
                .unwrap();
            let frame = render.compositor.current().unwrap();
            LatchedFrame {
                frame,
                changed: false,
                animating: false,
                repaints: latched,
            }
            .shows_rendered(Some(FrameId(frame.id.0 - 1)), false)
        };

        let (first, first_id) = commit(viewport(1, 80.0));
        assert!(
            !latch(&mut render, first),
            "the first frame has nothing to reuse"
        );
        let (second, second_id) = commit(viewport(1, 80.0));
        assert_eq!(second_id.0, first_id.0 + 1);
        assert!(latch(&mut render, second), "an identical commit repaints");
        let (resized, _) = commit(viewport(2, 90.0));
        assert!(!latch(&mut render, resized), "a new viewport renders again");

        let frame = render.compositor.current().unwrap();
        let unchanged = LatchedFrame {
            frame,
            changed: false,
            animating: false,
            repaints: Some(first_id),
        };
        assert!(unchanged.shows_rendered(Some(first_id), false));
        assert!(!unchanged.shows_rendered(Some(second_id), false));
        assert!(!unchanged.shows_rendered(Some(first_id), true));
        assert!(
            !LatchedFrame {
                animating: true,
                ..unchanged
            }
            .shows_rendered(Some(first_id), false)
        );
        assert!(
            !LatchedFrame {
                changed: true,
                frame,
                animating: false,
                repaints: Some(first_id),
            }
            .shows_rendered(Some(first_id), false)
        );
    }

    #[test]
    fn held_button_repeats_on_the_frame_clock_and_blur_releases_capture() {
        use oxreact_types::{engine::ScrollbarTheme, fragment::FragmentKind};
        use std::time::Duration;
        let (mut document, mut render, hits) = connect(StartupReplay::Disabled);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-control.oxpak");
        let pack = crate::document::open_pack(&fixture).unwrap();
        let mut engine = StaticDocument::from_pack(
            &pack,
            url::Url::parse("http://oxreact.invalid/").unwrap(),
            document.resources.clone(),
        )
        .unwrap()
        .with_visible_scrollbars(true);
        let viewport = oxreact_types::render::Viewport {
            css: Size {
                width: 160.,
                height: 120.,
            },
            device: [160, 120],
            scale: 1.,
            epoch: 1,
        };
        let tick = crate::static_tick(viewport);
        let mut input = FrameInput {
            tick,
            media: Default::default(),
            scroll: Default::default(),
        };
        input.media.scrollbars.theme = ScrollbarTheme::Fluent;
        engine.update_layout(&input).unwrap();
        let (tree, mirror) = engine.snapshot();
        let mut tree = tree.clone();
        let owner = tree
            .nodes
            .values_mut()
            .find(|n| n.kind != FragmentKind::Viewport && n.style.box_paint.scrollbars.is_some())
            .unwrap();
        let owner_id = owner.id;
        // Give the fixture enough button travel to exercise multiple repeats.
        let scroll = owner.scroll.as_mut().unwrap();
        scroll.scrollport.size.height = 100.;
        scroll.content.size.height = 500.;
        let point = Point {
            x: scroll.scrollport.max_x() + 5.,
            y: scroll.scrollport.max_y() - 6.,
        };
        let commit = |render: &mut RenderPipeline, doc: &mut DocumentPipeline, tree: &_| {
            doc.painter.commit(&tick, tree, mirror).unwrap();
            render
                .compositor
                .adopt_latest(viewport, doc.resources.watermark())
                .unwrap();
        };
        commit(&mut render, &mut document, &tree);
        // Keep the receiver alive for real dispatch and presented scroll echoes.
        let (tasks, received) = mpsc::channel();
        let now = tick.vsync;
        render.mark_presented(1, now, &tasks).unwrap();
        let snapshot = hits.latest().unwrap();
        let hit = snapshot.scrollbar_at(point).unwrap();
        assert_eq!(
            hit.part,
            Some(oxreact_types::fragment::ScrollbarPart::EndIncrement)
        );
        let id = hit.node.owner;
        let mut router = InputRouter::default();
        let mut press = |render: &mut RenderPipeline| {
            let snap = hits.latest().unwrap();
            let task = router.synthetic(
                control::Request::Pointer(control::Pointer {
                    kind: control::PointerKind::Down,
                    x: point.x,
                    y: point.y,
                    button: 0,
                    buttons: 1,
                    modifiers: 0,
                    pointer_id: 1,
                    click_count: None,
                }),
                now,
                viewport,
                Some(&snap),
            );
            render
                .dispatch_input(&tasks, task, router.mouse_position(), Some(snap), None)
                .unwrap();
        };
        press(&mut render);
        let advance = |render: &mut RenderPipeline, ms| {
            let at = now + Duration::from_millis(ms);
            render.bars.repeat(&hits.latest().unwrap(), at);
            render.compositor.latch_scroll();
            render.compositor.latch_animations(at);
            render.mark_presented(ms, at, &tasks).unwrap();
            hits.latest()
                .unwrap()
                .scrolls
                .iter()
                .find(|n| n.owner == id)
                .unwrap()
                .initial_offset
                .y
        };
        assert_eq!(advance(&mut render, 1), 40.);
        assert_eq!(advance(&mut render, 200), 40.);
        assert_eq!(advance(&mut render, 270), 56.);
        assert_eq!(advance(&mut render, 330), 104.);
        let snap = hits.latest().unwrap();
        let cancel = router
            .event(
                &WindowEvent::Focused(false),
                now + Duration::from_millis(340),
                Some(viewport),
                Some(&snap),
            )
            .unwrap();
        render
            .dispatch_input(&tasks, cancel, router.mouse_position(), Some(snap), None)
            .unwrap();
        assert!(render.bars.targets().1.is_none());
        assert_eq!(advance(&mut render, 500), 104.);
        assert!(
            received
                .try_iter()
                .any(|task| matches!(task, DocumentTask::ScrollSync { .. }))
        );

        // Removing only the bar from a new document commit cancels its grab.
        let snap = hits.latest().unwrap();
        let down = router.synthetic(
            control::Request::Pointer(control::Pointer {
                kind: control::PointerKind::Down,
                x: point.x,
                y: point.y,
                button: 0,
                buttons: 1,
                modifiers: 0,
                pointer_id: 1,
                click_count: None,
            }),
            now + Duration::from_millis(510),
            viewport,
            Some(&snap),
        );
        render
            .dispatch_input(&tasks, down, router.mouse_position(), Some(snap), None)
            .unwrap();
        assert!(render.bars.targets().1.is_some());
        tree.generation = 0;
        Arc::make_mut(&mut tree.nodes.get_mut(&owner_id).unwrap().style)
            .box_paint
            .scrollbars = None;
        commit(&mut render, &mut document, &tree);
        render
            .mark_presented(520, now + Duration::from_millis(520), &tasks)
            .unwrap();
        assert!(render.bars.targets().1.is_none());
    }

    #[test]
    fn scroll_presentation_reports_one_boundary_change_at_the_stationary_mouse() {
        let (mut document, mut render, hits) = connect(StartupReplay::Disabled);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-control.oxpak");
        let pack = crate::document::open_pack(&fixture).unwrap();
        let url = url::Url::parse("http://oxreact.invalid/").unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, document.resources.clone()).unwrap();
        let viewport = oxreact_types::render::Viewport {
            css: Size {
                width: 80.0,
                height: 60.0,
            },
            device: [160, 120],
            scale: 2.0,
            epoch: 1,
        };
        let tick = crate::static_tick(viewport);
        engine
            .update_layout(&FrameInput {
                tick,
                media: Default::default(),
                scroll: Default::default(),
            })
            .unwrap();
        let (tree, mirror) = engine.snapshot();
        document.painter.commit(&tick, tree, mirror).unwrap();
        render
            .compositor
            .adopt_latest(viewport, document.resources.watermark())
            .unwrap();
        let (tasks, received) = mpsc::channel();
        let now = Instant::now();
        assert!(
            !render
                .mark_presented(1, now, &tasks)
                .unwrap()
                .boundary_updated
        );
        let first_hit = hits.latest().unwrap();
        let mut input = InputRouter::default();
        let movement = input
            .event(
                &WindowEvent::CursorMoved {
                    device_id: DeviceId::dummy(),
                    position: PhysicalPosition::new(16.0, 20.0),
                },
                now,
                Some(viewport),
                Some(&first_hit),
            )
            .unwrap();
        let before = movement.target;
        render
            .dispatch_input(
                &tasks,
                movement,
                input.mouse_position(),
                Some(first_hit.clone()),
                None,
            )
            .unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            DocumentTask::Input { .. }
        ));

        let wheel = input.synthetic(
            control::Request::Wheel(control::Wheel {
                x: 8.0,
                y: 10.0,
                dx: 0.0,
                dy: 20.0,
                modifiers: 0,
            }),
            now,
            viewport,
            Some(&first_hit),
        );
        render
            .dispatch_input(
                &tasks,
                wheel,
                input.mouse_position(),
                Some(first_hit.clone()),
                None,
            )
            .unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            DocumentTask::Input { .. }
        ));
        assert!(render.compositor.latch_scroll());
        assert!(Arc::ptr_eq(&first_hit, &hits.latest().unwrap()));
        assert!(received.try_recv().is_err());

        let presented = render.mark_presented(2, now, &tasks).unwrap();
        assert!(presented.scrolled && presented.boundary_updated);
        let scrolled_hit = hits.latest().unwrap();
        assert_eq!(first_hit.frame, scrolled_hit.frame);
        assert!(matches!(
            received.try_recv().unwrap(),
            DocumentTask::ScrollSync { .. }
        ));
        let DocumentTask::Input {
            task, reply: None, ..
        } = received.try_recv().unwrap()
        else {
            panic!("expected a one-way boundary update");
        };
        let point = Point { x: 8.0, y: 10.0 };
        assert_eq!(
            task.target,
            oxreact_paint::hit_test(&scrolled_hit, point)
                .unwrap()
                .target
        );
        assert_ne!(task.target, before);
        assert_eq!(task.related, before);
        assert_eq!(task.time, now);
        assert!(matches!(task.input, Input::Pointer {
            kind: PointerKind::Move, boundary_update: true, css, button: -1, buttons: 0, samples, ..
        } if css == point && samples.is_empty()));
        assert!(
            !render
                .mark_presented(2, now, &tasks)
                .unwrap()
                .boundary_updated
        );
        assert!(received.try_recv().is_err());
    }
}
