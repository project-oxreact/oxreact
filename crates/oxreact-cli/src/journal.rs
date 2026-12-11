// SPDX-License-Identifier: MIT
//! Reads a journal recording for `oxreact inspect --journal`. It decodes the
//! tap file's structure only: no engine, no layout and no GPU.

use std::fmt::Write as _;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use oxreact_journal::{TapError, TapEvent, TapReader, tap_flags};
use oxreact_types::journal::{BATCH_HEADER_SIZE, BatchHeader};
use serde::Serialize;

use crate::error::CliError;

#[derive(Clone, Debug, Serialize)]
pub struct JournalInspection {
    pub runtime_version: String,
    pub platform: String,
    pub created_unix: u64,
    pub journal_version: u32,
    /// What the recording did not capture.
    pub gaps: Vec<&'static str>,
    pub assets: Vec<AssetSummary>,
    pub batches: u64,
    pub batch_bytes: u64,
    pub records: u64,
    pub canvas_blobs: u64,
    pub frames: u64,
    pub first_viewport: Option<Viewport>,
    /// The file ended with its End event.
    pub complete: bool,
    /// Why reading stopped early, if it did.
    pub cut: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AssetSummary {
    pub path: String,
    pub mime: String,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Viewport {
    pub css: [f32; 2],
    pub device: [u32; 2],
    pub scale: f64,
}

/// A file that is not a recording, or one of another version, is an error. A
/// recording that was cut short is reported with what came before the cut.
pub fn inspect_journal(path: &Path) -> Result<JournalInspection, CliError> {
    let file = File::open(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let usage = |error: TapError| CliError::Usage(format!("{}: {error}", path.display()));
    let mut reader = TapReader::new(BufReader::new(file)).map_err(usage)?;
    let header = reader.header().clone();
    let mut info = JournalInspection {
        runtime_version: header.runtime_version.clone(),
        platform: header.platform.clone(),
        created_unix: header.created_unix,
        journal_version: header.journal_version,
        gaps: Vec::new(),
        assets: Vec::new(),
        batches: 0,
        batch_bytes: 0,
        records: 0,
        canvas_blobs: 0,
        frames: 0,
        first_viewport: None,
        complete: false,
        cut: None,
    };
    loop {
        match reader.next_event() {
            Ok(Some(TapEvent::Asset(asset))) => info.assets.push(AssetSummary {
                path: asset.path,
                mime: asset.mime,
                bytes: asset.bytes.len(),
            }),
            Ok(Some(TapEvent::Batch(batch))) => {
                info.batches += 1;
                info.batch_bytes += batch.bytes.len() as u64;
                info.canvas_blobs += batch.staged.len() as u64;
                if let Some(head) = batch.bytes.first_chunk::<BATCH_HEADER_SIZE>() {
                    info.records += u64::from(BatchHeader::decode(head).record_bytes) / 16;
                }
            }
            Ok(Some(TapEvent::Frame(frame))) => {
                info.frames += 1;
                info.first_viewport.get_or_insert(Viewport {
                    css: frame.css,
                    device: frame.device,
                    scale: frame.scale,
                });
            }
            Ok(Some(TapEvent::Header(_) | TapEvent::End { .. })) => {}
            Ok(None) => {
                info.complete = true;
                break;
            }
            Err(error) => {
                info.cut = Some(error.to_string());
                break;
            }
        }
    }
    let flags = header.flags | reader.end_flags().unwrap_or(0);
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
            "assets loaded from the dev server are missing",
        ),
        (
            tap_flags::INCOMPLETE,
            "the recorder stopped early because the disk could not keep up",
        ),
    ] {
        if flags & flag != 0 {
            info.gaps.push(text);
        }
    }
    Ok(info)
}

pub fn format_journal(info: &JournalInspection) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "journal recording: oxreact {} on {} (journal format {})",
        info.runtime_version, info.platform, info.journal_version
    );
    let asset_bytes: usize = info.assets.iter().map(|asset| asset.bytes).sum();
    let _ = writeln!(out, "assets: {} ({asset_bytes} bytes)", info.assets.len());
    for asset in &info.assets {
        let _ = writeln!(out, "  {} {} {} bytes", asset.path, asset.mime, asset.bytes);
    }
    let _ = writeln!(
        out,
        "batches: {} ({} records, {} bytes, {} canvas blobs)",
        info.batches, info.records, info.batch_bytes, info.canvas_blobs
    );
    let _ = write!(out, "frames: {}", info.frames);
    if let Some(viewport) = info.first_viewport {
        let _ = write!(
            out,
            " (first {}x{} CSS pixels at {}x, {}x{} device pixels)",
            viewport.css[0],
            viewport.css[1],
            viewport.scale,
            viewport.device[0],
            viewport.device[1]
        );
    }
    out.push('\n');
    for gap in &info.gaps {
        let _ = writeln!(out, "note: {gap}");
    }
    match (&info.cut, info.complete) {
        (Some(cut), _) => {
            let _ = writeln!(out, "cut short: {cut}");
        }
        (None, true) => {}
        (None, false) => out.push_str("no end marker\n"),
    }
    out
}
