// SPDX-License-Identifier: MIT
//! A compiled root on Oxreact's own document engine, with no JavaScript.
//!
//! The pack's `document.bin` seeds both the layout engine (`StaticDocument`)
//! and a [`Mirror`] that serves as the DOM the input controller reads. The
//! root runtime continues the document's journal: every batch it or the
//! input controller writes is validated by oxreact-journal, applied to the
//! mirror and flushed into the engine, exactly as the JavaScript DOM's
//! batches are on the React path.

use std::time::{Duration, Instant};

use oxreact_assets::Pack;
use oxreact_journal::BatchDecoder;
use oxreact_layout::StaticDocument;
use oxreact_types::a11y::{A11yNodeIds, AccessibleDocument};
use oxreact_types::engine::{
    DecodedBatch, DocumentEngine, FrameInput, MediaState, PointerMedia, Query, QueryValue,
};
use oxreact_types::fragment::{FragmentTree, MirrorRead};
use oxreact_types::journal::{Opcode, Record};
use oxreact_types::pack::{MANIFEST_PATH, is_valid_pack_path};
use oxreact_types::render::{FrameTick, ResourceSender, Viewport};
use oxreact_types::{DocumentId, NodeId, Point, Rect, Size};

use super::ua::{Dom, Modifiers, PointerKind, Ua};
use crate::ROOT_SLOTS;
use crate::ir::Program;
use crate::mirror::{Kind, Mirror};
use crate::runtime::{Batches, RootRuntime};

/// The pack entry holding the compiled program.
pub const PROGRAM_PATH: &str = "/__oxreact_roots/program.json";

/// Time spent per stage, for the hot-loop measurements.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Timing {
    /// Handlers, queue processing, render and reconciliation.
    pub runtime: Duration,
    /// Validation into the mirror and the engine flush.
    pub apply: Duration,
    /// Style and layout.
    pub layout: Duration,
    pub batches: u64,
    pub records: u64,
}

pub struct RootHost<'p> {
    engine: StaticDocument<'p>,
    decoder: BatchDecoder,
    dom: Mirror,
    runtime: RootRuntime,
    ua: Ua,
    input: FrameInput<'static>,
    document: u32,
    container: u32,
    a11y: A11yNodeIds,
    /// Every batch applied after the pack's document, for traces.
    pub log: Option<Vec<Vec<u8>>>,
    pub timing: Timing,
}

impl std::fmt::Debug for RootHost<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootHost")
            .field("container", &self.container)
            .finish_non_exhaustive()
    }
}

pub fn viewport(width: u32, height: u32, scale: f64, epoch: u64) -> Result<Viewport, String> {
    if width == 0
        || height == 0
        || !scale.is_finite()
        || scale <= 0.0
        || f64::from(width.max(height)) * scale > f64::from(u32::MAX)
    {
        return Err("invalid viewport".into());
    }
    Ok(Viewport {
        css: Size {
            width: width as f32,
            height: height as f32,
        },
        device: [width, height].map(|v| (f64::from(v) * scale).round().max(1.) as u32),
        scale,
        epoch,
    })
}

/// The document URL the engine resolves stylesheets against, as the
/// runtimes derive it from the manifest's entry.
fn document_url(pack: &Pack) -> Result<url::Url, String> {
    let manifest = pack
        .read_entry(MANIFEST_PATH)
        .map_err(|e| e.to_string())?
        .map(|asset| serde_json::from_slice::<serde_json::Value>(&asset.bytes))
        .transpose()
        .map_err(|e| e.to_string())?;
    let path = match &manifest {
        Some(m) => m["entry_html"]
            .as_str()
            .filter(|s| is_valid_pack_path(s))
            .ok_or("invalid manifest entry_html")?
            .to_string(),
        None => "/index.html".to_string(),
    };
    let mut url = url::Url::parse("http://oxreact.invalid/").map_err(|e| e.to_string())?;
    if path != "/index.html" {
        url.path_segments_mut()
            .map_err(|_| "invalid origin")?
            .clear()
            .extend(path[1..].split('/'));
    }
    Ok(url)
}

/// Reads and validates the program a pack carries.
pub fn pack_program(pack: &Pack) -> Result<Program, String> {
    let asset = pack
        .read_entry(PROGRAM_PATH)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("the pack has no {PROGRAM_PATH}"))?;
    let program: Program = serde_json::from_slice(&asset.bytes).map_err(|e| e.to_string())?;
    program.validate().map_err(|e| e.to_string())?;
    Ok(program)
}

