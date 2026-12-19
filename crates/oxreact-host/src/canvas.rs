// SPDX-License-Identifier: MIT

use std::{
    collections::HashMap,
    mem,
    sync::{Mutex, mpsc},
};

use oxreact_gpu::CanvasPixels;
use oxreact_types::{
    DocumentId, NodeId,
    render::{ResourceSender, ResourceSeq},
};

use crate::control::ReplyBudget;

#[derive(Debug)]
pub(crate) struct ReadCanvas {
    pub document: DocumentId,
    pub id: NodeId,
    pub through: ResourceSeq,
    pub region: Option<([i32; 2], [u32; 2])>,
    pub reply: mpsc::Sender<Result<CanvasPixels, String>>,
}

#[derive(Default)]
pub(crate) struct PendingCanvasRequests {
    state: Mutex<PendingCanvasState>,
}

#[derive(Default)]
struct PendingCanvasState {
    next_id: u64,
    replies: HashMap<u64, mpsc::Sender<Result<CanvasPixels, String>>>,
}

impl PendingCanvasRequests {
    fn register(&self, reply: mpsc::Sender<Result<CanvasPixels, String>>) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.next_id = state
            .next_id
            .checked_add(1)
            .expect("canvas request ID exhausted");
        let id = state.next_id;
        state.replies.insert(id, reply);
        id
    }

    fn complete(&self, id: u64) {
        self.state.lock().unwrap().replies.remove(&id);
    }

    pub(crate) fn fail_all(&self) {
        let replies = mem::take(&mut self.state.lock().unwrap().replies);
        for reply in replies.into_values() {
            let _ = reply.send(Err("document is shutting down".into()));
        }
    }
}

#[derive(Clone)]
pub(crate) struct Backend {
    resources: ResourceSender,
    pending: std::sync::Arc<PendingCanvasRequests>,
    send: std::sync::Arc<dyn Fn(ReadCanvas) -> bool + Send + Sync>,
    /// Bounds each readback; the renderer raises it on a software adapter,
    /// whose frames can hold the render thread longer than the fixed bound.
    budget: ReplyBudget,
}

impl Backend {
    pub fn new(
        resources: ResourceSender,
        pending: std::sync::Arc<PendingCanvasRequests>,
        budget: ReplyBudget,
        send: impl Fn(ReadCanvas) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            resources,
            pending,
            send: std::sync::Arc::new(send),
            budget,
        }
    }

    pub fn for_document(&self, resources: ResourceSender) -> Self {
        Self {
            resources,
            pending: self.pending.clone(),
            send: self.send.clone(),
            budget: self.budget.clone(),
        }
    }

    fn capture(
        &self,
        id: NodeId,
        region: Option<([i32; 2], [u32; 2])>,
    ) -> Result<CanvasPixels, String> {
        let through = self.resources.watermark();
        let (reply, response) = mpsc::channel();
        let request_id = self.pending.register(reply.clone());
        if !(self.send)(ReadCanvas {
            document: self.resources.document(),
            id,
            through,
            region,
            reply,
        }) {
            self.pending.complete(request_id);
            return Err("canvas render thread closed".into());
        }
        // Shutdown answers every pending readback (`fail_all`), so a long
        // software budget never holds a closing document.
        let limit = self.budget.readback();
        let result = response.recv_timeout(limit).map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => format!(
                "canvas readback timed out after {} s",
                limit.as_secs_f64().ceil()
            ),
            mpsc::RecvTimeoutError::Disconnected => "canvas render thread closed".to_owned(),
        });
        self.pending.complete(request_id);
        result?
    }
}

impl oxreact_js::CanvasBackend for Backend {
    fn readback(
        &mut self,
        canvas: NodeId,
        origin: [i32; 2],
        size: [u32; 2],
    ) -> Result<Vec<u8>, String> {
        Ok(self.capture(canvas, Some((origin, size)))?.rgba)
    }

