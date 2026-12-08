// SPDX-License-Identifier: MIT
//! External OS file-drop batching, URI-list parsing, and test-control `input.drop`.
//!
//! Winit delivers multi-file hovers and drops as one `WindowEvent` per path in
//! a single event-loop turn without pointer coordinates. `DropTracker` buffers
//! those paths per window and flushes them in `before_wait`, querying the live
//! pointer position once per turn and reading file bytes lazily only on drop.
//! Winit reports macOS, Windows and X11 drags only on enter, drop and leave,
//! so while a drag hovers the window the host polls the cursor and turns each
//! move into another hover: `dragenter`, `dragover` and `dragleave` then
//! follow the pointer across elements as they do in a browser.

use std::path::PathBuf;

use oxreact_types::{
    Point,
    host::{DropInput, FileHandle, HostError},
};
#[cfg(target_os = "linux")]
use url::Url;

use crate::{
    control::{DropControl, DropKind},
    failure, services,
};

/// Per-window batcher for winit's `HoveredFile`, `HoveredFileCancelled`, and
/// `DroppedFile` events.
#[derive(Debug, Default)]
pub(crate) struct DropTracker {
    active: bool,
    pending_hover: Vec<PathBuf>,
    pending_drop: Vec<PathBuf>,
    pending_leave: bool,
    last_css: Option<Point>,
    mimes: Box<[String]>,
}

impl DropTracker {
    pub(crate) fn hovered_file(&mut self, path: PathBuf) {
        self.pending_leave = false;
        self.pending_hover.push(path);
    }

    pub(crate) fn hovered_file_cancelled(&mut self) {
        self.pending_hover.clear();
        self.pending_drop.clear();
        if self.active {
            self.pending_leave = true;
        }
    }

    pub(crate) fn dropped_file(&mut self, path: PathBuf) {
        self.pending_leave = false;
        self.pending_drop.push(path);
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending_hover.is_empty() || !self.pending_drop.is_empty() || self.pending_leave
    }

    /// Flushes any accumulated OS drop events using `css` as the queried window
    /// cursor coordinate (falling back to the last known position or `(0, 0)`).
    pub(crate) fn flush(&mut self, css: Option<Point>) -> Vec<DropInput> {
        let mut out = Vec::new();

        if !self.pending_hover.is_empty() {
            let paths = std::mem::take(&mut self.pending_hover);
            let mimes: Box<[String]> = paths.iter().map(|p| services::guess_mime(p)).collect();
            let pos = css.or(self.last_css).unwrap_or(Point { x: 0.0, y: 0.0 });
            self.last_css = Some(pos);
            self.active = true;
            self.mimes = mimes.clone();
            out.push(DropInput::Hover { css: pos, mimes });
        }

        if !self.pending_drop.is_empty() {
            let paths = std::mem::take(&mut self.pending_drop);
            let pos = css.or(self.last_css).unwrap_or(Point { x: 0.0, y: 0.0 });
            // Winit emits HoveredFile once on window enter, not on motion during
            // an OS drag. Emit a fresh Hover at the drop coordinates whenever
            // the pointer moved or no Hover preceded the drop, so dragenter and
            // dragover run against the actual drop zone before Drop arrives.
            if !self.active || self.last_css != Some(pos) {
                let mimes: Box<[String]> = paths.iter().map(|p| services::guess_mime(p)).collect();
                out.push(DropInput::Hover { css: pos, mimes });
            }
            let files = read_dropped_files(&paths);
            self.active = false;
            self.last_css = None;
            if files.is_empty() {
                out.push(DropInput::Leave { css: pos });
            } else {
                out.push(DropInput::Drop {
                    css: pos,
                    files: files.into_boxed_slice(),
                });
            }
        } else if self.pending_leave {
            self.pending_leave = false;
            if self.active {
                let pos = css.or(self.last_css).unwrap_or(Point { x: 0.0, y: 0.0 });
                self.active = false;
                self.last_css = None;
                out.push(DropInput::Leave { css: pos });
            }
        }

        out
    }

