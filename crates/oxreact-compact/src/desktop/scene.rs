// SPDX-License-Identifier: MIT
//! Keep the realm and painter on one thread. Only the render half and
//! committed data cross to the native event loop.

use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use oxreact_assets::Pack;
use oxreact_compact::CompactDocument;
use oxreact_compositor::{Compositor, FrameMailbox, HitSnapshots, Painter, ScrollOffsets};
use oxreact_gpu::{CanvasPixels, StaticRenderer};
use oxreact_paint::CommittedFrame;
use oxreact_types::{
    DocumentId, NodeId, ScrollOffset,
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
    id: NodeId,
    through: ResourceSeq,
    region: Option<([i32; 2], [u32; 2])>,
}

impl Readback {
    pub fn execute(self, gpu: &mut StaticRenderer) -> Result<CanvasPixels> {
        self.resources.apply(gpu, self.through, false)?;
        gpu.read_canvas(self.id, self.through, self.region)
            .map_err(message)
    }
}

impl Document {
    pub fn open(
        pack: Arc<Pack>,
        size: Size,
        read: impl Fn(Readback) -> Result<CanvasPixels> + 'static,
    ) -> Result<(Self, Scene)> {
        Self::open_with(pack, size, read, |_| {})
    }

    pub fn open_with(
        pack: Arc<Pack>,
        size: Size,
        read: impl Fn(Readback) -> Result<CanvasPixels> + 'static,
        configure: impl FnOnce(&oxreact_compact::bridge::Bridge),
    ) -> Result<(Self, Scene)> {
        let mut resources = None;
        let doc = CompactDocument::open_configured(
            pack,
            size.width,
            size.height,
            size.scale,
            None,
            |bridge| {
                configure(bridge);
                let receiver = bridge
                    .take_receiver()
                    .ok_or("resource stream already in use")?;
                let stream = Resources(Arc::new(Mutex::new(receiver)));
                resources = Some(stream.clone());
                bridge.set_canvas_reader(Box::new(move |id, through, region| {
                    read(Readback {
                        resources: stream.clone(),
                        id,
                        through,
                        region,
                    })
                }));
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

    pub fn commit(&mut self) -> Result<Viewport> {
        let bridge = self.doc.bridge();
        let last = bridge.tick();
        let now = Instant::now();
        let tick = FrameTick {
            sequence: last.sequence + 1,
            vsync: now,
            present_at: now + PERIOD,
            commit_deadline: now + Duration::from_millis(11),
            viewport: last.viewport,
        };
        bridge.set_tick(tick);
        self.doc.frame()?;
        bridge.layout()?;
        let focus = FrameFocus {
            active_document: DocumentId::ROOT,
            window_active: self.active,
        };
        bridge
            .with_snapshot(|fragments, mirror| {
                self.painter
                    .commit_documents(&tick, fragments, mirror, Default::default(), focus)
            })
            .map_err(|e| format!("paint: {e:?}"))?;
        Ok(tick.viewport)
    }

    pub fn sync_scroll(&self, offsets: &[ScrollOffset]) -> Result<()> {
        if !offsets.is_empty() {
            self.doc.bridge().sync_scroll(offsets)?;
            self.doc.pump()?;
        }
        Ok(())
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

    pub fn presented(&mut self) -> Vec<ScrollOffset> {
        self.compositor.mark_presented();
        self.compositor.take_scroll_echo()
    }
}
