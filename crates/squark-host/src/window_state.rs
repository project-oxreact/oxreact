// SPDX-License-Identifier: MIT
//! Persisted window geometry: the versioned store and the pure placement rules.
//!
//! The runtime owns one `Store` per app and one snapshot per persistent window
//! label. Files live under the app's existing per-user data directory. The
//! window lifecycle, debouncing and the public APIs are wired in separately;
//! this module only reads, writes and places snapshots.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use winit::{monitor::MonitorHandle, window::Window};

/// Current on-disk snapshot version. Unknown versions are ignored on read.
pub(crate) const VERSION: u32 = 1;
const WINDOW_STATE_DIR: &str = "window-state";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One persistent label's normal bounds and window state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedWindow {
    pub version: u32,
    pub label: String,
    pub normal: NormalBounds,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<MonitorHint>,
    pub maximized: bool,
    pub fullscreen: bool,
}

/// The last bounds while the window was not maximized, fullscreen or minimized.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NormalBounds {
    /// Logical client size.
    pub width: f64,
    pub height: f64,
    /// Outer position relative to the monitor origin, in logical pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative: Option<[f64; 2]>,
    /// Physical outer position, for a monitor that is no longer present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absolute: Option<[i32; 2]>,
    /// Scale factor when the snapshot was written.
    pub scale: f64,
}

/// The monitor a window was last on, and its scale hint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MonitorHint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

impl SavedWindow {
    fn valid(&self) -> bool {
        self.version == VERSION
            && !self.label.is_empty()
            && self.normal.width.is_finite()
            && self.normal.height.is_finite()
            && self.normal.width > 0.0
            && self.normal.height > 0.0
            && self.normal.scale.is_finite()
            && self.normal.scale > 0.0
            && self
                .normal
                .relative
                .is_none_or(|position| position[0].is_finite() && position[1].is_finite())
            && self.monitor.as_ref().is_none_or(MonitorHint::valid)
    }
}

impl MonitorHint {
    fn valid(&self) -> bool {
        self.width > 0 && self.height > 0 && self.scale.is_finite() && self.scale > 0.0
    }
}

/// A window-state directory for one app, with one file per label.
#[derive(Clone, Debug)]
pub(crate) struct Store {
    directory: PathBuf,
}

impl Store {
    /// `app_directory` is the app's existing data directory
    /// (`.../strange-quark/app-<hex>`), not the user-wide root.
    pub(crate) fn new(app_directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: app_directory.into().join(WINDOW_STATE_DIR),
        }
    }

    pub(crate) fn load(&self, label: &str) -> io::Result<Option<SavedWindow>> {
        let path = self.path(label);
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let snapshot: SavedWindow = match serde_json::from_slice(&bytes) {
            Ok(snapshot) => snapshot,
            Err(_) => return Ok(None),
        };
        Ok((snapshot.label == label && snapshot.valid()).then_some(snapshot))
    }

    pub(crate) fn save(&self, snapshot: &SavedWindow) -> io::Result<()> {
        if !snapshot.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid window state snapshot",
            ));
        }
        create_directory(&self.directory)?;
        let bytes = serde_json::to_vec_pretty(snapshot)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let target = self.path(&snapshot.label);
        let temporary = self.directory.join(format!(
            ".{}.{}.{}.tmp",
            file_key(&snapshot.label),
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = fs::File::create(&temporary)?;
            file.write_all(&bytes)?;
            drop(file);
            fs::rename(&temporary, &target)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn path(&self, label: &str) -> PathBuf {
        self.directory.join(format!("{}.json", file_key(label)))
    }
}

fn create_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
    }
}

fn file_key(label: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, label.as_bytes());
    let mut key = String::with_capacity(digest.as_ref().len() * 2);
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    key
}

/// How long normal geometry must stay unchanged before it is written.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(500);

/// Per-window lifecycle state: normal bounds, flags, and the debounce deadline.
#[derive(Debug)]
pub(crate) struct Tracker {
    store: Option<Store>,
    label: String,
    persistent: bool,
    can_place: bool,
    normal: Option<NormalBounds>,
    monitor: Option<MonitorHint>,
    maximized: bool,
    fullscreen: bool,
    dirty: Option<Instant>,
    reported_error: bool,
}

