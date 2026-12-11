// SPDX-License-Identifier: MIT
//! Starts a journal recording for a run: the file, its header and the pack's
//! assets.

use std::{
    fs::File,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use oxreact_assets::Pack;
use oxreact_journal::{Asset, TapHeader, TapRecorder, tap_flags};

use crate::{HostError, failure};

/// Whether replay needs this entry. Script modules and source maps are never
/// read by a replay, which runs no JavaScript, and are the bulk of a pack.
fn replayed(path: &str, mime: &str) -> bool {
    let script = mime.contains("javascript") || mime.contains("ecmascript");
    !(script || path.ends_with(".map") || path.ends_with(".wasm"))
}

/// Create `path`, write the header and every replayable pack entry, and start
/// the writer thread. Prints one stderr line, because the file holds the
/// app's text and assets.
pub(crate) fn start(path: &Path, pack: &Pack) -> Result<Arc<TapRecorder>, HostError> {
    let dev = crate::document::document_location(pack)?.1;
    let file = File::create(path)
        .map_err(|error| failure("RecordError", format_args!("{}: {error}", path.display())))?;
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let header = TapHeader::new(
        env!("CARGO_PKG_VERSION"),
        &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        created,
        if dev { tap_flags::REMOTE_ASSETS } else { 0 },
    );
    let mut assets = Vec::new();
    for entry in pack.paths() {
        let asset = pack
            .read_entry(entry)
            .map_err(|error| failure("RecordError", format_args!("{entry}: {error}")))?
            .ok_or_else(|| failure("RecordError", format_args!("{entry}: missing")))?;
        if replayed(entry, asset.mime) {
            assets.push(Asset {
                path: entry.to_owned(),
                mime: asset.mime.to_owned(),
                bytes: asset.bytes.to_vec(),
            });
        }
    }
    let recorder = TapRecorder::start(file, &header, assets)
        .map_err(|error| failure("RecordError", format_args!("{}: {error}", path.display())))?;
    eprintln!(
        "oxreact: recording the journal to {}; the file holds the app's text and assets",
        path.display()
    );
    Ok(recorder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_maps_and_wasm_are_left_out_of_a_recording() {
        assert!(!replayed(
            "/assets/app.js",
            "text/javascript; charset=utf-8"
        ));
        assert!(!replayed("/assets/app.mjs", "application/javascript"));
        assert!(!replayed("/assets/app.js.map", "application/json"));
        assert!(!replayed("/assets/engine.wasm", "application/wasm"));
        assert!(replayed("/styles/app.css", "text/css; charset=utf-8"));
        assert!(replayed("/logo.png", "image/png"));
        assert!(replayed(
            "/__oxreact/document.bin",
            "application/octet-stream"
        ));
    }
}
