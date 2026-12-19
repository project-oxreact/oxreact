// SPDX-License-Identifier: MIT
//! Replays a recorded journal tap into an engine without JavaScript, the way
//! `oxreact replay` does, and captures what a frame's mirror produced: the
//! DOM, fragments, display list, hit targets and accessibility tree.
//!
//! The UIIR differential test runs two of these side by side: one validates
//! the recorded flushes plainly, the other receives the compact transport
//! the UIIR sender produced and instantiates and validates it with
//! `BatchDecoder::validate_compact`.

use std::io::Write;
use std::time::{Duration, Instant};

use oxreact_assets::Pack;
use oxreact_journal::{Asset, BatchDecoder, TapEvent, TapFrame, TapReader};
use oxreact_layout::StaticDocument;
use oxreact_types::a11y::A11yNodeIds;
use oxreact_types::engine::{DecodedBatch, DocumentEngine, FrameInput, ScrollSync};
use oxreact_types::fragment::MirrorRead;
use oxreact_types::pack::{
    MIME_CUSTOM, PACK_DATA_ALIGN, PACK_ENTRY_DATA_ALIGN, PACK_ENTRY_SIZE, PACK_HEADER_SIZE,
    PackEntry, PackHeader, fnv1a_64, mime_id_from_str,
};
use oxreact_types::render::{FrameTick, ResourceSeq, Viewport};
use oxreact_types::{DocumentId, NodeId, Point, Size};

/// A recorded session's root document: its assets, then its flushes and
/// frames in recording order.
#[derive(Debug)]
pub struct Trace {
    pub assets: Vec<Asset>,
    pub events: Vec<Event>,
}

#[derive(Debug)]
pub enum Event {
    Batch {
        bytes: Vec<u8>,
        staged: Vec<(u32, Vec<u8>)>,
    },
    Frame(TapFrame),
}

pub fn read_trace(path: &std::path::Path) -> Result<Trace, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader =
        TapReader::new(std::io::BufReader::new(file)).map_err(|e| format!("tap: {e}"))?;
    let mut trace = Trace {
        assets: Vec::new(),
        events: Vec::new(),
    };
    while let Some(event) = reader.next_event().map_err(|e| format!("tap: {e}"))? {
        match event {
            TapEvent::Asset(asset) => trace.assets.push(asset),
            TapEvent::Batch(batch) if batch.document == DocumentId::ROOT.0 => {
                trace.events.push(Event::Batch {
                    bytes: batch.bytes,
                    staged: batch.staged,
                })
            }
            TapEvent::Frame(frame) if frame.document == DocumentId::ROOT.0 => {
                trace.events.push(Event::Frame(frame))
            }
            _ => {}
        }
    }
    Ok(trace)
}

/// Builds a version 1 pack from recorded assets (as `oxreact replay` does).
pub fn pack_from_assets(assets: &[Asset]) -> Result<Pack, String> {
    let big = || "assets too large for a pack".to_owned();
    let mut sorted: Vec<&Asset> = assets.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let (mut pool, mut data, mut entries) = (Vec::new(), Vec::new(), Vec::new());
    for asset in sorted {
        let path_off = u32::try_from(pool.len()).map_err(|_| big())?;
        pool.extend_from_slice(asset.path.as_bytes());
        let (mime_id, mime_off, mime_len) = match mime_id_from_str(&asset.mime) {
            Some(id) => (id, 0, 0),
            None => {
                let off = u32::try_from(pool.len()).map_err(|_| big())?;
                pool.extend_from_slice(asset.mime.as_bytes());
                (
                    MIME_CUSTOM,
                    off,
                    u16::try_from(asset.mime.len()).map_err(|_| big())?,
                )
            }
        };
        data.resize(data.len().next_multiple_of(PACK_ENTRY_DATA_ALIGN), 0);
        entries.push(PackEntry {
            path_hash: fnv1a_64(asset.path.as_bytes()),
            path_off,
            path_len: u16::try_from(asset.path.len()).map_err(|_| big())?,
            mime_id,
            data_off: u32::try_from(data.len()).map_err(|_| big())?,
            data_len: u32::try_from(asset.bytes.len()).map_err(|_| big())?,
            mime_off,
            mime_len,
            entry_flags: 0,
        });
        data.extend_from_slice(&asset.bytes);
    }
    let strings_offset = PACK_HEADER_SIZE + entries.len() * PACK_ENTRY_SIZE;
    let data_offset = (strings_offset + pool.len()).next_multiple_of(PACK_DATA_ALIGN);
    let header = PackHeader {
        entry_count: u32::try_from(entries.len()).map_err(|_| big())?,
        index_offset: PACK_HEADER_SIZE as u32,
        strings_offset: u32::try_from(strings_offset).map_err(|_| big())?,
        strings_len: u32::try_from(pool.len()).map_err(|_| big())?,
        data_offset: u32::try_from(data_offset).map_err(|_| big())?,
    };
    let mut file = tempfile::tempfile().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    bytes.extend(header.encode());
    for entry in &entries {
        bytes.extend(entry.encode());
    }
    bytes.extend(&pool);
    bytes.resize(data_offset, 0);
    bytes.extend(&data);
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    Pack::open_file(file).map_err(|e| e.to_string())
}

