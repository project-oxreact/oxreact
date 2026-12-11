// SPDX-License-Identifier: MIT
//! Replays a journal recording without JavaScript: the recorded assets become
//! a pack, the recorded batches go to the engine and each recorded frame
//! lays out and paints on one thread.

use std::{
    io::{Read, Write},
    sync::Arc,
    time::{Duration, Instant},
};

use oxreact_assets::Pack;
use oxreact_journal::{
    Asset, BatchDecoder, TapError, TapEvent, TapFrame, TapHeader, TapReader, tap_flags,
};
use oxreact_layout::StaticDocument;
use oxreact_types::{
    DocumentId, Size,
    engine::{DecodedBatch, DocumentEngine, FrameInput, ScrollSync},
    fragment::FragmentTree,
    pack::{
        DOCUMENT_PATH, MIME_CUSTOM, PACK_DATA_ALIGN, PACK_ENTRY_DATA_ALIGN, PACK_ENTRY_SIZE,
        PACK_HEADER_SIZE, PackEntry, PackHeader, fnv1a_64, mime_id_from_str,
    },
    render::{FrameFocus, FramePainter, FrameTick, Viewport, WindowDocuments},
};

use crate::{
    HostError, document, failure,
    pipeline::{self, RenderPipeline},
};

/// What a replay did, and why it stopped if the file did not end cleanly.
#[derive(Debug)]
pub struct ReplaySummary {
    pub header: TapHeader,
    /// The flags the recording's `End` event added. `None` if it has none.
    pub end_flags: Option<u32>,
    pub batches: u64,
    pub records: u64,
    pub frames: u64,
    /// The file stopped early: a crash cut it or a byte changed. Everything
    /// before this point was replayed.
    pub cut: Option<TapError>,
}

impl ReplaySummary {
    /// The flags of both the header and `End`.
    pub fn flags(&self) -> u32 {
        self.header.flags | self.end_flags.unwrap_or(0)
    }

    /// What the recording did not capture, one sentence per gap.
    pub fn gaps(&self) -> Vec<&'static str> {
        let flags = self.flags();
        let mut gaps = Vec::new();
        for (flag, text) in [
            (
                tap_flags::EMBEDDED_DOCUMENTS,
                "iframes and child documents were not recorded",
            ),
            (
                tap_flags::OTHER_WINDOWS,
                "only the first window was recorded",
            ),
            (
                tap_flags::REMOTE_ASSETS,
                "assets loaded from the dev server are missing, so images and fonts may differ",
            ),
            (
                tap_flags::INCOMPLETE,
                "the recorder stopped early because the disk could not keep up",
            ),
        ] {
            if flags & flag != 0 {
                gaps.push(text);
            }
        }
        if self.end_flags.is_none() && self.cut.is_none() {
            gaps.push("the recording has no end marker");
        }
        gaps
    }
}

/// One replayed frame, laid out and committed to the painter.
pub struct ReplayedFrame<'a> {
    pub frame: &'a TapFrame,
    pub tick: FrameTick,
    pub tree: &'a FragmentTree,
    pub(crate) render: &'a mut RenderPipeline,
}

/// What `replay_tap` leaves behind: the summary and the render side, with the
/// last committed frame latched for a caller that renders only the end.
pub(crate) struct Replayed {
    pub summary: ReplaySummary,
    pub render: RenderPipeline,
    pub last: Option<FrameTick>,
}

