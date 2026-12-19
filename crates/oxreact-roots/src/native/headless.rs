// SPDX-License-Identifier: MIT
//! Scripted, windowless sessions of the native host: the same input path
//! as the window (the painter's hit test, the native input controller),
//! frames committed through the compositor, and screenshots from the
//! headless GPU renderer. A session also logs every input message with its
//! target as a document path, so `react-trace.mjs --input-log` can replay
//! the identical messages through oxreact-dom's own controller.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oxreact_assets::Pack;
use oxreact_gpu::{AdapterPreference, StaticRenderer};
use oxreact_types::{NodeId, Point};
use serde::{Deserialize, Serialize};

use super::host::{RootHost, Timing};
use super::scene::Scene;
use super::ua::{Modifiers, PointerKind};
use crate::ir::Program;
use crate::{Checkpoint, Script, Step, Trace, to_hex};

/// One input message as the host's controller received it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Message {
    Pointer {
        kind: PointerKind,
        /// Child positions from the document to the hit node; None for no hit.
        target: Option<String>,
        x: f32,
        y: f32,
        button: i16,
        buttons: u16,
    },
    Key {
        down: bool,
        key: String,
        code: String,
        #[serde(default)]
        modifiers: Modifiers,
    },
    Checkpoint {
        name: String,
    },
    Unmount,
}

#[derive(Debug, Serialize)]
pub struct Recording {
    pub trace: Trace,
    pub input: Vec<Message>,
    pub screenshots: Vec<PathBuf>,
    pub timing: Timing,
    pub stats: crate::runtime::Stats,
    pub frames: u64,
}

pub struct Session<'p> {
    pub host: RootHost<'p>,
    scene: Scene,
    gpu: Option<StaticRenderer>,
    position: Point,
    input: Vec<Message>,
    pub paint: Duration,
    pub frames: u64,
}

impl std::fmt::Debug for Session<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

/// The code a US keyboard gives a key, for the replayed key events.
fn code(key: &str) -> String {
    match key {
        " " => "Space".into(),
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic() => {
            format!("Key{}", k.to_ascii_uppercase())
        }
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() => format!("Digit{k}"),
        k => k.into(),
    }
}

impl<'p> Session<'p> {
    pub fn open(
        pack: &'p Pack,
        program: Program,
        size: (u32, u32, f64),
        pixels: Option<AdapterPreference>,
    ) -> Result<Self, String> {
        let gpu = pixels
            .map(|adapter| pollster::block_on(StaticRenderer::headless_on(adapter)))
            .transpose()
            .map_err(|e| e.to_string())?;
        let (scene, resources) = Scene::new();
        let host = RootHost::open_logged(pack, program, size, resources)?;
        let mut session = Self {
            host,
            scene,
            gpu,
            position: Point { x: -1., y: -1. },
            input: Vec::new(),
            paint: Duration::ZERO,
            frames: 0,
        };
        session.frame()?;
        Ok(session)
    }

    /// One rendering update: layout, paint, composite, and (with a GPU)
    /// render it.
    pub fn frame(&mut self) -> Result<(), String> {
        let tick = self.host.frame(None)?;
        let started = Instant::now();
        self.scene.commit(&self.host, &tick, true)?;
        self.scene.adopt(tick.viewport, self.gpu.as_mut())?;
        if let Some(gpu) = &mut self.gpu {
            gpu.render_cached(self.scene.current()?)
                .map_err(|e| e.to_string())?;
        }
        self.scene.presented();
        self.paint += started.elapsed();
        self.frames += 1;
        Ok(())
    }

    fn element(&self, testid: &str) -> Result<u32, String> {
        self.host
            .mirror()
            .find_attr("data-testid", testid)
            .filter(|id| self.host.mirror().attached(*id))
            .ok_or_else(|| format!("no element with data-testid {testid:?}"))
    }

    pub fn point_of(&mut self, testid: &str) -> Result<Point, String> {
        let id = self.element(testid)?;
        self.host.center(id)
    }

    fn pointer(&mut self, kind: PointerKind, button: i16, buttons: u16) -> Result<(), String> {
        let hit = self.scene.hit(self.position).map(|h| h.target);
        let target = hit
            .filter(|h| !h.is_none())
            .map(|h| self.host.mirror().path(h.raw()));
        self.input.push(Message::Pointer {
            kind,
            target,
            x: self.position.x,
            y: self.position.y,
            button,
            buttons,
        });
        self.host.pointer(kind, hit, button, buttons)
    }