/// Element names whose DOM behavior the native host does not provide. A
/// document holding any is refused instead of run differently.
const UNSUPPORTED_DOCUMENT_TAGS: &[&str] = &[
    "script", "iframe", "input", "textarea", "select", "form", "a", "area", "dialog", "details",
    "summary", "label", "video", "audio", "canvas", "img", "picture", "object", "embed",
    "template", "slot", "noscript", "fieldset",
];

impl<'p> RootHost<'p> {
    /// Opens the pack's document, attaches the root and lays out the first
    /// frame. Fails, before anything renders, on a document that needs a
    /// JavaScript DOM: scripts, frames, form controls, editing hosts.
    pub fn open(
        pack: &'p Pack,
        program: Program,
        size: (u32, u32, f64),
        resources: ResourceSender,
    ) -> Result<Self, String> {
        Self::open_with(pack, program, size, resources, false)
    }

    /// As [`open`](Self::open), logging every batch from the mount on.
    pub fn open_logged(
        pack: &'p Pack,
        program: Program,
        size: (u32, u32, f64),
        resources: ResourceSender,
    ) -> Result<Self, String> {
        Self::open_with(pack, program, size, resources, true)
    }

    fn open_with(
        pack: &'p Pack,
        program: Program,
        size: (u32, u32, f64),
        resources: ResourceSender,
        log: bool,
    ) -> Result<Self, String> {
        let initial = pack.document().map_err(|e| e.to_string())?;
        // The table also lists stylesheet links, which the style crate loads.
        if initial
            .scripts()
            .any(|entry| entry.kind != oxreact_assets::ScriptKind::ExternalStylesheet)
        {
            return Err(
                "the document has scripts; a VM-free app runs none (keep it on React)".into(),
            );
        }
        let mut decoder = BatchDecoder::new(initial.id).map_err(|e| e.to_string())?;
        let mut dom = Mirror::new(initial.id.raw())?;
        for bytes in initial.batches() {
            decoder.validate(bytes).map_err(|e| e.to_string())?.commit();
            dom.apply(bytes)?;
        }
        dom.traffic = Default::default();
        for node in dom.nodes.values() {
            if let Kind::Element { tag, attrs } = &node.kind {
                if UNSUPPORTED_DOCUMENT_TAGS.contains(&tag.as_str()) {
                    return Err(format!(
                        "the document has <{tag}>, whose DOM behavior the native host does not provide"
                    ));
                }
                if attrs
                    .iter()
                    .any(|(k, _)| k == "contenteditable" || k == "popover" || k.starts_with("on"))
                {
                    return Err(format!(
                        "the document has an attribute on <{tag}> the native host does not provide"
                    ));
                }
            }
        }
        let container = dom
            .find_attr("id", &program.source.container)
            .ok_or_else(|| format!("no element with id {:?}", program.source.container))?;
        let seed = dom.seed(ROOT_SLOTS);
        let viewport = viewport(size.0, size.1, size.2, 1)?;
        let media = MediaState {
            primary_pointer: PointerMedia::Fine,
            any_fine_pointer: true,
            primary_hover: true,
            any_hover: true,
            ..Default::default()
        };
        let mut engine = StaticDocument::from_pack(pack, document_url(pack)?, resources)
            .map_err(|e| e.to_string())?;
        engine.set_media_state(&viewport, &media);
        let runtime =
            RootRuntime::new(program, NodeId::from_raw(container), &seed).map_err(|e| e.0)?;
        let now = Instant::now();
        let mut host = Self {
            engine,
            decoder,
            dom,
            runtime,
            ua: Ua::default(),
            input: FrameInput {
                tick: FrameTick {
                    sequence: 0,
                    vsync: now,
                    present_at: now,
                    commit_deadline: now,
                    viewport,
                },
                media,
                scroll: Default::default(),
            },
            document: initial.id.raw(),
            container,
            a11y: A11yNodeIds::default(),
            log: log.then(Vec::new),
            timing: Timing::default(),
        };
        let started = Instant::now();
        let batches = host.runtime.attach().map_err(|e| e.0)?;
        host.timing.runtime += started.elapsed();
        host.apply(batches)?;
        Ok(host)
    }

    pub fn mirror(&self) -> &Mirror {
        &self.dom
    }

    pub fn document(&self) -> u32 {
        self.document
    }

    pub fn container(&self) -> u32 {
        self.container
    }

    pub fn runtime(&self) -> &RootRuntime {
        &self.runtime
    }

    pub fn focused(&self) -> Option<u32> {
        self.ua.focused()
    }

    pub fn tick(&self) -> FrameTick {
        self.input.tick
    }