    /// True while OS files hover the window between enter and drop or leave.
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Returns a hover at `css` when an active drag's live cursor moved inside
    /// the `width` x `height` CSS viewport since the last reported position.
    pub(crate) fn poll(
        &mut self,
        css: Option<Point>,
        width: f32,
        height: f32,
    ) -> Option<DropInput> {
        if !self.active || self.has_pending() {
            return None;
        }
        let css = css.filter(|p| (0.0..width).contains(&p.x) && (0.0..height).contains(&p.y))?;
        if self.last_css == Some(css) {
            return None;
        }
        self.last_css = Some(css);
        Some(DropInput::Hover {
            css,
            mimes: self.mimes.clone(),
        })
    }
}

/// Lazily reads dropped OS files from disk, skipping directories or unreadable
/// entries with a stderr diagnostic rather than aborting the whole drop.
pub(crate) fn read_dropped_files(paths: &[PathBuf]) -> Vec<FileHandle> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        match services::read_file(path) {
            Ok(handle) => files.push(handle),
            Err(error) => {
                eprintln!(
                    "oxreact-runtime: skipping dropped path {}: {}",
                    path.display(),
                    error.message
                );
            }
        }
    }
    files
}

/// Converts a test-control `input.drop` request into the same `DropInput`
/// payload used by native OS drops.
pub(crate) fn control_drop_input(args: &DropControl) -> Result<DropInput, HostError> {
    match args.kind {
        DropKind::Hover => {
            if !args.x.is_finite() || !args.y.is_finite() {
                return Err(failure("ControlError", "drop coordinates must be finite"));
            }
            let mimes: Box<[String]> = args.paths.iter().map(|p| services::guess_mime(p)).collect();
            Ok(DropInput::Hover {
                css: Point {
                    x: args.x,
                    y: args.y,
                },
                mimes,
            })
        }
        DropKind::Drop => {
            if !args.x.is_finite() || !args.y.is_finite() {
                return Err(failure("ControlError", "drop coordinates must be finite"));
            }
            let mut files = Vec::with_capacity(args.paths.len());
            for path in &args.paths {
                files.push(services::read_file(path)?);
            }
            Ok(DropInput::Drop {
                css: Point {
                    x: args.x,
                    y: args.y,
                },
                files: files.into_boxed_slice(),
            })
        }
        DropKind::Leave => Ok(DropInput::Leave {
            css: Point {
                x: args.x,
                y: args.y,
            },
        }),
    }
}