    pub fn move_to(&mut self, point: Point) -> Result<(), String> {
        self.position = point;
        self.pointer(PointerKind::Move, -1, 0)?;
        self.frame()
    }

    /// Press and release at a point: what a mouse click delivers.
    pub fn click_at(&mut self, point: Point) -> Result<(), String> {
        self.position = point;
        if self.scene.hit(point).is_none() {
            return Err(format!("no hit at {point:?}"));
        }
        self.pointer(PointerKind::Move, -1, 0)?;
        self.pointer(PointerKind::Down, 0, 1)?;
        self.pointer(PointerKind::Up, 0, 0)?;
        self.frame()
    }

    pub fn key(&mut self, key: &str, modifiers: Modifiers) -> Result<(), String> {
        for down in [true, false] {
            self.input.push(Message::Key {
                down,
                key: key.into(),
                code: code(key),
                modifiers,
            });
            self.host.key(down, key, modifiers)?;
        }
        self.frame()
    }

    pub fn screenshot(&mut self, path: &Path) -> Result<(), String> {
        let frame = self.scene.current()?;
        let gpu = self.gpu.as_mut().ok_or("screenshots need a GPU adapter")?;
        let pixels = gpu.render_rgba(frame).map_err(|e| e.to_string())?;
        let [width, height] = frame.viewport.device;
        let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&pixels)
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())
    }

    /// Runs a script, checkpointing the journal, the container's markup
    /// and (with a directory) a screenshot. Mount is the first checkpoint.
    pub fn play(
        mut self,
        pack: &Pack,
        script: &Script,
        screenshots: Option<&Path>,
    ) -> Result<Recording, String> {
        let initial = pack.document().map_err(|e| e.to_string())?;
        let prelude = initial.batches().map(to_hex).collect();
        let mut checkpoints = Vec::new();
        let mut shots = Vec::new();
        let mut checkpoint = |s: &mut Self, name: &str| -> Result<(), String> {
            let batches = s.host.log.as_mut().map(std::mem::take).unwrap_or_default();
            checkpoints.push(Checkpoint {
                name: name.into(),
                batches: batches.iter().map(|b| to_hex(b)).collect(),
                html: s.host.mirror().inner_html(s.host.container()),
            });
            s.input.push(Message::Checkpoint { name: name.into() });
            if let Some(dir) = screenshots {
                let path = dir.join(format!("{:02}-{name}.png", shots.len()));
                s.screenshot(&path)?;
                shots.push(path);
            }
            Ok(())
        };
        checkpoint(&mut self, "mount")?;
        for (index, step) in script.steps.iter().enumerate() {
            let at = |e: String| format!("step {index}: {e}");
            match step {
                Step::Click { target, repeat } => {
                    for _ in 0..*repeat {
                        let point = self.point_of(target).map_err(at)?;
                        self.click_at(point).map_err(at)?;
                    }
                }
                Step::Hover { target } => {
                    let point = self.point_of(target).map_err(at)?;
                    self.move_to(point).map_err(at)?;
                }
                Step::Key { key, shift } => {
                    let modifiers = Modifiers {
                        shift: *shift,
                        ..Modifiers::default()
                    };
                    self.key(key, modifiers).map_err(at)?;
                }
                Step::Checkpoint { name } => checkpoint(&mut self, name)?,
                Step::Unmount => {
                    self.host.unmount().map_err(at)?;
                    self.input.push(Message::Unmount);
                    self.frame().map_err(at)?;
                    checkpoint(&mut self, "unmount")?;
                    if self.host.runtime().live_nodes() != 0 {
                        return Err(format!(
                            "{} nodes still live after unmount",
                            self.host.runtime().live_nodes()
                        ));
                    }
                }
            }
        }
        let trace = Trace {
            engine: "oxreact-roots-native".into(),
            prelude,
            document: self.host.document(),
            container: self.host.container(),
            checkpoints,
        };
        Ok(Recording {
            trace,
            input: self.input,
            screenshots: shots,
            timing: self.host.timing.clone(),
            stats: self.host.runtime().stats.clone(),
            frames: self.frames,
        })
    }

    /// The hit node at a point, for tests.
    pub fn hit(&self, point: Point) -> Option<NodeId> {
        self.scene.hit(point).map(|h| h.target)
    }
}