/// Build a v1 pack from recorded assets, in a file the pack reader can open.
fn pack_from_assets(assets: &[Asset]) -> Result<Pack, HostError> {
    let too_big = || {
        failure(
            "ReplayError",
            "the recorded assets are too large for a pack",
        )
    };
    let mut sorted: Vec<&Asset> = assets.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    if sorted.windows(2).any(|pair| pair[0].path == pair[1].path) {
        return Err(failure(
            "ReplayError",
            "the recording repeats an asset path",
        ));
    }
    let (mut pool, mut data, mut entries) = (Vec::new(), Vec::new(), Vec::new());
    for asset in sorted {
        let path_off = u32::try_from(pool.len()).map_err(|_| too_big())?;
        pool.extend_from_slice(asset.path.as_bytes());
        let (mime_id, mime_off, mime_len) = match mime_id_from_str(&asset.mime) {
            Some(id) => (id, 0, 0),
            None => {
                let off = u32::try_from(pool.len()).map_err(|_| too_big())?;
                pool.extend_from_slice(asset.mime.as_bytes());
                (
                    MIME_CUSTOM,
                    off,
                    u16::try_from(asset.mime.len()).map_err(|_| too_big())?,
                )
            }
        };
        data.resize(data.len().next_multiple_of(PACK_ENTRY_DATA_ALIGN), 0);
        entries.push(PackEntry {
            path_hash: fnv1a_64(asset.path.as_bytes()),
            path_off,
            path_len: u16::try_from(asset.path.len()).map_err(|_| too_big())?,
            mime_id,
            data_off: u32::try_from(data.len()).map_err(|_| too_big())?,
            data_len: u32::try_from(asset.bytes.len()).map_err(|_| too_big())?,
            mime_off,
            mime_len,
            entry_flags: 0,
        });
        data.extend_from_slice(&asset.bytes);
    }
    let strings_offset = PACK_HEADER_SIZE + entries.len() * PACK_ENTRY_SIZE;
    let data_offset = (strings_offset + pool.len()).next_multiple_of(PACK_DATA_ALIGN);
    let header = PackHeader {
        entry_count: u32::try_from(entries.len()).map_err(|_| too_big())?,
        index_offset: PACK_HEADER_SIZE as u32,
        strings_offset: u32::try_from(strings_offset).map_err(|_| too_big())?,
        strings_len: u32::try_from(pool.len()).map_err(|_| too_big())?,
        data_offset: u32::try_from(data_offset).map_err(|_| too_big())?,
    };
    let mut file = tempfile::tempfile().map_err(|error| failure("ReplayError", error))?;
    let write = |file: &mut std::fs::File| -> std::io::Result<()> {
        file.write_all(&header.encode())?;
        for entry in &entries {
            file.write_all(&entry.encode())?;
        }
        file.write_all(&pool)?;
        file.write_all(&vec![0; data_offset - strings_offset - pool.len()])?;
        file.write_all(&data)?;
        file.flush()
    };
    write(&mut file).map_err(|error| failure("ReplayError", error))?;
    Pack::open_file(file).map_err(|error| failure("ReplayError", error))
}

fn tick_for(frame: &TapFrame, base: Instant) -> FrameTick {
    let at = |ns: u64| base + Duration::from_nanos(ns);
    FrameTick {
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
    }
}