impl Tracker {
    pub(crate) fn new(
        store: Option<Store>,
        label: String,
        persistent: bool,
        can_place: bool,
        saved: Option<SavedWindow>,
    ) -> Self {
        let (normal, monitor, maximized, fullscreen) = saved.map_or_else(
            || (None, None, false, false),
            |saved| {
                (
                    Some(saved.normal),
                    saved.monitor,
                    saved.maximized,
                    saved.fullscreen,
                )
            },
        );
        Self {
            store,
            label,
            persistent,
            can_place,
            normal,
            monitor,
            maximized,
            fullscreen,
            dirty: None,
            reported_error: false,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.persistent && self.store.is_some()
    }

    /// Record the window's current state. Normal bounds are only replaced
    /// while the window is genuinely in its normal state, so a resize or move
    /// event from a maximize/fullscreen transition cannot overwrite them.
    pub(crate) fn observe(&mut self, window: &Window, now: Instant, dirty: bool) {
        if !self.enabled() {
            return;
        }
        let maximized = window.is_maximized();
        let fullscreen = window.fullscreen().is_some();
        let minimized = window.is_minimized().unwrap_or(false);
        if !maximized
            && !fullscreen
            && !minimized
            && let Some(normal) = normal_bounds(window)
        {
            self.normal = Some(normal);
            self.monitor = monitor_hint(window);
        }
        self.maximized = maximized;
        self.fullscreen = fullscreen;
        if dirty {
            self.dirty = Some(now + DEBOUNCE);
        }
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.dirty
    }

    /// Write a due debounced snapshot. `None` means no write was due.
    pub(crate) fn flush_due(&mut self, window: &Window, now: Instant) -> Option<io::Result<()>> {
        if self.dirty.is_some_and(|deadline| deadline <= now) {
            self.dirty = None;
            self.observe(window, now, false);
            Some(self.save())
        } else {
            None
        }
    }

    pub(crate) fn save_now(&mut self, window: &Window) -> io::Result<()> {
        self.dirty = None;
        self.observe(window, Instant::now(), false);
        self.save()
    }

    /// Apply a saved snapshot to this live window. `mask` selects the fields
    /// restored for the Tauri plugin; the Rust and JS native APIs use `ALL`.
    pub(crate) fn restore(
        &mut self,
        window: &Window,
        events: &winit::event_loop::ActiveEventLoop,
        mask: RestoreMask,
    ) -> io::Result<()> {
        if !self.enabled() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "window state is not enabled",
            ));
        }
        let Some(saved) = self.store.as_ref().unwrap().load(&self.label)? else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no saved window state",
            ));
        };
        let monitors: Vec<_> = events
            .available_monitors()
            .map(|monitor| Monitor::from_handle(&monitor))
            .collect();
        let primary = events
            .primary_monitor()
            .map(|monitor| Monitor::from_handle(&monitor));
        let current = window.inner_size();
        let placement = place(
            &saved,
            &monitors,
            primary.as_ref(),
            mask,
            Some([current.width, current.height]),
        )
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid window state"))?;
        if let Some([width, height]) = placement.size {
            let _ = window.request_inner_size(winit::dpi::PhysicalSize::new(width, height));
        }
        // Wayland leaves placement to the compositor, so only size and state
        // are restored there.
        if let Some([x, y]) = placement.position.filter(|_| self.can_place) {
            window.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
        }
        if mask.has(MAXIMIZED) {
            window.set_maximized(placement.maximized);
        }
        if mask.has(FULLSCREEN) {
            window.set_fullscreen(
                placement
                    .fullscreen
                    .then_some(winit::window::Fullscreen::Borderless(None)),
            );
        }
        if mask.has(SIZE) {
            self.normal = Some(saved.normal);
        }
        self.monitor = saved.monitor;
        if mask.has(MAXIMIZED) {
            self.maximized = placement.maximized;
        }
        if mask.has(FULLSCREEN) {
            self.fullscreen = placement.fullscreen;
        }
        self.dirty = None;
        Ok(())
    }

    fn save(&mut self) -> io::Result<()> {
        let result = match (&self.store, &self.normal) {
            (Some(store), Some(normal)) => store.save(&SavedWindow {
                version: VERSION,
                label: self.label.clone(),
                normal: *normal,
                monitor: self.monitor.clone(),
                maximized: self.maximized,
                fullscreen: self.fullscreen,
            }),
            _ => Ok(()),
        };
        if let Err(error) = &result
            && !self.reported_error
        {
            self.reported_error = true;
            eprintln!(
                "squark-runtime: could not save window state for {:?}: {error}",
                self.label
            );
        }
        result
    }
}

