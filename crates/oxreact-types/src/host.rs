// SPDX-License-Identifier: MIT
//! Owned host messages: input, host service requests and their replies.

use std::{fmt, sync::Arc, time::Instant};

use crate::{
    DocumentId, NodeId, Point,
    render::{FrameId, Viewport},
};

pub use crate::journal::ListenerFlags;

pub use crate::native::AppWindowId;

/// Native window state used for memory management on the window's workers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WindowVisibility {
    #[default]
    Visible,
    Hidden,
    Occluded,
}

/// The initial observation after first present has revision one. Each window
/// has its own sequence; revision zero means no observation has arrived.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowVisibilityUpdate {
    pub visibility: WindowVisibility,
    pub revision: u64,
}

impl WindowVisibilityUpdate {
    pub fn observe(&mut self, visibility: WindowVisibility) -> Option<Self> {
        if self.revision != 0 && self.visibility == visibility {
            return None;
        }
        self.visibility = visibility;
        self.revision += 1;
        Some(*self)
    }

    pub fn receive(&mut self, update: Self) {
        if update.revision > self.revision {
            *self = update;
        }
    }
}

/// A message-only window proxy's host handle. Closing goes through the
/// owning window's close handlers and respects script-close eligibility.
pub trait AuxiliaryWindow: Send + Sync {
    fn id(&self) -> AppWindowId;
    fn closed(&self) -> bool;
    fn focus(&self);
    fn request_close(&self);
    fn post(&self, message: PostedMessage);
}

impl fmt::Debug for dyn AuxiliaryWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.id().fmt(f)
    }
}

/// V8's structured-clone wire data and detached ArrayBuffer contents.
#[derive(Debug, Clone)]
pub struct ClonedMessage {
    pub data: Vec<u8>,
    pub buffers: Vec<Vec<u8>>,
}

#[derive(Debug)]
pub struct PostedMessage {
    pub source: Arc<dyn AuxiliaryWindow>,
    pub origin: String,
    pub target_origin: String,
    pub data: ClonedMessage,
}

#[derive(Debug)]
pub enum WindowDelivery {
    Message(PostedMessage),
    Navigate(String),
}

/// A document inbox receives launches from the host event loop. A weak
/// registration lets the realm stop listening without keeping its window alive.
pub type ActivationReceiver = dyn Fn(Arc<crate::native::Activation>) + Send + Sync;

pub type WindowReceiver = Box<dyn Fn(WindowDelivery) + Send + Sync>;

/// Host capabilities bound to one top-level document. Resolve relative URLs
/// against the caller before opening. Reservation returns synchronously; a
/// failed asynchronous creation marks the returned handle closed.
pub type StorageEntries = Vec<(Vec<u16>, Vec<u16>)>;
/// One top-level session, indexed by document origin. Frame realms inherit
/// the same session and an auxiliary window with an opener copies the map.
pub type WindowSession = std::sync::Mutex<std::collections::HashMap<String, StorageEntries>>;

/// Desktop updates for top-level document realms. Only the owning realm maps
/// a host notification ID back to a JavaScript object.
#[derive(Clone, Copy, Debug)]
pub enum DesktopNotificationUpdate {
    PermissionChanged,
    Event(crate::native::NotificationEvent),
}

pub type DesktopNotificationReceiver = dyn Fn(DesktopNotificationUpdate) + Send + Sync;

pub trait DesktopNotifications: Send + Sync {
    fn permission(&self) -> Option<crate::native::NotificationPermission>;
    fn watch(&self, receiver: std::sync::Weak<DesktopNotificationReceiver>);
    fn request(
        &self,
        request: crate::native::NotificationRequest,
        reply: crate::native::ShellReply,
    );
    /// Release every notification owned by a retired document, including a show
    /// that completed after retirement.
    fn release(&self, ids: Vec<u64>) {
        for id in ids {
            self.request(
                crate::native::NotificationRequest::Close(id),
                Box::new(|_| {}),
            );
        }
    }
}