/// One engine with its own journal decoder.
pub struct Engine<'pack> {
    document: StaticDocument<'pack>,
    decoder: BatchDecoder,
    base: Instant,
    /// Kept open so uploads do not fail; their content is not compared.
    _resources: std::sync::mpsc::Receiver<oxreact_types::render::ResourceMessage>,
    pub records: u64,
}

impl std::fmt::Debug for Engine<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("records", &self.records)
            .finish()
    }
}

impl<'pack> Engine<'pack> {
    pub fn new(pack: &'pack Pack, base: Instant) -> Result<Self, String> {
        let url = url::Url::parse("http://oxreact.invalid/index.html").expect("url");
        let (resources, receiver) = oxreact_types::render::resource_channel();
        let document =
            StaticDocument::from_pack(pack, url, resources).map_err(|e| e.to_string())?;
        let initial = pack.document().map_err(|e| e.to_string())?;
        let mut decoder = BatchDecoder::new(initial.id).map_err(|e| e.to_string())?;
        for bytes in initial.batches() {
            decoder.validate(bytes).map_err(|e| e.to_string())?.commit();
        }
        Ok(Self {
            document,
            decoder,
            base,
            _resources: receiver,
            records: 0,
        })
    }

    /// Installs a UIIR plan in this engine's decoder: its flushes then go
    /// through planned validation, and it can receive compact batches.
    pub fn install_plan(&mut self, plan: oxreact_journal::uiir::DocumentPlan) {
        self.decoder.install_plan(plan);
    }

    pub fn plan_stats(&self) -> Option<oxreact_journal::uiir::PlanStats> {
        self.decoder.plan().map(|plan| plan.stats())
    }

    /// The decoder's atoms and slots, to compare two engines' journal state.
    pub fn journal_state(&self) -> oxreact_journal::DecoderSnapshot {
        self.decoder.snapshot()
    }

    /// Receives one compact flush: instantiates, validates and applies it.
    pub fn flush_compact(
        &mut self,
        compact: &[u8],
        staged: &[(u32, Vec<u8>)],
    ) -> Result<(), String> {
        let mut buffer = Vec::new();
        let decoded = self
            .decoder
            .validate_compact(compact, &mut buffer)
            .map_err(|e| e.to_string())?;
        let records: Vec<_> = decoded.records().collect();
        let strings = decoded.strings();
        apply(&mut self.document, &records, strings, staged)?;
        decoded.commit();
        self.records += records.len() as u64;
        Ok(())
    }

    /// Validates and applies one flush.
    pub fn flush(&mut self, bytes: &[u8], staged: &[(u32, Vec<u8>)]) -> Result<(), String> {
        let decoded = self.decoder.validate(bytes).map_err(|e| e.to_string())?;
        let records: Vec<_> = decoded.records().collect();
        let strings = decoded.strings();
        apply(&mut self.document, &records, strings, staged)?;
        decoded.commit();
        self.records += records.len() as u64;
        Ok(())
    }

    /// Lays out one recorded frame.
    pub fn frame(&mut self, frame: &TapFrame) -> Result<(), String> {
        let at = |ns: u64| self.base + Duration::from_nanos(ns);
        let tick = FrameTick {
            sequence: frame.sequence,
            vsync: at(frame.vsync_ns),
            present_at: at(frame.present_ns),
            commit_deadline: at(frame.deadline_ns),
            viewport: Viewport {
                css: Size {
                    width: frame.css[0],
                    height: frame.css[1],
                },
                device: frame.device,
                scale: frame.scale,
                epoch: frame.epoch,
            },
        };
        let media = frame.media.state().ok_or("unknown media code")?;
        let offsets: Vec<_> = frame.scroll.iter().map(|s| s.offset()).collect();
        self.document
            .update_layout(&FrameInput {
                tick,
                media,
                scroll: ScrollSync {
                    frame: frame.scroll_frame,
                    tick: frame.scroll_tick,
                    offsets: &offsets,
                },
            })
            .map_err(|e| e.to_string())
    }