/// Replay `input`. `on_frame` runs after each frame is laid out and
/// committed; it may render the frame through `ReplayedFrame::render`.
///
/// A recording that stops early is replayed up to the stop and reported in
/// [`ReplaySummary::cut`]. A file that is not a recording, or one of another
/// version, is an error.
pub(crate) fn replay_tap(
    input: impl Read,
    mut on_frame: impl FnMut(ReplayedFrame<'_>) -> Result<(), HostError>,
) -> Result<Replayed, HostError> {
    let mut reader = TapReader::new(input).map_err(|error| failure("ReplayError", error))?;
    let header = reader.header().clone();
    let mut summary = ReplaySummary {
        header,
        end_flags: None,
        batches: 0,
        records: 0,
        frames: 0,
        cut: None,
    };
    // The assets come first.
    let mut assets = Vec::new();
    let mut pending = None;
    loop {
        match reader.next_event() {
            Ok(Some(TapEvent::Asset(asset))) => assets.push(asset),
            Ok(Some(event)) => {
                pending = Some(event);
                break;
            }
            Ok(None) => break,
            Err(error) => {
                summary.cut = Some(error);
                break;
            }
        }
    }
    if !assets.iter().any(|asset| asset.path == DOCUMENT_PATH) {
        return Err(failure(
            "ReplayError",
            "the recording holds no document; it was cut before the assets ended",
        ));
    }
    let pack = Arc::new(pack_from_assets(&assets)?);
    drop(assets);
    document::initialize_v8();
    let (pipeline, mut render, _) = pipeline::connect(pipeline::StartupReplay::Disabled);
    let (url, _) = document::document_location(&pack)?;
    let mut engine = StaticDocument::from_pack(&pack, url, pipeline.resources.clone())
        .map_err(|error| failure("ReplayError", error))?;
    let mut painter = pipeline.painter;
    // The page's own first batches are in the pack: seed the decoder with
    // them as the live run did, without applying them to the engine twice.
    let initial = pack
        .document()
        .map_err(|error| failure("ReplayError", error))?;
    let mut decoder =
        BatchDecoder::new(initial.id).map_err(|error| failure("ReplayError", error))?;
    for (index, bytes) in initial.batches().enumerate() {
        decoder
            .validate(bytes)
            .map_err(|error| failure("ReplayError", format_args!("pack batch {index}: {error}")))?
            .commit();
    }
    let base = Instant::now();
    let mut last = None;
    let mut next = pending;
    while let Some(event) = next.take() {
        match event {
            TapEvent::Batch(batch) => {
                if batch.document != DocumentId::ROOT.0 {
                    continue;
                }
                let decoded = decoder.validate(&batch.bytes).map_err(|error| {
                    failure(
                        "ReplayError",
                        format_args!("batch {}: {error}", summary.batches),
                    )
                })?;
                let records: Vec<_> = decoded.records().collect();
                let table = decoded.strings();
                let strings: Vec<Vec<u16>> = (0..table.len())
                    .map(|index| table.get(index as u32).expect("in range").units().collect())
                    .collect();
                let strings: Vec<&[u16]> = strings.iter().map(Vec::as_slice).collect();
                let staged: Vec<(u32, &[u8])> = batch
                    .staged
                    .iter()
                    .map(|(id, bytes)| (*id, bytes.as_slice()))
                    .collect();
                let report = engine
                    .flush(DecodedBatch {
                        records: &records,
                        strings: &strings,
                        staged_bytes: &staged,
                    })
                    .map_err(|error| {
                        failure(
                            "ReplayError",
                            format_args!("batch {}: {error}", summary.batches),
                        )
                    })?;
                if report.applied as usize != records.len() {
                    return Err(failure(
                        "ReplayError",
                        format_args!(
                            "batch {}: the engine applied {} of {} records",
                            summary.batches,
                            report.applied,
                            records.len()
                        ),
                    ));
                }
                decoded.commit();
                summary.batches += 1;
                summary.records += records.len() as u64;
            }
            TapEvent::Frame(frame) => {
                if frame.document != DocumentId::ROOT.0 {
                    continue;
                }
                let media = frame.media.state().ok_or_else(|| {
                    failure("ReplayError", "the recording has an unknown media code")
                })?;
                let tick = tick_for(&frame, base);
                let offsets: Vec<_> = frame.scroll.iter().map(|scroll| scroll.offset()).collect();
                engine
                    .update_layout(&FrameInput {
                        tick,
                        media,
                        scroll: ScrollSync {
                            frame: frame.scroll_frame,
                            tick: frame.scroll_tick,
                            offsets: &offsets,
                        },
                    })
                    .map_err(|error| {
                        failure(
                            "ReplayError",
                            format_args!("frame {}: {error}", frame.sequence),
                        )
                    })?;
                let (tree, mirror) = engine.snapshot();
                painter
                    .commit_documents(
                        &tick,
                        tree,
                        mirror,
                        WindowDocuments {
                            children: &[],
                            menu: None,
                        },
                        FrameFocus {
                            active_document: DocumentId(frame.active_document),
                            window_active: frame.window_active,
                        },
                    )
                    .map_err(|error| {
                        failure(
                            "ReplayError",
                            format_args!("frame {}: {error}", frame.sequence),
                        )
                    })?;
                summary.frames += 1;
                last = Some(tick);
                on_frame(ReplayedFrame {
                    frame: &frame,
                    tick,
                    tree,
                    render: &mut render,
                })?;
            }
            TapEvent::Asset(_) => {
                return Err(failure(
                    "ReplayError",
                    "the recording has an asset after its first batch",
                ));
            }
            TapEvent::Header(_) | TapEvent::End { .. } => {}
        }
        match reader.next_event() {
            Ok(Some(event)) => next = Some(event),
            Ok(None) => {}
            Err(error) => summary.cut = Some(error),
        }
    }
    summary.end_flags = reader.end_flags();
    Ok(Replayed {
        summary,
        render,
        last,
    })
}

/// How many frames a replay renders to pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayFrames {
    /// None: lay out and paint only, with no GPU adapter.
    None,
    /// The last frame.
    Last,
    /// Every frame.
    All,
}