fn normal_bounds(window: &Window) -> Option<NormalBounds> {
    let size = window.inner_size();
    let scale = window.scale_factor();
    if size.width == 0 || size.height == 0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let position = window.outer_position().ok();
    let monitor = window_monitor(window, position);
    let relative = position.zip(monitor.as_ref()).map(|(position, monitor)| {
        let origin = monitor.position();
        [
            (f64::from(position.x - origin.x) / scale),
            (f64::from(position.y - origin.y) / scale),
        ]
    });
    Some(NormalBounds {
        width: f64::from(size.width) / scale,
        height: f64::from(size.height) / scale,
        relative,
        absolute: position.map(|position| [position.x, position.y]),
        scale,
    })
}

fn monitor_hint(window: &Window) -> Option<MonitorHint> {
    let monitor = window_monitor(window, window.outer_position().ok())?;
    let position = monitor.position();
    let size = monitor.size();
    Some(MonitorHint {
        name: monitor.name(),
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        scale: monitor.scale_factor(),
    })
}

/// `current_monitor` can be empty before the compositor reports the output
/// (Wayland), so fall back to the monitor under the window's outer position.
fn window_monitor(
    window: &Window,
    position: Option<winit::dpi::PhysicalPosition<i32>>,
) -> Option<MonitorHandle> {
    if let Some(monitor) = window.current_monitor() {
        return Some(monitor);
    }
    let monitors: Vec<_> = window.available_monitors().collect();
    let Some(position) = position else {
        return monitors.first().cloned();
    };
    let contains = |monitor: &MonitorHandle| {
        let origin = monitor.position();
        let size = monitor.size();
        let x = i64::from(position.x);
        let y = i64::from(position.y);
        x >= i64::from(origin.x)
            && y >= i64::from(origin.y)
            && x < i64::from(origin.x) + i64::from(size.width)
            && y < i64::from(origin.y) + i64::from(size.height)
    };
    monitors
        .iter()
        .find(|monitor| contains(monitor))
        .or_else(|| {
            monitors.iter().min_by_key(|monitor| {
                let origin = monitor.position();
                let size = monitor.size();
                let center = [
                    i64::from(origin.x) + i64::from(size.width) / 2,
                    i64::from(origin.y) + i64::from(size.height) / 2,
                ];
                let dx = center[0] - i64::from(position.x);
                let dy = center[1] - i64::from(position.y);
                dx * dx + dy * dy
            })
        })
        .cloned()
}

/// Tauri window-state flags. The values deliberately match
/// `@tauri-apps/plugin-window-state`'s `StateFlags`.
pub(crate) const SIZE: u8 = 1 << 0;
pub(crate) const POSITION: u8 = 1 << 1;
pub(crate) const MAXIMIZED: u8 = 1 << 2;
pub(crate) const FULLSCREEN: u8 = 1 << 5;
/// Visibility and decorations are intentionally not persisted.
pub(crate) const SUPPORTED: u8 = SIZE | POSITION | MAXIMIZED | FULLSCREEN;
/// Restore every field this runtime supports.
pub(crate) const ALL: u8 = SUPPORTED;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RestoreMask(u8);

impl RestoreMask {
    pub(crate) const fn new(bits: u8) -> Self {
        Self(bits & SUPPORTED)
    }

    pub(crate) const ALL: Self = Self::new(ALL);

    fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

/// A monitor as the placement rules see it; the host converts winit handles.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Monitor {
    pub name: Option<String>,
    pub position: [i32; 2],
    pub size: [u32; 2],
    pub scale: f64,
}

impl Monitor {
    pub(crate) fn from_handle(handle: &MonitorHandle) -> Self {
        let position = handle.position();
        let size = handle.size();
        Self {
            name: handle.name(),
            position: [position.x, position.y],
            size: [size.width, size.height],
            scale: handle.scale_factor(),
        }
    }
}

