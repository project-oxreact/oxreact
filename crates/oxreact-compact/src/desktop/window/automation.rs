// SPDX-License-Identifier: MIT
//! Window control hooks. All state is owned by the event loop. Replies
//! that depend on presentation follow the commit through the document worker.
use base64::{Engine, engine::general_purpose::STANDARD};
use oxreact_gpu::StaticRenderer;
use oxreact_paint::CommittedFrame;
use oxreact_types::{pack::runtime_hooks::RuntimeHooks, render::FrameTick};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    env,
    fs::OpenOptions,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use winit::event_loop::EventLoopProxy;

use super::{Event, Result, Task, message};
use crate::desktop::control::{self, Call, Sample, Server};

const LIMIT: usize = 8192;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Recording {
    adapter: String,
    frames: Vec<Value>,
    inputs: Vec<Value>,
    wheel_ns: Vec<u64>,
    dropped: usize,
}

pub(in crate::desktop) struct Automation {
    path: Option<PathBuf>,
    pub(super) scale: Option<f64>,
    pub(super) startup: Option<oxreact_gpu::StartupSpan>,
    control: Option<PathBuf>,
    server: Option<Server>,
    pub(super) disconnected: bool,
    start: Instant,
    recording: Recording,
    pub(super) interval: Option<Duration>,
    pub(super) target: Option<Instant>,
    pub(super) encode: Duration,
    waits: Vec<Wait>,
}

pub(super) struct Wait {
    call: Call,
    quiet: u64,
    frames: u64,
}

impl Wait {
    pub(super) fn new(call: Call) -> Option<Self> {
        let frames = if call.method == "frame.waitIdle" {
            match call.params.get("frames") {
                None => 2,
                Some(n) => match n.as_u64() {
                    Some(n @ 0..=120) => n.max(1),
                    _ => {
                        call.respond(Err("invalid idle frame count".into()));
                        return None;
                    }
                },
            }
        } else {
            1
        };
        Some(Self {
            call,
            quiet: 0,
            frames,
        })
    }
}

fn period(hz: &str) -> Result<Duration> {
    let hz = hz
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=1000).contains(n))
        .ok_or("OXREACT_FRAME_TIMELINE_HZ must be 1–1000")?;
    Ok(Duration::from_secs_f64(1.0 / f64::from(hz)))
}

impl Automation {
    pub(in crate::desktop) fn configure(
        policy: RuntimeHooks,
        control: Option<&Path>,
        scale: Option<f64>,
        startup: Option<oxreact_gpu::StartupSpan>,
    ) -> Result<Self> {
        let enabled = policy != RuntimeHooks::Disabled;
        let path = enabled
            .then(|| env::var_os("OXREACT_FRAME_TIMELINE"))
            .flatten()
            .map(PathBuf::from);
        let interval = path
            .as_ref()
            .and_then(|_| env::var_os("OXREACT_FRAME_TIMELINE_HZ"))
            .map(|hz| period(&hz.to_string_lossy()))
            .transpose()?;
        Ok(Self {
            path,
            startup,
            scale: scale.filter(|_| enabled && control.is_some()),
            control: control.filter(|_| enabled).map(Path::to_owned),
            server: None,
            disconnected: false,
            start: Instant::now(),
            recording: Recording::default(),
            interval,
            target: None,
            encode: Duration::from_millis(2),
            waits: vec![],
        })
    }

    pub(super) fn listen(
        &mut self,
        proxy: EventLoopProxy<Event>,
        gpu: &StaticRenderer,
    ) -> Result<bool> {
        if self.recording() {
            self.recording.adapter = gpu.adapter_name().into();
        }
        let Some(path) = self.control.take() else {
            return Ok(false);
        };
        let close = proxy.clone();
        self.server = Some(Server::start(
            &path,
            move |call| proxy.send_event(Event::Control(call)).is_ok(),
            move || {
                let _ = close.send_event(Event::Disconnected);
            },
        )?);
        Ok(true)
    }

