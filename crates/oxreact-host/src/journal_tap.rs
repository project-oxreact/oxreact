// SPDX-License-Identifier: MIT
//! Starts a journal recording for a run: the file, its header and the pack's
//! assets.

use std::{
    fs::{File, OpenOptions, TryLockError},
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

/// Opens the recording file without truncating it, takes an exclusive lock
/// that the writer keeps until the file closes, and only then empties it. A
/// file another process is recording to stays intact and the second recorder
/// fails instead.
fn create(path: &Path) -> Result<File, HostError> {
    let problem = |error: &dyn std::fmt::Display| {
        failure("RecordError", format_args!("{}: {error}", path.display()))
    };
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|error| problem(&error))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(problem(&"another process is recording to this file"));
        }
        Err(TryLockError::Error(error)) => return Err(problem(&error)),
    }
    file.set_len(0).map_err(|error| problem(&error))?;
    Ok(file)
}

/// Create `path`, write the header and every replayable pack entry, and start
/// the writer thread. Prints one stderr line, because the file holds the
/// app's text and assets.
pub(crate) fn start(path: &Path, pack: &Pack) -> Result<Arc<TapRecorder>, HostError> {
    let dev = crate::document::document_location(pack)?.1;
    let file = create(path)?;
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
    fn a_file_another_recorder_holds_is_not_truncated() {
        let pack = Pack::open(
            &File::open(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/pack/basic.appended.bin"
            ))
            .unwrap(),
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.oxjtap");
        let first = start(&path, &pack).unwrap();
        // The writer flushes on a timer; wait for the header to reach the file.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::fs::metadata(&path).unwrap().len() == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the first recorder never wrote its header"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let before = std::fs::metadata(&path).unwrap().len();
        let error = start(&path, &pack).unwrap_err();
        assert!(
            error.to_string().contains("another process is recording"),
            "{error}"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            before,
            "the second recorder emptied the first one's file"
        );
        first.finish().unwrap();
        // Once it is closed, the path can be recorded to again, from empty.
        drop(first);
        let second = start(&path, &pack).unwrap();
        second.finish().unwrap();
    }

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