#[derive(Clone, Debug)]
pub struct ReplayRequest {
    /// The recording.
    pub input: std::path::PathBuf,
    pub frames: ReplayFrames,
    pub gpu_adapter: crate::GpuAdapter,
    /// Where `All` writes `frame-<sequence>.png`. Unused otherwise.
    pub frames_dir: Option<std::path::PathBuf>,
}

/// One replayed frame's numbers, for a text dump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayFrameLine {
    pub sequence: u64,
    pub fragments: usize,
    pub device: [u32; 2],
}

#[derive(Debug)]
pub struct ReplayOutput {
    pub summary: ReplaySummary,
    pub frames: Vec<ReplayFrameLine>,
    /// The last frame, when `frames` asked for pixels.
    pub last_png: Option<crate::Png>,
    /// Files `All` wrote.
    pub files: Vec<std::path::PathBuf>,
}

/// Replay a recording, optionally rendering frames on the GPU.
pub fn replay_journal(request: ReplayRequest) -> Result<ReplayOutput, HostError> {
    let file = std::fs::File::open(&request.input).map_err(|error| {
        failure(
            "ReplayError",
            format_args!("{}: {error}", request.input.display()),
        )
    })?;
    let mut renderer = match request.frames {
        ReplayFrames::None => None,
        _ => Some(
            pollster::block_on(oxreact_gpu::StaticRenderer::headless_on(
                request.gpu_adapter,
            ))
            .map_err(|error| failure("GpuError", error))?,
        ),
    };
    let mut lines = Vec::new();
    let mut files = Vec::new();
    let mut error = None;
    let mut replayed = replay_tap(std::io::BufReader::new(file), |frame| {
        lines.push(ReplayFrameLine {
            sequence: frame.frame.sequence,
            fragments: frame.tree.nodes.len(),
            device: frame.frame.device,
        });
        if request.frames == ReplayFrames::All
            && error.is_none()
            && let Some(renderer) = renderer.as_mut()
        {
            let png = render_latched(frame.render, renderer, frame.tick)?;
            if let Some(dir) = &request.frames_dir {
                let path = dir.join(format!("frame-{:06}.png", frame.frame.sequence));
                match std::fs::write(&path, png) {
                    Ok(()) => files.push(path),
                    Err(cause) => {
                        error = Some(failure(
                            "ReplayError",
                            format_args!("{}: {cause}", path.display()),
                        ));
                    }
                }
            }
        }
        Ok(())
    })?;
    if let Some(error) = error {
        return Err(error);
    }
    let last_png = match (request.frames, renderer.as_mut(), replayed.last) {
        (ReplayFrames::Last | ReplayFrames::All, Some(renderer), Some(tick)) => {
            Some(render_latched(&mut replayed.render, renderer, tick)?)
        }
        _ => None,
    };
    Ok(ReplayOutput {
        summary: replayed.summary,
        frames: lines,
        last_png,
        files,
    })
}