    pub(super) fn recording(&self) -> bool {
        self.path.is_some()
    }

    /// Acknowledge valid input on enqueue. Waiting for presentation here
    /// serializes the driver's wheel/key cadence behind GPU work.
    pub(super) fn enqueue(mut call: Call, tasks: &mut Vec<Task>) {
        match call.method.as_str() {
            "input.pointer" | "input.key" | "input.wheel" | "input.ime" => {
                if let Err(error) = control::validate_input(&call.method, &call.params) {
                    call.respond(Err(error));
                    return;
                }
                if tasks.len() >= 4096 {
                    call.respond(Err("input queue full".into()));
                    return;
                }
                call.acknowledge();
            }
            _ => {}
        }
        tasks.push(Task::Control(call));
    }

    fn ns(&self, time: Instant) -> u64 {
        time.saturating_duration_since(self.start)
            .as_nanos()
            .min(u64::MAX as u128) as u64
    }

    pub(super) fn inputs(&mut self, samples: Vec<Sample>) {
        for sample in samples {
            if self.recording.inputs.len() >= LIMIT {
                self.recording.dropped += 1;
                continue;
            }
            let received = self.ns(sample.received);
            if sample.kind == "wheel" {
                self.recording.wheel_ns.push(received);
            }
            self.recording.inputs.push(json!({"request":sample.request,"kind":sample.kind,
                "receivedNs":received,"dispatchedNs":self.ns(sample.dispatched),"afterTick":sample.after_tick}));
        }
    }

    pub(super) fn record(
        &mut self,
        tick: FrameTick,
        frame: &CommittedFrame,
        times: [Instant; 4],
        uploads: Option<oxreact_gpu::UploadScope>,
        shown: bool,
        gpu: &StaticRenderer,
    ) {
        let Some(uploads) = uploads else { return };
        let uploads = uploads.finish();
        if self.recording.frames.len() >= LIMIT {
            self.recording.dropped += 1;
            return;
        }
        let [latch, latched, encoded, submitted] = times;
        if shown {
            self.encode = (self.encode * 3 + submitted.saturating_duration_since(latch)) / 4;
        }
        let publication = frame.publication;
        let tiles = gpu.tile_stats();
        // The full-scene path has no tiles. A wholly reused tiled frame
        // presents retained content without rasterizing a new scene.
        let rendered = shown && (tiles.reused == 0 || tiles.shifted != 0 || tiles.rasterized != 0);
        self.recording.frames.push(json!({
            "gpuUploadCount":uploads.count,"gpuUploadBytes":uploads.bytes,
            "sequence":tick.sequence,"epoch":tick.viewport.epoch,
            "vsyncNs":self.ns(tick.vsync),"deadlineNs":self.ns(tick.commit_deadline),
            "presentAtNs":self.ns(tick.present_at),"latchNs":self.ns(latch),"latchEndNs":self.ns(latched),
            "frameId":frame.id.0,"commitSequence":publication.map(|p|p.sequence),
            "paintStartNs":publication.map(|p|self.ns(p.paint_started)),"commitNs":publication.map(|p|self.ns(p.committed)),
            "encodeEndNs":self.ns(encoded),"submitNs":shown.then(||self.ns(submitted)),"rendered":rendered
        }));
    }

    pub(super) fn presented(
        &mut self,
        waits: Vec<Wait>,
        frame: &CommittedFrame,
        gpu: &mut StaticRenderer,
        at: Option<Instant>,
        idle: bool,
    ) -> bool {
        let mut pending = std::mem::take(&mut self.waits);
        pending.extend(waits);
        for mut wait in pending {
            if wait.call.received.elapsed() > Duration::from_secs(12) {
                wait.call.respond(Err("presentation timed out".into()));
                continue;
            }
            let Some(submitted) = at else {
                self.waits.push(wait);
                continue;
            };
            if wait.call.method == "frame.waitIdle" && !idle {
                wait.quiet = 0;
            } else {
                wait.quiet += 1;
            }
            if wait.quiet < wait.frames {
                self.waits.push(wait);
                continue;
            }
            let response = match wait.call.method.as_str() {
                "frame.screenshot" => capture(frame, gpu),
                "memory.sample" => Ok(control::memory(gpu)),
                "app.quit" => Ok(Value::Null),
                _ => Ok(
                    json!({"frameId":frame.id.0,"presentedAtMs":self.ns(submitted) as f64/1e6,
                    "commitSequence":frame.publication.map(|p|p.sequence)}),
                ),
            };
            wait.call.respond(response);
        }
        !self.waits.is_empty()
    }