    fn flush_engine(&mut self, bytes: &[u8]) -> Result<(), String> {
        let transaction = self.decoder.validate(bytes).map_err(|e| e.to_string())?;
        let table = transaction.strings();
        let strings: Vec<Vec<u16>> = (0..table.len())
            .map(|i| {
                table
                    .get(i as u32)
                    .map(|s| s.units().collect())
                    .unwrap_or_default()
            })
            .collect();
        let slices: Vec<&[u16]> = strings.iter().map(Vec::as_slice).collect();
        let records: Vec<Record> = transaction.records().collect();
        let report = self
            .engine
            .flush(DecodedBatch {
                records: &records,
                strings: &slices,
                staged_bytes: &[],
            })
            .map_err(|e| e.to_string())?;
        if report.applied as usize != records.len() {
            return Err(format!(
                "the engine acknowledged {} of {} records",
                report.applied,
                records.len()
            ));
        }
        transaction.commit();
        self.timing.records += records.len() as u64;
        Ok(())
    }

    /// Validates each batch into the mirror and the engine, in order, then
    /// acknowledges them to the runtime.
    fn apply(&mut self, batches: Batches) -> Result<(), String> {
        let started = Instant::now();
        for bytes in batches {
            self.dom.apply(&bytes)?;
            self.flush_engine(&bytes)?;
            self.timing.batches += 1;
            if let Some(log) = &mut self.log {
                log.push(bytes);
            }
        }
        self.runtime.acknowledge();
        self.timing.apply += started.elapsed();
        Ok(())
    }

    /// Runs one input task: the controller's work, the handlers it
    /// dispatches, the DOM's detach bookkeeping, the focus fixup, and then
    /// the releases, all before the next frame.
    fn task(
        &mut self,
        work: impl FnOnce(&mut Ua, &mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut ua = std::mem::take(&mut self.ua);
        let mut result = work(&mut ua, self);
        if result.is_ok() {
            result = self.finish_task(&mut ua);
        }
        self.ua = ua;
        result
    }

    fn finish_task(&mut self, ua: &mut Ua) -> Result<(), String> {
        let partial = self.runtime.take_partial();
        self.apply(partial)?;
        ua.focus_fixup(self);
        let batches = self.runtime.flush();
        self.apply(batches)
    }

    /// A pointer message at a point the painter resolved to `hit`.
    pub fn pointer(
        &mut self,
        kind: PointerKind,
        hit: Option<NodeId>,
        button: i16,
        buttons: u16,
    ) -> Result<(), String> {
        let hit = hit.map(NodeId::raw).filter(|h| *h != 0);
        self.task(|ua, host| ua.pointer(host, kind, hit, button, buttons))
    }

    /// A boundary update for a stationary pointer whose hit changed after a
    /// presentation (see `Ua::boundary`).
    pub fn boundary(&mut self, hit: Option<NodeId>) -> Result<(), String> {
        let hit = hit.map(NodeId::raw).filter(|h| *h != 0);
        self.task(|ua, host| {
            ua.boundary(host, hit);
            Ok(())
        })
    }

    pub fn key(&mut self, down: bool, key: &str, modifiers: Modifiers) -> Result<(), String> {
        self.task(|ua, host| ua.key(host, down, key, modifiers))
    }

    /// An accessibility action. Click runs the element's activation, as
    /// `HTMLElement.click()` does; Focus focuses a focusable element.
    pub fn activate(&mut self, id: NodeId) -> Result<(), String> {
        let id = id.raw();
        self.task(|ua, host| {
            if !host.dom.attached(id) || super::ua::disabled_control(host, id) {
                return Ok(());
            }
            Dom::click(host, id)?;
            ua.detached(host);
            Ok(())
        })
    }

    pub fn focus(&mut self, id: NodeId) -> Result<(), String> {
        self.task(|ua, host| {
            ua.focus(host, Some(id.raw()), false);
            Ok(())
        })
    }

    /// Advances the frame clock and lays out. The focus fixup runs again,
    /// after layout, as each rendering update runs it.
    pub fn frame(&mut self, viewport: Option<Viewport>) -> Result<FrameTick, String> {
        let last = self.input.tick;
        let now = Instant::now();
        let mut tick = FrameTick {
            sequence: last.sequence + 1,
            vsync: now,
            present_at: now + Duration::from_nanos(16_666_667),
            commit_deadline: now + Duration::from_millis(11),
            viewport: last.viewport,
        };
        if let Some(v) = viewport
            && (v.css != last.viewport.css || v.scale != last.viewport.scale)
        {
            tick.viewport = Viewport {
                epoch: last.viewport.epoch + 1,
                ..v
            };
            self.engine
                .set_media_state(&tick.viewport, &self.input.media);
        }
        self.input.tick = tick;
        self.layout()?;
        let mut ua = std::mem::take(&mut self.ua);
        let moved = ua.focus_fixup(self);
        self.ua = ua;
        if moved {
            let batches = self.runtime.flush();
            self.apply(batches)?;
            self.layout()?;
        }
        Ok(tick)
    }

    pub fn layout(&mut self) -> Result<(), String> {
        let started = Instant::now();
        let result = self
            .engine
            .update_layout(&self.input)
            .map_err(|e| e.to_string());
        self.timing.layout += started.elapsed();
        result
    }

    pub fn snapshot(&self) -> (&FragmentTree, &dyn MirrorRead) {
        self.engine.snapshot()
    }

    fn query(&mut self, query: Query<'_>) -> Result<QueryValue, String> {
        self.engine
            .query(&self.input, query)
            .map_err(|e| e.to_string())
    }

    /// The element's border box in client coordinates.
    pub fn bounding_rect(&mut self, id: u32) -> Result<Rect, String> {
        match self.query(Query::BoundingRect(NodeId::from_raw(id)))? {
            QueryValue::Rect(r) => Ok(r),
            other => Err(format!("unexpected bounding rect {other:?}")),
        }
    }

    /// The center of the element, for a scripted click.
    pub fn center(&mut self, id: u32) -> Result<Point, String> {
        let r = self.bounding_rect(id)?;
        Ok(Point {
            x: r.origin.x + r.size.width / 2.,
            y: r.origin.y + r.size.height / 2.,
        })
    }

    pub fn accessibility(&mut self) -> Result<AccessibleDocument, String> {
        self.layout()?;
        self.engine
            .project_accessibility(DocumentId::ROOT, &mut self.a11y)
            .map_err(|e| e.to_string())
    }

    /// Maps an AccessKit node back to a live DOM node of this document.
    pub fn accessibility_target(&mut self, id: accesskit::NodeId) -> Option<NodeId> {
        let active = self.accessibility().ok()?;
        if !active.nodes.iter().any(|(node, _)| *node == id) {
            return None;
        }
        match self.a11y.resolve(accesskit::TreeId::ROOT, id)? {
            oxreact_types::a11y::A11yNode::Dom(owner) if owner.document == DocumentId::ROOT => {
                Some(owner.node)
            }
            _ => None,
        }
    }

    /// Unmounts the root and releases its nodes (`root.unmount()`).
    pub fn unmount(&mut self) -> Result<(), String> {
        self.task(|ua, host| {
            host.runtime.detach_root().map_err(|e| e.0)?;
            let partial = host.runtime.take_partial();
            host.apply(partial)?;
            ua.detached(host);
            Ok(())
        })
    }
}

impl Dom for RootHost<'_> {
    fn parent(&self, id: u32) -> Option<u32> {
        self.dom.nodes.get(&id)?.parent
    }