fn render_latched(
    render: &mut RenderPipeline,
    renderer: &mut oxreact_gpu::StaticRenderer,
    tick: FrameTick,
) -> Result<crate::Png, HostError> {
    let latched = render
        .adopt(renderer, tick, false)?
        .ok_or_else(|| failure("ReplayError", "the replayed frame did not latch"))?;
    let rgba = renderer
        .render_rgba(latched.frame)
        .map_err(|error| failure("GpuError", error))?;
    crate::encode_png(tick.viewport.device, &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(path: &str, mime: &str, bytes: &[u8]) -> Asset {
        Asset {
            path: path.into(),
            mime: mime.into(),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn recorded_assets_become_a_pack_with_the_same_entries() {
        let assets = [
            asset("/z.png", "image/png", &[1, 2, 3]),
            asset("/a.css", "text/css; charset=utf-8", b"b{}"),
            asset("/data.custom", "application/vnd.test", &[9; 100]),
            asset("/empty.txt", "text/plain; charset=utf-8", b""),
        ];
        let pack = pack_from_assets(&assets).unwrap();
        let paths: Vec<_> = pack.paths().collect();
        assert_eq!(paths, ["/a.css", "/data.custom", "/empty.txt", "/z.png"]);
        for source in &assets {
            let read = pack.read_entry(&source.path).unwrap().unwrap();
            assert_eq!(
                read.bytes.as_ref(),
                source.bytes.as_slice(),
                "{}",
                source.path
            );
            assert_eq!(read.mime, source.mime, "{}", source.path);
        }
    }

    #[test]
    fn a_repeated_asset_path_is_refused() {
        let assets = [asset("/a", "text/css", b""), asset("/a", "text/css", b"x")];
        assert!(pack_from_assets(&assets).is_err());
    }

    #[test]
    fn gaps_name_what_the_recording_left_out() {
        let summary = ReplaySummary {
            header: TapHeader::new("0.6.0", "linux-x86_64", 0, tap_flags::REMOTE_ASSETS),
            end_flags: Some(tap_flags::OTHER_WINDOWS),
            batches: 0,
            records: 0,
            frames: 0,
            cut: None,
        };
        assert_eq!(summary.gaps().len(), 2);
        let open = ReplaySummary {
            end_flags: None,
            ..summary
        };
        assert!(open.gaps().contains(&"the recording has no end marker"));
    }

    /// Run the app live with a tap, then replay the recording and compare what
    /// the painter committed. No GPU: both sides stop at the committed frame.
    #[test]
    fn a_recorded_session_replays_to_the_frame_the_live_run_committed() {
        use crate::document::{DocumentChannels, DocumentControl, runner};
        use oxreact_compositor::{FrameMailbox, Painter};
        use oxreact_js::document::InitialViewport;
        use oxreact_types::render::resource_channel;

        let pack = Arc::new(
            Pack::open(
                &std::fs::File::open(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/pack/basic.appended.bin"
                ))
                .unwrap(),
            )
            .unwrap(),
        );
        document::initialize_v8();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.oxjtap");
        let recorder = crate::journal_tap::start(&path, &pack).unwrap();

        let viewport = Viewport {
            css: Size {
                width: 320.,
                height: 240.,
            },
            device: [320, 240],
            scale: 1.,
            epoch: 1,
        };
        let origin = Instant::now();
        let tick = |sequence: u64, millis: u64| {
            let vsync = origin + Duration::from_millis(millis);
            FrameTick {
                sequence,
                vsync,
                present_at: vsync + Duration::from_millis(16),
                commit_deadline: vsync + Duration::from_millis(12),
                viewport,
            }
        };
        let (resources, receiver) = resource_channel();
        let mailbox = Arc::new(FrameMailbox::default());
        let mut live = runner(
            &pack,
            Painter::new(mailbox.clone(), resources.clone()),
            DocumentChannels {
                document: None,
                resources,
                host_requests: std::sync::mpsc::channel().0,
                canvas: None,
                native: None,
                updater: false,
                tap: Some(recorder.clone()),
                inspector: None,
                forced_layout: false,
            },
            InitialViewport {
                tick: tick(0, 0),
                media: document::desktop_media(None),
            },
            true,
            DocumentControl {
                shutdown: Default::default(),
                frame_demand: Default::default(),
            },
            Instant::now,
        )
        .unwrap();
        live.eval(r#"document.getElementById("app").setAttribute("style", "width: 55px; background: #ace");"#)
            .unwrap();
        live.frame(tick(1, 16)).unwrap();
        live.eval(
            r#"const box = document.createElement("div");
               box.style.cssText = "height: 20px; background: #c33";
               box.textContent = "second frame";
               document.body.append(box);"#,
        )
        .unwrap();
        live.frame(tick(2, 32)).unwrap();
        let live_frame = mailbox.take_latest().expect("the live run committed");
        let live_applied = receiver.try_iter().last().map(|message| message.seq);
        assert!(live_applied.is_some());
        drop(live);
        recorder.finish().unwrap();

        let mut sequences = Vec::new();
        let mut replayed = replay_tap(
            std::io::BufReader::new(std::fs::File::open(&path).unwrap()),
            |frame| {
                sequences.push(frame.frame.sequence);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(sequences, [1, 2]);
        assert!(replayed.summary.cut.is_none());
        assert_eq!(replayed.summary.end_flags, Some(0));
        assert!(replayed.summary.batches >= 2);
        let replay_frame = replayed
            .render
            .adopt_without_renderer(viewport)
            .expect("the replay committed")
            .clone();
        let painted = format!("{:?}", live_frame.frame.display_list);
        assert!(
            painted.matches("Rect").count() >= 3,
            "the comparison is not vacuous: the page paints boxes"
        );
        assert_eq!(
            format!("{:?}", live_frame.frame.display_list),
            format!("{:?}", replay_frame.frame.display_list),
            "replay paints the same display list the live run committed"
        );
    }
}