/// Enqueues a request on the owning document thread.
pub type AccessibilityReceiver = Box<dyn Fn(crate::a11y::A11yRequest) + Send>;

/// FIFO publications from the document thread to its native window.
pub type AccessibilityPublisher = Box<dyn Fn(crate::a11y::A11yUpdate) + Send>;

pub trait WindowContext: Send + Sync {
    /// Called once the document can accept host tasks, after its initial viewport.
    fn connect_accessibility(
        &self,
        _receive: AccessibilityReceiver,
    ) -> Option<AccessibilityPublisher> {
        None
    }

    fn shortcut_client(&self) -> Option<Arc<dyn crate::native::ShortcutClient>> {
        None
    }
    fn tray_client(&self) -> Option<Arc<dyn crate::native::TrayClient>> {
        None
    }

    fn notifications(&self) -> Option<Arc<dyn DesktopNotifications>> {
        None
    }

    /// Whether the app opted in to persisted window state.
    fn window_state_enabled(&self) -> bool {
        false
    }

    /// Native label, independent of the document's mutable browsing-context name.
    fn label(&self) -> &str;
    /// App window commands and replies are JSON, like native module calls.
    fn window_command(&self, json: &str, reply: crate::native::NativeReply);
    fn initial_activation(&self) -> Option<Arc<crate::native::Activation>> {
        None
    }
    fn watch_activations(&self, _receiver: std::sync::Weak<ActivationReceiver>) {}
    fn attach_events(&self, sink: Arc<dyn crate::native::NativeEvents>);
    fn session(&self) -> Arc<WindowSession>;
    fn current(&self) -> Arc<dyn AuxiliaryWindow>;
    fn opener(&self) -> Option<Arc<dyn AuxiliaryWindow>>;
    fn receive(&self, receiver: WindowReceiver);
    fn name(&self) -> String;
    fn set_name(&self, name: String);
    fn open(
        &self,
        absolute_url: &str,
        target: &str,
        noopener: bool,
    ) -> Result<Arc<dyn AuxiliaryWindow>, HostError>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Down,
    Up,
    Move,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerType {
    Mouse,
    Pen,
    Touch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerSample {
    pub time: Instant,
    pub css: Point,
    pub pressure: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DeltaMode {
    Pixel = 0,
    Line = 1,
    Page = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImeKind {
    Start,
    Update,
    Commit,
    End,
}

/// External file drag-and-drop input delivered from the window system.
#[derive(Clone, Debug, PartialEq)]
pub enum DropInput {
    /// External files entered or moved over the window. Carries inferred MIME
    /// types only; file contents are read only on drop.
    Hover { css: Point, mimes: Box<[String]> },
    /// An external drag left the window or was cancelled before dropping.
    Leave { css: Point },
    /// External files were dropped on the window.
    Drop {
        css: Point,
        files: Box<[FileHandle]>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct InputTask {
    /// The presented document that owns both local node IDs.
    pub document: DocumentId,
    pub request: u32,
    pub target: NodeId,
    pub related: NodeId,
    pub time: Instant,
    pub modifiers: Modifiers,
    pub input: Input,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Pointer {
        kind: PointerKind,
        /// The last pointer position hit a different target after presentation.
        /// The pointer position and buttons themselves did not change.
        boundary_update: bool,
        /// The native scrollbar owns the default action for this pointer sequence.
        scrollbar: bool,
        /// Explicit click count supplied by test control, when present.
        click_count: Option<u32>,
        id: i32,
        device: PointerType,
        primary: bool,
        css: Point,
        pressure: f32,
        button: i16,
        buttons: u16,
        samples: Box<[PointerSample]>,
    },
    Wheel {
        css: Point,
        delta: [f64; 3],
        mode: DeltaMode,
    },
    Key {
        kind: KeyKind,
        key: String,
        code: String,
        location: u8,
        repeat: bool,
        composing: bool,
    },
    Ime {
        kind: ImeKind,
        text: String,
        selection_utf16: Option<[u32; 2]>,
    },
    Drop(DropInput),
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostTask {
    Accessibility(crate::a11y::A11yRequest),
    Input(InputTask),
    ScrollSync {
        frame: FrameId,
        tick: u64,
        offsets: Box<[crate::ScrollOffset]>,
    },
    Resize(Viewport),
    HostReply {
        request: u32,
        result: Result<HostValue, HostError>,
    },
    /// The window's fullscreen state changed without a document request, as
    /// when the user leaves fullscreen through the window system.
    FullscreenChanged {
        fullscreen: bool,
    },
    /// Streaming progress event emitted during an application update download.
    UpdaterEvent(UpdaterEvent),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardItem {
    pub mime: String,
    pub bytes: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostRequest {
    ClipboardRead {
        id: u32,
    },
    ClipboardWrite {
        id: u32,
        items: Box<[ClipboardItem]>,
    },
    FileOpen {
        id: u32,
        accept: Box<[String]>,
        multiple: bool,
    },
    FileSave {
        id: u32,
        suggested_name: String,
        mime: String,
        bytes: Arc<[u8]>,
    },
    OpenExternal {
        id: u32,
        url: String,
    },
    /// Enter or leave borderless fullscreen for the whole window. The reply
    /// is `HostValue::Done`.
    Fullscreen {
        id: u32,
        enter: bool,
    },
    /// A window operation from the page (title, zoom, close, relaunch,
    /// exit). The reply is `HostValue::Done`.
    Window {
        id: u32,
        op: crate::native::WindowOp,
    },
    /// Application updater request (`check`, `download`, `install`, `close`).
    /// The reply is `HostValue::Updater(...)`.
    Updater {
        id: u32,
        request: UpdaterRequest,
    },
}

/// Request sent to the host's application updater service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdaterRequest {
    Check {
        timeout_ms: Option<u64>,
        headers: Box<[(String, String)]>,
    },
    Download {
        handle: u64,
    },
    Install {
        handle: u64,
        relaunch: bool,
    },
    Close {
        handle: u64,
    },
}

/// Metadata for a verified available application update.
///
/// `pub_date` and `notes` are unsigned informational metadata and must be
/// treated as untrusted plain text (never HTML).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub handle: u64,
    pub current_version: String,
    pub version: String,
    pub pub_date: Option<String>,
    pub notes: Option<String>,
    pub size: u64,
}

/// Streaming progress emitted while downloading an update artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateProgress {
    Started {
        content_length: Option<u64>,
    },
    Progress {
        chunk_length: u64,
        downloaded: u64,
        total: Option<u64>,
    },
    Finished,
}

/// Download progress event correlated to an in-flight `HostRequest::Updater` id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterEvent {
    pub request: u32,
    pub event: UpdateProgress,
}

/// Result value for a `HostRequest::Updater` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdaterValue {
    Available(Option<UpdateInfo>),
    Done,
}

/// Owned contents and metadata selected by a file dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHandle {
    pub name: String,
    pub mime: String,
    pub last_modified_ms: u64,
    pub bytes: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostValue {
    Done,
    Clipboard(Box<[ClipboardItem]>),
    Files(Box<[FileHandle]>),
    Cancelled,
    Updater(UpdaterValue),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostError {
    pub name: String,
    pub message: String,
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

impl std::error::Error for HostError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_revisions_distinguish_the_first_observation_and_ignore_stale_delivery() {
        let mut source = WindowVisibilityUpdate::default();
        let mut worker = WindowVisibilityUpdate::default();
        let first = source.observe(WindowVisibility::Visible).unwrap();
        assert_eq!(first.revision, 1);
        assert!(source.observe(WindowVisibility::Visible).is_none());
        let hidden = source.observe(WindowVisibility::Hidden).unwrap();
        assert_eq!(hidden.revision, 2);
        worker.receive(hidden);
        worker.receive(first);
        assert_eq!(worker, hidden);
    }

    #[test]
    fn listener_flags_are_the_journal_type() {
        let flags: ListenerFlags = crate::journal::ListenerFlags::NON_PASSIVE_TOUCHMOVE;
        assert_eq!(flags.bits(), 2);
    }
}