/// The physical geometry to apply. `None` leaves the field at its default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub size: Option<[u32; 2]>,
    pub position: Option<[i32; 2]>,
    pub maximized: bool,
    pub fullscreen: bool,
}

/// Choose a monitor, convert the saved logical bounds and clamp them so the
/// outer window stays on that monitor. `current_size` is the explicit size
/// (when the caller overrides the saved size) used to clamp a position-only
/// restore.
pub(crate) fn place(
    saved: &SavedWindow,
    monitors: &[Monitor],
    primary: Option<&Monitor>,
    mask: RestoreMask,
    current_size: Option<[u32; 2]>,
) -> Option<Placement> {
    if !saved.valid() {
        return None;
    }
    let monitor = choose_monitor(saved, monitors, primary);
    let scale = monitor
        .map(|monitor| monitor.scale)
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(saved.normal.scale)
        .max(f64::EPSILON);
    let saved_size = physical_size(saved.normal, scale);
    let size = mask.has(SIZE).then(|| clamp_size(saved_size, monitor));
    let effective_size = size.or(current_size).unwrap_or(saved_size);
    let position = mask
        .has(POSITION)
        .then(|| {
            let monitor = monitor?;
            let raw = raw_position(saved, monitor, scale)?;
            Some(clamp_position(raw, effective_size, monitor))
        })
        .flatten();
    Some(Placement {
        size,
        position,
        maximized: mask.has(MAXIMIZED) && saved.maximized,
        fullscreen: mask.has(FULLSCREEN) && saved.fullscreen,
    })
}

fn choose_monitor<'a>(
    saved: &SavedWindow,
    monitors: &'a [Monitor],
    primary: Option<&'a Monitor>,
) -> Option<&'a Monitor> {
    if let Some(name) = saved
        .monitor
        .as_ref()
        .and_then(|monitor| monitor.name.as_deref())
        && let Some(monitor) = monitors
            .iter()
            .find(|monitor| monitor.name.as_deref() == Some(name))
    {
        return Some(monitor);
    }
    let absolute = saved
        .normal
        .absolute
        .or_else(|| saved.monitor.as_ref().map(|monitor| [monitor.x, monitor.y]));
    if let Some(position) = absolute {
        if let Some(monitor) = monitors.iter().find(|monitor| contains(monitor, position)) {
            return Some(monitor);
        }
        if let Some(monitor) = monitors.iter().min_by_key(|monitor| {
            let center = [
                i64::from(monitor.position[0]) + i64::from(monitor.size[0]) / 2,
                i64::from(monitor.position[1]) + i64::from(monitor.size[1]) / 2,
            ];
            let dx = center[0] - i64::from(position[0]);
            let dy = center[1] - i64::from(position[1]);
            dx * dx + dy * dy
        }) {
            return Some(monitor);
        }
    }
    primary.or_else(|| monitors.first())
}

fn contains(monitor: &Monitor, position: [i32; 2]) -> bool {
    let x = i64::from(position[0]);
    let y = i64::from(position[1]);
    x >= i64::from(monitor.position[0])
        && y >= i64::from(monitor.position[1])
        && x < i64::from(monitor.position[0]) + i64::from(monitor.size[0])
        && y < i64::from(monitor.position[1]) + i64::from(monitor.size[1])
}

fn physical_size(bounds: NormalBounds, scale: f64) -> [u32; 2] {
    [
        (bounds.width * scale)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32,
        (bounds.height * scale)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32,
    ]
}

fn clamp_size(size: [u32; 2], monitor: Option<&Monitor>) -> [u32; 2] {
    monitor.map_or(size, |monitor| {
        [
            size[0].clamp(1, monitor.size[0].max(1)),
            size[1].clamp(1, monitor.size[1].max(1)),
        ]
    })
}

fn raw_position(saved: &SavedWindow, monitor: &Monitor, scale: f64) -> Option<[i32; 2]> {
    if let Some(relative) = saved.normal.relative {
        return Some([
            monitor.position[0] + (relative[0] * scale).round() as i32,
            monitor.position[1] + (relative[1] * scale).round() as i32,
        ]);
    }
    saved.normal.absolute
}

