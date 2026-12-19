// SPDX-License-Identifier: MIT
//! Keep the realm and painter on one thread. Only the render half and
//! committed data cross to the native event loop.

use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use oxreact_compact::{CompactDocument, PreparedPack};
use oxreact_compositor::{Compositor, FrameMailbox, HitSnapshots, Painter, ScrollOffsets};
use oxreact_gpu::{CanvasPixels, StaticRenderer};
use oxreact_paint::CommittedFrame;
use oxreact_types::{
    DocumentId, NodeId, ScrollOffset,
    pack::runtime_hooks::RuntimeHooks,
    render::{FrameFocus, FramePainter, FrameTick, ResourceMessage, ResourceSeq, Viewport},
};

use super::{Result, Size, input::Input, message};

pub(super) const PERIOD: Duration = Duration::from_nanos(16_666_667);

pub(super) struct Document {
    pub doc: CompactDocument,
    pub input: Input,
    painter: Painter,
    size: Size,
    pub active: bool,
    pub visible: bool,
}

pub(super) struct Scene {
    hits: Arc<HitSnapshots>,
    compositor: Compositor,
    resources: Resources,
    pub animating: bool,
}

/// The prefix is published only after all its messages have been enqueued.
/// A synchronous read can advance it before the first frame or between frames.
#[derive(Clone)]
struct Resources(Arc<Mutex<mpsc::Receiver<ResourceMessage>>>);

impl Resources {
    fn apply(
        &self,
        gpu: &mut StaticRenderer,
        through: ResourceSeq,
        whole_frame: bool,
    ) -> Result<ResourceSeq> {
        let count = through
            .0
            .checked_sub(gpu.applied_resources().0)
            .ok_or("stale resource prefix")?;
        let stream = self.0.lock().map_err(message)?;
        let batch = stream.try_iter().take(count as usize);
        let applied = if whole_frame && count > 1 {
            gpu.apply_frame_resources(batch)
        } else {
            gpu.apply_resources(batch)
        }
        .map_err(message)?;
        if applied != through {
            return Err("incomplete resource prefix".into());
        }
        Ok(applied)
    }
}

pub(super) struct Readback {
    resources: Resources,
    document: DocumentId,
    id: NodeId,
    through: ResourceSeq,
    region: Option<([i32; 2], [u32; 2])>,
}

impl Readback {
    pub fn execute(self, gpu: &mut StaticRenderer) -> Result<CanvasPixels> {
        self.resources.apply(gpu, self.through, false)?;
        gpu.read_document_canvas(self.document, self.id, self.through, self.region)
            .map_err(message)
    }
}

impl Document {
    pub fn open_with(
        pack: impl TryInto<PreparedPack, Error: std::fmt::Display>,
        size: Size,
        read: impl Fn(Readback) -> Result<CanvasPixels> + 'static,
        configure: impl FnOnce(&oxreact_compact::bridge::Bridge),
    ) -> Result<(Self, Scene)> {
        let _open = (cfg!(feature = "developer-tools")
            && RuntimeHooks::current() != RuntimeHooks::Disabled)
            .then(|| oxreact_gpu::StartupSpan::new("compact-open"));
        let mut resources = None;
        let doc = CompactDocument::open_prepared(
            pack.try_into().map_err(message)?,
            size.width,
            size.height,
            size.scale,
            None,
            |bridge, _pack| {
                #[cfg(feature = "app-runtime")]
                if let Some(dispatcher) = oxreact_compact::native_runtime::start(_pack)? {
                    bridge.set_native(dispatcher);
                }
                configure(bridge);
                let receiver = bridge
                    .take_receiver()
                    .ok_or("resource stream already in use")?;
                let stream = Resources(Arc::new(Mutex::new(receiver)));
                resources = Some(stream.clone());
                bridge.set_document_canvas_reader(Box::new(
                    move |document, id, through, region| {
                        read(Readback {
                            resources: stream.clone(),
                            document,
                            id,
                            through,
                            region,
                        })
                    },
                ));
                Ok(())
            },
        )?;
        let bridge = doc.bridge();
        let mailbox = Arc::new(FrameMailbox::default());
        let hits = Arc::new(HitSnapshots::default());
        let scroll = Arc::new(ScrollOffsets::default());
        let painter = Painter::new(mailbox.clone(), bridge.resources())
            .with_hit_snapshots(hits.clone())
            .with_scroll_offsets(scroll.clone());
        let scene = Scene {
            hits: hits.clone(),
            compositor: Compositor::new(mailbox, hits.clone()).with_scroll_offsets(scroll.clone()),
            resources: resources.ok_or("missing document resource stream")?,
            animating: false,
        };
        Ok((
            Self {
                doc,
                input: Input::new(hits, scroll),
                painter,
                size,
                active: true,
                visible: true,
            },
            scene,
        ))
    }

    pub fn resize(&mut self, size: Size) -> Result<()> {
        if size != self.size {
            self.doc.resize(size.width, size.height, size.scale)?;
            self.size = size;
        }
        Ok(())
    }