/// Parses an RFC 2483 `text/uri-list` payload into local filesystem paths.
///
/// Ignores comment lines (`#...`), blank lines, and non-`file://` URIs.
#[cfg(target_os = "linux")]
pub(crate) fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Ok(url) = Url::parse(line)
            && url.scheme() == "file"
            && let Ok(path) = url.to_file_path()
        {
            paths.push(path);
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn tracker_batches_hovers_without_reading_and_emits_hover_before_moved_drop() {
        let dir = std::env::temp_dir().join(format!("oxreact-drop-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("note.txt");
        let b = dir.join("pic.png");
        fs::write(&a, b"alpha").unwrap();
        fs::write(&b, b"\x89PNG").unwrap();

        let mut tracker = DropTracker::default();
        // Hover with a nonexistent path proves hover never reads from disk.
        let missing = dir.join("not-created-yet.json");
        tracker.hovered_file(a.clone());
        tracker.hovered_file(missing);
        assert!(tracker.has_pending());
        let events = tracker.flush(Some(Point { x: 10.0, y: 20.0 }));
        assert_eq!(events.len(), 1);
        match &events[0] {
            DropInput::Hover { css, mimes } => {
                assert_eq!(*css, Point { x: 10.0, y: 20.0 });
                assert_eq!(mimes.as_ref(), ["text/plain", "application/json"]);
            }
            other => panic!("expected Hover, got {other:?}"),
        }

        // Drop at a new coordinate emits a fresh Hover at the drop point before Drop.
        tracker.dropped_file(a.clone());
        tracker.dropped_file(b.clone());
        let events = tracker.flush(Some(Point { x: 150.0, y: 90.0 }));
        assert_eq!(events.len(), 2);
        assert!(matches!(
            &events[0],
            DropInput::Hover { css, mimes }
                if *css == Point { x: 150.0, y: 90.0 }
                && mimes.as_ref() == ["text/plain", "image/png"]
        ));
        match &events[1] {
            DropInput::Drop { css, files } => {
                assert_eq!(*css, Point { x: 150.0, y: 90.0 });
                assert_eq!(files.len(), 2);
                assert_eq!(files[0].name, "note.txt");
                assert_eq!(files[0].bytes.as_ref(), b"alpha");
                assert_eq!(files[1].name, "pic.png");
                assert_eq!(files[1].bytes.as_ref(), b"\x89PNG");
            }
            other => panic!("expected Drop, got {other:?}"),
        }

        // Hover followed by cancel emits Leave.
        tracker.hovered_file(a);
        let _ = tracker.flush(Some(Point { x: 5.0, y: 5.0 }));
        // Polling reports each move inside the viewport once, with the hover's types.
        assert!(
            tracker
                .poll(Some(Point { x: 5.0, y: 5.0 }), 100.0, 100.0)
                .is_none()
        );
        assert!(matches!(
            tracker.poll(Some(Point { x: 40.0, y: 60.0 }), 100.0, 100.0),
            Some(DropInput::Hover { css, mimes })
                if css == Point { x: 40.0, y: 60.0 } && mimes.as_ref() == ["text/plain"]
        ));
        assert!(
            tracker
                .poll(Some(Point { x: 40.0, y: 60.0 }), 100.0, 100.0)
                .is_none()
        );
        assert!(
            tracker
                .poll(Some(Point { x: -1.0, y: 60.0 }), 100.0, 100.0)
                .is_none()
        );
        assert!(tracker.poll(None, 100.0, 100.0).is_none());
        tracker.hovered_file_cancelled();
        let events = tracker.flush(None);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], DropInput::Leave { .. }));
        assert!(
            tracker
                .poll(Some(Point { x: 7.0, y: 7.0 }), 100.0, 100.0)
                .is_none()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parse_uri_list_handles_crlf_comments_and_percent_encoding() {
        let payload = "# comment\r\nfile:///tmp/hello%20world.txt\r\nhttps://example.com/a\r\n\r\nfile:///tmp/plain.png\n";
        let paths = parse_uri_list(payload);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/tmp/hello world.txt"),
                PathBuf::from("/tmp/plain.png"),
            ]
        );
    }

    #[test]
    fn control_drop_input_reads_files_on_drop_and_guesses_mimes_on_hover() {
        let dir = std::env::temp_dir().join(format!("oxreact-drop-ctl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("doc.md");
        fs::write(&file, b"# hi").unwrap();

        let hover = control_drop_input(&DropControl {
            kind: DropKind::Hover,
            x: 12.0,
            y: 34.0,
            paths: vec![dir.join("absent.txt")],
        })
        .unwrap();
        assert!(matches!(
            hover,
            DropInput::Hover { css, mimes }
                if css == Point { x: 12.0, y: 34.0 } && mimes.as_ref() == ["text/plain"]
        ));

        let drop = control_drop_input(&DropControl {
            kind: DropKind::Drop,
            x: 12.0,
            y: 34.0,
            paths: vec![file],
        })
        .unwrap();
        match drop {
            DropInput::Drop { css, files } => {
                assert_eq!(css, Point { x: 12.0, y: 34.0 });
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name, "doc.md");
                assert_eq!(files[0].bytes.as_ref(), b"# hi");
            }
            other => panic!("expected Drop, got {other:?}"),
        }

        assert!(
            control_drop_input(&DropControl {
                kind: DropKind::Drop,
                x: 0.0,
                y: 0.0,
                paths: vec![dir.join("missing.txt")],
            })
            .is_err()
        );
        assert!(matches!(
            control_drop_input(&DropControl {
                kind: DropKind::Leave,
                x: 0.0,
                y: 0.0,
                paths: Vec::new(),
            })
            .unwrap(),
            DropInput::Leave { .. }
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