    fn encode(
        &mut self,
        canvas: NodeId,
        mime: &str,
        quality: Option<f64>,
    ) -> Result<Vec<u8>, String> {
        let pixels = self.capture(canvas, None)?;
        pixels.encode(mime, quality)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageFormat;

    fn backend(
        budget: ReplyBudget,
        pending: std::sync::Arc<PendingCanvasRequests>,
        send: impl Fn(ReadCanvas) -> bool + Send + Sync + 'static,
    ) -> Backend {
        Backend::new(
            oxreact_types::render::resource_channel().0,
            pending,
            budget,
            send,
        )
    }

    #[test]
    fn a_readback_slower_than_a_poll_arrives_and_a_raised_budget_reaches_every_document() {
        let budget = ReplyBudget::default();
        let backend = backend(budget.clone(), Default::default(), |request| {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let _ = request.reply.send(Ok(CanvasPixels {
                    size: [1, 1],
                    rgba: vec![1, 2, 3, 4],
                }));
            });
            true
        });
        let child = backend.for_document(oxreact_types::render::resource_channel().0);
        assert_eq!(
            child.capture(NodeId::from_raw(1), None).unwrap().rgba,
            [1, 2, 3, 4]
        );
        assert_eq!(child.budget.readback(), crate::control::REQUEST_TIMEOUT);
        budget.allow_frames_of(std::time::Duration::from_secs(45));
        assert_eq!(child.budget.readback(), std::time::Duration::from_secs(57));
    }

    #[test]
    fn shutdown_cancels_a_readback_waiting_on_a_software_budget() {
        let budget = ReplyBudget::default();
        budget.allow_frames_of(std::time::Duration::from_secs(120));
        let pending = std::sync::Arc::new(PendingCanvasRequests::default());
        let held = std::sync::Arc::new(Mutex::new(Vec::new()));
        let holding = std::sync::Arc::clone(&held);
        let backend = backend(budget, std::sync::Arc::clone(&pending), move |request| {
            holding.lock().unwrap().push(request);
            true
        });
        let started = std::time::Instant::now();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            pending.fail_all();
        });
        let error = backend.capture(NodeId::from_raw(1), None).unwrap_err();
        stopper.join().unwrap();
        assert_eq!(error, "document is shutting down");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(held.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_closed_render_thread_fails_the_readback_at_once() {
        let backend = backend(ReplyBudget::default(), Default::default(), |_| false);
        assert_eq!(
            backend.capture(NodeId::from_raw(1), None).unwrap_err(),
            "canvas render thread closed"
        );
    }

    #[test]
    fn shutdown_fails_every_pending_canvas_reply() {
        let pending = PendingCanvasRequests::default();
        let (reply, response) = mpsc::channel();
        let request = pending.register(reply);

        pending.fail_all();

        assert!(matches!(
            response.recv().unwrap(),
            Err(error) if error == "document is shutting down"
        ));
        pending.complete(request);
        assert!(pending.state.lock().unwrap().replies.is_empty());
    }

    #[test]
    fn canvas_encodings_round_trip_pixels_and_fall_back_to_png() {
        let pixels = || CanvasPixels {
            size: [16, 16],
            rgba: [202, 102, 48, 128].repeat(256),
        };
        for (mime, format, expected) in [
            ("image/png", ImageFormat::Png, [202, 102, 48, 128]),
            ("image/webp", ImageFormat::WebP, [202, 102, 48, 128]),
            ("image/unsupported", ImageFormat::Png, [202, 102, 48, 128]),
            ("image/jpeg", ImageFormat::Jpeg, [101, 51, 24, 255]),
        ] {
            let bytes = pixels().encode(mime, Some(1.0)).unwrap();
            assert_eq!(image::guess_format(&bytes).unwrap(), format);
            let decoded = image::load_from_memory(&bytes).unwrap().into_rgba8();
            assert_eq!(decoded.dimensions(), (16, 16));
            let tolerance = if format == ImageFormat::Jpeg { 2 } else { 0 };
            for (actual, expected) in decoded.get_pixel(8, 8).0.into_iter().zip(expected) {
                assert!(
                    actual.abs_diff(expected) <= tolerance,
                    "{mime}: {actual} != {expected}"
                );
            }
        }
    }
}