fn clamp_position(position: [i32; 2], size: [u32; 2], monitor: &Monitor) -> [i32; 2] {
    let max_x = i64::from(monitor.position[0]) + i64::from(monitor.size[0])
        - i64::from(size[0].min(monitor.size[0]));
    let max_y = i64::from(monitor.position[1]) + i64::from(monitor.size[1])
        - i64::from(size[1].min(monitor.size[1]));
    [
        i64::from(position[0]).clamp(
            i64::from(monitor.position[0]),
            max_x.max(i64::from(monitor.position[0])),
        ) as i32,
        i64::from(position[1]).clamp(
            i64::from(monitor.position[1]),
            max_y.max(i64::from(monitor.position[1])),
        ) as i32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        label: &str,
        width: f64,
        height: f64,
        relative: Option<[f64; 2]>,
        absolute: Option<[i32; 2]>,
        monitor: Option<MonitorHint>,
    ) -> SavedWindow {
        SavedWindow {
            version: VERSION,
            label: label.into(),
            normal: NormalBounds {
                width,
                height,
                relative,
                absolute,
                scale: 1.0,
            },
            monitor,
            maximized: false,
            fullscreen: false,
        }
    }

    fn monitor(name: &str, position: [i32; 2], size: [u32; 2], scale: f64) -> Monitor {
        Monitor {
            name: Some(name.into()),
            position,
            size,
            scale,
        }
    }

    fn hint(name: &str, position: [i32; 2], size: [u32; 2], scale: f64) -> MonitorHint {
        MonitorHint {
            name: Some(name.into()),
            x: position[0],
            y: position[1],
            width: size[0],
            height: size[1],
            scale,
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "squark-window-state-{name}-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn store_round_trips_and_replaces_one_label() {
        let root = temp_root("round-trip");
        let store = Store::new(&root);
        let mut first = snapshot("main", 800.0, 600.0, Some([10.0, 20.0]), None, None);
        store.save(&first).unwrap();
        assert_eq!(store.load("main").unwrap(), Some(first.clone()));
        first.normal.width = 1024.0;
        first.maximized = true;
        store.save(&first).unwrap();
        assert_eq!(store.load("main").unwrap(), Some(first.clone()));
        assert_eq!(store.load("editor").unwrap(), None);
        assert!(!store.path("main").to_string_lossy().contains("main"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_future_and_mismatched_files_are_ignored() {
        let root = temp_root("corrupt");
        let store = Store::new(&root);
        store
            .save(&snapshot("main", 800.0, 600.0, None, None, None))
            .unwrap();
        let path = store.path("main");
        fs::write(&path, b"{not json").unwrap();
        assert_eq!(store.load("main").unwrap(), None);
        let future = SavedWindow {
            version: VERSION + 1,
            ..snapshot("main", 800.0, 600.0, None, None, None)
        };
        fs::write(&path, serde_json::to_vec(&future).unwrap()).unwrap();
        assert_eq!(store.load("main").unwrap(), None);
        fs::write(
            &path,
            serde_json::to_vec(&snapshot("other", 800.0, 600.0, None, None, None)).unwrap(),
        )
        .unwrap();
        assert_eq!(store.load("main").unwrap(), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn saved_files_are_valid_and_path_safe_for_arbitrary_labels() {
        let root = temp_root("labels");
        let store = Store::new(&root);
        for label in ["main", "editor", "../outside", "a/b\\c", "with spaces", "é"] {
            let value = snapshot(label, 640.0, 480.0, None, None, None);
            store.save(&value).unwrap();
            assert_eq!(store.load(label).unwrap(), Some(value));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chooses_the_saved_monitor_then_position_then_nearest_then_primary() {
        let monitors = [
            monitor("primary", [0, 0], [1920, 1080], 1.0),
            monitor("left", [-1920, 0], [1920, 1080], 2.0),
        ];
        let primary = &monitors[0];

        let named = snapshot(
            "main",
            800.0,
            600.0,
            Some([100.0, 100.0]),
            Some([-1800, 100]),
            Some(hint("left", [-1920, 0], [1920, 1080], 2.0)),
        );
        let placed = place(&named, &monitors, Some(primary), RestoreMask::ALL, None).unwrap();
        assert_eq!(placed.size, Some([1600, 1080]));
        assert_eq!(placed.position, Some([-1720, 0]));

        let moved = SavedWindow {
            monitor: None,
            normal: NormalBounds {
                relative: None,
                absolute: Some([-100, 100]),
                ..named.normal
            },
            ..named.clone()
        };
        let placed = place(&moved, &monitors, Some(primary), RestoreMask::ALL, None).unwrap();
        assert_eq!(placed.size, Some([1600, 1080]));
        assert_eq!(placed.position, Some([-1600, 0]));

        let nearest = SavedWindow {
            monitor: Some(hint("gone", [-5000, 0], [100, 100], 1.0)),
            normal: NormalBounds {
                relative: None,
                absolute: Some([-5000, 100]),
                ..moved.normal
            },
            ..moved
        };
        let placed = place(&nearest, &monitors, Some(primary), RestoreMask::ALL, None).unwrap();
        assert_eq!(placed.position, Some([-1920, 0]));
    }

    #[test]
    fn clamps_offscreen_oversized_and_negative_origins() {
        let left = monitor("left", [-1920, -100], [800, 600], 1.0);
        let saved = snapshot(
            "main",
            1000.0,
            900.0,
            Some([700.0, 700.0]),
            None,
            Some(hint("left", [-1920, -100], [800, 600], 1.0)),
        );
        let placed = place(
            &saved,
            std::slice::from_ref(&left),
            None,
            RestoreMask::ALL,
            None,
        )
        .unwrap();
        assert_eq!(placed.size, Some([800, 600]));
        assert_eq!(placed.position, Some([-1920, -100]));

        let position_only = place(
            &saved,
            std::slice::from_ref(&left),
            None,
            RestoreMask::new(POSITION),
            Some([400, 300]),
        )
        .unwrap();
        assert_eq!(position_only.size, None);
        assert_eq!(position_only.position, Some([-1520, 200]));
    }

    #[test]
    fn restores_size_without_a_monitor_and_honours_the_mask() {
        let mut saved = snapshot(
            "main",
            800.0,
            600.0,
            Some([10.0, 20.0]),
            None,
            Some(hint("gone", [0, 0], [1920, 1080], 2.0)),
        );
        saved.normal.scale = 2.0;
        saved.maximized = true;
        saved.fullscreen = true;
        let placed = place(&saved, &[], None, RestoreMask::ALL, None).unwrap();
        assert_eq!(placed.size, Some([1600, 1200]));
        assert_eq!(placed.position, None);
        assert!(placed.maximized);
        assert!(placed.fullscreen);

        let placed = place(
            &saved,
            &[],
            None,
            RestoreMask::new(MAXIMIZED | FULLSCREEN),
            None,
        )
        .unwrap();
        assert_eq!(placed.size, None);
        assert_eq!(placed.position, None);
        assert!(placed.maximized);
        assert!(placed.fullscreen);

        let placed = place(&saved, &[], None, RestoreMask::new(0), None).unwrap();
        assert_eq!(
            placed,
            Placement {
                size: None,
                position: None,
                maximized: false,
                fullscreen: false
            }
        );
    }

    #[test]
    fn wayland_positionless_snapshots_restore_size_and_state() {
        let saved = SavedWindow {
            maximized: false,
            fullscreen: true,
            ..snapshot("main", 800.0, 600.0, None, None, None)
        };
        let placed = place(&saved, &[], None, RestoreMask::ALL, None).unwrap();
        assert_eq!(placed.size, Some([800, 600]));
        assert_eq!(placed.position, None);
        assert!(!placed.maximized);
        assert!(placed.fullscreen);
    }

    #[test]
    fn invalid_snapshots_are_not_placed() {
        let mut saved = snapshot("main", 800.0, 600.0, None, None, None);
        saved.normal.width = 0.0;
        assert_eq!(place(&saved, &[], None, RestoreMask::ALL, None), None);
        let mut saved = snapshot("main", 800.0, 600.0, None, None, None);
        saved.normal.scale = f64::NAN;
        assert_eq!(place(&saved, &[], None, RestoreMask::ALL, None), None);
    }
}