    /// What this frame's mirror produced, probed at `points` for hit tests.
    pub fn outcome(&self, scale: f64, points: &[Point]) -> Result<Outcome, String> {
        let (fragments, mirror) = self.document.snapshot();
        let mut dom = String::new();
        dump_dom(mirror, mirror.document(), 0, &mut dom);
        let frame = oxreact_paint::build_frame(fragments, mirror, ResourceSeq(0), scale)
            .map_err(|e| format!("{e:?}"))?;
        let (tree, properties) = oxreact_paint::build_hit_test(fragments, mirror, scale)
            .map_err(|e| format!("{e:?}"))?;
        let hits = points
            .iter()
            .map(|point| oxreact_paint::hit_test_tree(&tree, &properties, *point))
            .collect();
        let accessibility = self
            .document
            .accessibility_document(DocumentId::ROOT, &mut A11yNodeIds::default())
            .map(|tree| format!("{tree:?}"))
            .map_err(|e| e.to_string())?;
        Ok(Outcome {
            dom,
            // `generation` is process-wide, so it differs between engines.
            fragments: format!(
                "{:?} {:?} {:?} {:?}",
                fragments.root, fragments.ime_area, fragments.caret, fragments.nodes
            ),
            display_list: format!("{:?}", frame.display_list),
            properties: format!("{:?}", frame.property_trees),
            hits,
            accessibility,
        })
    }
}

/// Applies validated records to the engine, as the runtime's flush does.
fn apply(
    document: &mut StaticDocument<'_>,
    records: &[oxreact_types::journal::Record],
    table: oxreact_journal::StringTable<'_>,
    staged: &[(u32, Vec<u8>)],
) -> Result<(), String> {
    let strings: Vec<Vec<u16>> = (0..table.len())
        .map(|i| table.get(i as u32).expect("in range").units().collect())
        .collect();
    let strings: Vec<&[u16]> = strings.iter().map(Vec::as_slice).collect();
    let staged: Vec<(u32, &[u8])> = staged.iter().map(|(i, b)| (*i, b.as_slice())).collect();
    let report = document
        .flush(DecodedBatch {
            records,
            strings: &strings,
            staged_bytes: &staged,
        })
        .map_err(|e| e.to_string())?;
    if report.applied as usize != records.len() {
        return Err(format!(
            "applied {} of {} records",
            report.applied,
            records.len()
        ));
    }
    Ok(())
}

/// A frame's observable mirror state.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Every node in tree order with its kind, name, attributes, text,
    /// element state, listeners and dirty bits.
    pub dom: String,
    /// Fragment geometry, as `Debug`.
    pub fragments: String,
    pub display_list: String,
    pub properties: String,
    /// The hit target at each probe point.
    pub hits: Vec<Option<NodeId>>,
    pub accessibility: String,
}

impl Outcome {
    /// The name of the first field that differs from `other`.
    pub fn first_difference(&self, other: &Self) -> Option<&'static str> {
        [
            ("dom", self.dom == other.dom),
            ("fragments", self.fragments == other.fragments),
            ("display list", self.display_list == other.display_list),
            ("property trees", self.properties == other.properties),
            ("hit tests", self.hits == other.hits),
            ("accessibility", self.accessibility == other.accessibility),
        ]
        .into_iter()
        .find(|(_, same)| !same)
        .map(|(name, _)| name)
    }

    pub fn element_count(&self) -> usize {
        self.dom.matches("Element").count()
    }
}

fn dump_dom(mirror: &dyn MirrorRead, id: NodeId, depth: usize, out: &mut String) {
    use std::fmt::Write as _;
    let Some(node) = mirror.node(id) else {
        let _ = writeln!(out, "{:depth$}missing {}", "", id.raw());
        return;
    };
    let _ = writeln!(
        out,
        "{:depth$}{} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
        "",
        id.raw(),
        node.kind,
        node.name,
        node.attrs,
        node.text,
        node.state,
        node.own,
        node.descendants,
        node.listeners,
    );
    let mut child = node.links.first;
    while let Some(next) = child {
        dump_dom(mirror, next, depth + 1, out);
        child = mirror.node(next).and_then(|node| node.links.next);
    }
}

/// Probe points on a grid over the viewport, in CSS pixels.
pub fn grid(width: f32, height: f32, step: f32) -> Vec<Point> {
    let mut points = Vec::new();
    let mut y = step / 2.0;
    while y < height {
        let mut x = step / 2.0;
        while x < width {
            points.push(Point { x, y });
            x += step;
        }
        y += step;
    }
    points
}
