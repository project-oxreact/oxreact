// SPDX-License-Identifier: MIT
//! Paint, composite and hit-test a [`RootHost`]'s frames with the shared
//! Oxreact painter, compositor and GPU renderer, as the runtimes do.

use std::sync::{Arc, mpsc::Receiver};
use std::time::Instant;

use oxreact_compositor::{Compositor, FrameMailbox, HitSnapshots, Painter, ScrollOffsets};
use oxreact_gpu::StaticRenderer;
use oxreact_paint::{CommittedFrame, Hit};
use oxreact_types::render::{
    FrameFocus, FramePainter, FrameTick, ResourceMessage, ResourceSender, Viewport,
    resource_channel,
};
use oxreact_types::{DocumentId, Point};

use super::host::RootHost;

pub struct Scene {
    painter: Painter,
    compositor: Compositor,
    resources: Receiver<ResourceMessage>,
    hits: Arc<HitSnapshots>,
}

impl std::fmt::Debug for Scene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scene").finish_non_exhaustive()
    }
}

impl Scene {
    /// A scene and the resource stream its document engine writes to.
    pub fn new() -> (Self, ResourceSender) {
        let (sender, receiver) = resource_channel();
        let mailbox = Arc::new(FrameMailbox::default());
        let hits = Arc::new(HitSnapshots::default());
        let scroll = Arc::new(ScrollOffsets::default());
        let painter = Painter::new(mailbox.clone(), sender.clone())
            .with_hit_snapshots(hits.clone())
            .with_scroll_offsets(scroll.clone());
        let compositor = Compositor::new(mailbox, hits.clone()).with_scroll_offsets(scroll);
        (
            Self {
                painter,
                compositor,
                resources: receiver,
                hits,
            },
            sender,
        )
    }

    /// Paints the host's last layout and publishes it.
    pub fn commit(
        &mut self,
        host: &RootHost<'_>,
        tick: &FrameTick,
        window_active: bool,
    ) -> Result<(), String> {
        let (fragments, mirror) = host.snapshot();
        self.painter
            .commit_documents(
                tick,
                fragments,
                mirror,
                Default::default(),
                FrameFocus {
                    active_document: DocumentId::ROOT,
                    window_active,
                },
            )
            .map(|_| ())
            .map_err(|e| format!("paint: {e:?}"))
    }

    /// Adopts the latest committed frame, applying its resources to the GPU
    /// when there is one. Hit testing needs no GPU.
    pub fn adopt(
        &mut self,
        viewport: Viewport,
        mut gpu: Option<&mut StaticRenderer>,
    ) -> Result<(), String> {
        let prefix = self.compositor.latch_prefix(viewport, None);
        let applied = match gpu.as_deref_mut() {
            Some(gpu) => {
                let count = prefix
                    .0
                    .checked_sub(gpu.applied_resources().0)
                    .ok_or("stale resource prefix")?;
                let batch: Vec<_> = self.resources.try_iter().take(count as usize).collect();
                let applied = if self.compositor.can_batch_frame(prefix) && count > 1 {
                    gpu.apply_frame_resources(batch)
                } else {
                    gpu.apply_resources(batch)
                }
                .map_err(|e| e.to_string())?;
                if applied != prefix {
                    return Err("incomplete resource prefix".into());
                }
                applied
            }
            None => prefix,
        };
        let adoption = self
            .compositor
            .adopt_latest(viewport, applied)
            .ok_or("incomplete frame or resource stream")?;
        if let Some(gpu) = gpu {
            gpu.retire_resources(adoption.frame.frame.resource_updates)
                .map_err(|e| e.to_string())?;
        }
        self.compositor.latch_scroll();
        self.compositor.latch_animations(Instant::now());
        Ok(())
    }

    pub fn current(&self) -> Result<&CommittedFrame, String> {
        self.compositor
            .current()
            .ok_or_else(|| "no committed frame".into())
    }

    pub fn presented(&mut self) {
        self.compositor.mark_presented();
        // The native host does not scroll; scroll echoes are not consumed.
        let _ = self.compositor.take_scroll_echo();
    }

    /// The painter's hit test against the last committed frame.
    pub fn hit(&self, point: Point) -> Option<Hit> {
        let snapshot = self.hits.latest()?;
        oxreact_paint::hit_test(&snapshot, point)
    }
}