    pub(super) fn finish(mut self) -> Result<()> {
        // Disconnected is sent after EOF or the final reply has flushed.
        // On an independent window close or fatal error the parent can still
        // hold stdin open. Use Server's cancellation path instead of joining
        // a reader that may still be blocked in the OS.
        let transport = match self.server.take() {
            Some(server) if self.disconnected => server.finish(),
            _ => Ok(()),
        };
        if let Some(path) = self.path {
            let mut file = OpenOptions::new();
            file.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                file.mode(0o600);
            }
            let file = file
                .open(&path)
                .map_err(|e| format!("frame timeline {}: {e}", path.display()))?;
            let mut writer = BufWriter::new(file);
            serde_json::to_writer(&mut writer, &self.recording).map_err(message)?;
            writer.flush().map_err(message)?;
        }
        transport
    }
}

fn capture(frame: &CommittedFrame, gpu: &mut StaticRenderer) -> Result<Value> {
    let pixels = gpu.render_cached_rgba(frame).map_err(message)?;
    let [w, h] = frame.viewport.device;
    let mut bytes = vec![];
    let mut encoder = png::Encoder::new(&mut bytes, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(message)?;
    writer.write_image_data(&pixels).map_err(message)?;
    writer.finish().map_err(message)?;
    Ok(json!({"pngBase64":STANDARD.encode(&bytes)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_hooks_ignore_every_recording_input() {
        let state = Automation::configure(
            RuntimeHooks::Disabled,
            Some(Path::new("socket")),
            Some(2.),
            None,
        )
        .unwrap();
        assert!(!state.recording());
        assert!(state.interval.is_none() && state.control.is_none() && state.scale.is_none());
    }

    #[test]
    fn timeline_is_created_once_and_records_only_input_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timeline.json");
        let create = || {
            let mut state =
                Automation::configure(RuntimeHooks::Disabled, None, None, None).unwrap();
            state.path = Some(path.clone());
            state
        };
        let mut state = create();
        state.inputs(vec![Sample {
            request: 7,
            kind: "wheel",
            received: state.start + Duration::from_millis(1),
            dispatched: state.start + Duration::from_millis(2),
            after_tick: 4,
        }]);
        state.finish().unwrap();
        assert!(create().finish().is_err());
        let recording: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(recording["wheelNs"], json!([1_000_000]));
        assert_eq!(
            recording["inputs"],
            json!([{
                "request":7, "kind":"wheel", "receivedNs":1_000_000,
                "dispatchedNs":2_000_000, "afterTick":4
            }])
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn interval_is_bounded_and_sample_storage_is_finite() {
        assert_eq!(period("60").unwrap(), Duration::from_nanos(16_666_667));
        for invalid in ["", "0", "1001", "NaN", "60.5"] {
            assert!(period(invalid).is_err());
        }
        let mut state = Automation::configure(RuntimeHooks::Disabled, None, None, None).unwrap();
        state.path = Some("test".into());
        let now = Instant::now();
        let sample = |request| Sample {
            request,
            kind: "wheel",
            received: now,
            dispatched: now,
            after_tick: 5,
        };
        state.inputs((0..=LIMIT as u32).map(sample).collect());
        assert_eq!(state.recording.inputs.len(), LIMIT);
        assert_eq!(state.recording.wheel_ns.len(), LIMIT);
        assert_eq!(state.recording.dropped, 1);
        assert_eq!(state.recording.inputs[0]["afterTick"], 5);
    }
}