    pub fn window_state(&mut self, active: bool, visible: bool) -> Result<()> {
        if (active, visible) != (self.active, self.visible) {
            self.active = active;
            self.visible = visible;
            self.painter.reset_caret_blink(visible);
            self.doc.eval(&format!(
                "__oxreact.dispatchWindowState({active},{visible})"
            ))?;
        }
        Ok(())
    }

    #[cfg(feature = "developer-tools")]
    pub fn commit(&mut self) -> Result<Viewport> {
        self.commit_at(Instant::now(), PERIOD, Duration::from_millis(5))
            .map(|t| t.viewport)
    }

    pub fn commit_at(
        &mut self,
        vsync: Instant,
        interval: Duration,
        lead: Duration,
    ) -> Result<FrameTick> {
        let bridge = self.doc.bridge();
        let last = bridge.tick();
        // These are CPU document stages. Keep the separate window span,
        // GPU work and presentation event as the real startup endpoints.
        let first = cfg!(feature = "developer-tools")
            && last.sequence == 0
            && RuntimeHooks::current() != RuntimeHooks::Disabled;
        let phase = |name| first.then(|| oxreact_gpu::StartupSpan::new(name));
        let _commit = phase("compact-first-commit");
        let tick = FrameTick {
            sequence: last.sequence + 1,
            vsync,
            present_at: vsync + interval,
            commit_deadline: vsync + interval - lead,
            viewport: last.viewport,
        };
        bridge.set_tick(tick);
        let frame = phase("compact-first-frame-turn");
        self.doc.frame()?;
        drop(frame);
        let layout = phase("compact-first-layout");
        bridge.layout()?;
        drop(layout);
        let _paint = phase("compact-first-paint");
        let focus = FrameFocus {
            active_document: self.doc.focused_document()?,
            window_active: self.active,
        };
        bridge
            .with_documents(|fragments, mirror, documents| {
                self.painter
                    .commit_documents(&tick, fragments, mirror, documents, focus)
            })
            .map_err(|e| format!("paint: {e:?}"))?;
        Ok(tick)
    }

    pub fn sync_scroll(&mut self, offsets: &[ScrollOffset]) -> Result<()> {
        if !offsets.is_empty() {
            self.doc.bridge().sync_scroll(offsets)?;
            self.doc.pump()?;
        }
        self.input.reconcile(&self.doc)
    }

    pub fn next_frame(&self) -> Option<Instant> {
        let now = Instant::now();
        let animation = self
            .doc
            .bridge()
            .has_running_animations()
            .then_some(now + PERIOD);
        let tasks = self
            .doc
            .next_wake()
            .and_then(|wait| now.checked_add(wait.max(PERIOD)));
        [self.painter.next_caret_blink(), animation, tasks]
            .into_iter()
            .flatten()
            .min()
    }

    // Preserve the first failure while still executing the realm's teardown.
    pub fn finish<T>(self, outcome: Result<T>) -> Result<T> {
        let shutdown = self.doc.shutdown();
        let value = outcome?;
        shutdown?;
        Ok(value)
    }
}

impl Scene {
    /// DOM-only hit testing needs no GPU. Keep the resource queue intact
    /// until the first pixel request, which may happen many frames later.
    pub fn adopt(
        &mut self,
        viewport: Viewport,
        mut gpu: Option<&mut StaticRenderer>,
    ) -> Result<()> {
        let prefix = self.compositor.latch_prefix(viewport, None);
        let applied = match gpu.as_deref_mut() {
            Some(gpu) => {
                self.resources
                    .apply(gpu, prefix, self.compositor.can_batch_frame(prefix))?
            }
            None => prefix,
        };
        let adoption = self
            .compositor
            .adopt_latest(viewport, applied)
            .ok_or("incomplete frame or resource stream")?;
        // Readbacks can advance the GPU past the displayed frame. Only the
        // adopted frame tells us which older canvas versions are unreachable.
        if let Some(gpu) = gpu {
            gpu.retire_resources(adoption.frame.frame.resource_updates)
                .map_err(message)?;
        }
        self.compositor.latch_scroll();
        self.animating = self.compositor.latch_animations(Instant::now()).running;
        Ok(())
    }

    pub fn current(&self) -> Result<&CommittedFrame> {
        self.compositor
            .current()
            .ok_or_else(|| "no committed frame".into())
    }

    /// Compare consecutive presented hits, not the capture target. A
    /// captured pointer can intentionally differ for many idle frames.
    pub fn hit_under(
        &self,
        position: Option<oxreact_types::Point>,
    ) -> Option<oxreact_types::DocumentNode> {
        let point = position?;
        let hit = oxreact_paint::hit_test(self.hits.latest()?.as_ref(), point)?;
        Some(hit.document.node(hit.target))
    }

    pub fn presented(&mut self) -> Vec<ScrollOffset> {
        self.compositor.mark_presented();
        self.compositor.take_scroll_echo()
    }
}