    fn children(&self, id: u32) -> Vec<u32> {
        self.dom
            .nodes
            .get(&id)
            .map(|n| n.children.clone())
            .unwrap_or_default()
    }

    fn tag(&self, id: u32) -> Option<&str> {
        match &self.dom.nodes.get(&id)?.kind {
            Kind::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    fn attr(&self, id: u32, name: &str) -> Option<&str> {
        match &self.dom.nodes.get(&id)?.kind {
            Kind::Element { attrs, .. } => attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str()),
            _ => None,
        }
    }

    fn connected(&self, id: u32) -> bool {
        self.dom.attached(id)
    }

    fn document(&self) -> u32 {
        self.document
    }

    fn computed(&mut self, id: u32, property: &str) -> String {
        // The engine must see every record before it resolves style.
        let pending = self.runtime.take_partial();
        if !pending.is_empty() && self.apply(pending).is_err() {
            return String::new();
        }
        match self.query(Query::ComputedStyle {
            node: NodeId::from_raw(id),
            pseudo: None,
            property,
        }) {
            Ok(QueryValue::String(s)) => s,
            _ => String::new(),
        }
    }

    fn record(&mut self, op: Opcode, a: u32, b: u32, c: u32) {
        self.runtime.host_record(op, a, b, c);
    }

    fn click(&mut self, target: u32) -> Result<(), String> {
        let started = Instant::now();
        let ran = self
            .runtime
            .dispatch_click(NodeId::from_raw(target))
            .map_err(|e| e.0);
        self.timing.runtime += started.elapsed();
        ran?;
        // The controller continues on the DOM the handlers left; releases
        // wait until the end of the task.
        let partial = self.runtime.take_partial();
        self.apply(partial)
    }
}
