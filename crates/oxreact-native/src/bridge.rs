// SPDX-License-Identifier: MIT
//! Native modules: an app's own Rust code, linked into an app runtime, that
//! JavaScript calls by name (architecture §13).
//!
//! This module is the seam between the document (oxreact-js, which carries
//! calls, replies and events across V8), the host (oxreact-host, which owns the
//! window and the dialogs) and the app-facing `oxreact-native` crate, which
//! implements [`NativeDispatcher`]. Values cross as JSON text, so the
//! document never needs the app's types and apps without native modules link
//! none of this beyond the trait objects.

use std::{ffi::OsString, fmt, path::PathBuf, sync::Arc};

/// A top-level window's stable identity within its app, independent of OS handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AppWindowId(pub std::num::NonZeroU64);

impl AppWindowId {
    pub const PRIMARY: Self = Self(std::num::NonZeroU64::MIN);
}

impl fmt::Display for AppWindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One command call from JavaScript. `args` is a JSON object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeCall {
    pub module: String,
    pub command: String,
    pub args: String,
}

/// A command's outcome: `Ok` holds the result as JSON, `Err` the error value
/// as JSON (a JSON string for plain messages), which JavaScript receives as
/// the promise's rejection value, as Tauri apps expect.
pub type NativeResult = Result<String, String>;

/// Delivers a command's outcome. It may run on any thread.
pub type NativeReply = Box<dyn FnOnce(NativeResult) + Send>;

/// The document side: events a module emits for JavaScript listeners.
pub trait NativeEvents: Send + Sync {
    /// `payload` is JSON. Events emitted before a document attaches, or after
    /// it closes, are dropped, as Tauri drops events with no webview.
    fn emit(&self, event: &str, payload: String);
}

/// Window operations, requested by JavaScript or by a module.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowOp {
    /// Ask the window system to bring this window to the foreground.
    Focus,
    SetTitle(String),
    /// Page zoom: CSS pixels per device-independent pixel, as browser zoom.
    SetZoom(f64),
    /// Close this window, bypassing close interception.
    Close,
    /// Run the window’s close interception before closing.
    RequestClose,
    /// Start the app again with the same arguments, then exit.
    Relaunch,
    Exit(i32),
    /// Replace the window's menu; `None` removes it.
    SetMenu(Option<Menu>),
}

/// A window's menu bar: its entries, normally one submenu each.
///
/// Labels may mark a mnemonic with `&` (`"&File"`; `"&&"` is a literal
/// ampersand). Accelerators use Electron's and Tauri's syntax, such as
/// `"CmdOrCtrl+Shift+F"`: modifiers joined by `+`, then one key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Menu {
    pub items: Vec<MenuItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItem {
    /// Activating it sends `id` to the modules' menu handlers and to the
    /// page's native API.
    Command {
        id: String,
        label: String,
        accelerator: Option<String>,
        enabled: bool,
        /// `Some` for a check item.
        checked: Option<bool>,
    },
    Submenu {
        label: String,
        enabled: bool,
        items: Vec<MenuItem>,
    },
    Separator,
    /// A standard item the runtime implements. `label` replaces the
    /// default label and `accelerator` the default accelerator.
    Role {
        role: MenuRole,
        label: Option<String>,
        accelerator: Option<String>,
    },
}

impl MenuItem {
    pub fn command(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::Command {
            id: id.into(),
            label: label.into(),
            accelerator: None,
            enabled: true,
            checked: None,
        }
    }

    pub fn submenu(label: impl Into<String>, items: Vec<MenuItem>) -> Self {
        Self::Submenu {
            label: label.into(),
            enabled: true,
            items,
        }
    }

    pub fn role(role: MenuRole) -> Self {
        Self::Role {
            role,
            label: None,
            accelerator: None,
        }
    }

    /// Sets the accelerator of a command or role item; others are unchanged.
    pub fn with_accelerator(mut self, value: impl Into<String>) -> Self {
        if let Self::Command { accelerator, .. } | Self::Role { accelerator, .. } = &mut self {
            *accelerator = Some(value.into());
        }
        self
    }
}

/// Editing defaults available to a focused document through the host menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl EditCommand {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Cut => "cut",
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::SelectAll => "selectAll",
        }
    }
}

/// Standard menu items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuRole {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    /// Asks to close the window, as the title bar's close button does.
    CloseWindow,
    /// Asks to close the window and end the app.
    Quit,
    About(AboutInfo),
}

/// What an About item shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AboutInfo {
    pub name: Option<String>,
    pub version: Option<String>,
    pub comments: Option<String>,
    pub copyright: Option<String>,
    pub website: Option<String>,
}

/// A native dialog a module asks for. Paths come back absolute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogRequest {
    PickFolder {
        title: Option<String>,
        directory: Option<PathBuf>,
    },
    PickFiles {
        title: Option<String>,
        directory: Option<PathBuf>,
        /// `(name, extensions without dots)` pairs.
        filters: Vec<(String, Vec<String>)>,
        multiple: bool,
    },
    SaveFile {
        title: Option<String>,
        directory: Option<PathBuf>,
        file_name: Option<String>,
        filters: Vec<(String, Vec<String>)>,
    },
}

/// Open the packed app entry in a new top-level window. Unspecified
/// attributes use the app defaults. Labels identify live windows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowOptions {
    /// A packed app URL, resolved against its entry.
    pub url: Option<String>,
    pub label: Option<String>,
    pub title: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub resizable: Option<bool>,
}

/// Resolves on first presentation or creation failure. Must not block.
pub type OpenWindowReply = Box<dyn FnOnce(Result<AppWindowId, String>) + Send>;

/// A launch received from the command line or the desktop. Native argument and
/// path types preserve filenames that cannot be represented as Unicode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activation {
    /// Process-local sequence number, shared by all recipients of this event.
    pub id: u64,
    pub source: ActivationSource,
    pub argv: Vec<OsString>,
    /// Present for process launches, absent for desktop open events.
    pub cwd: Option<PathBuf>,
    pub targets: Vec<OpenTarget>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationSource {
    Initial,
    SecondLaunch,
    Desktop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Url(String),
    File(PathBuf),
}

/// A desktop notification. An icon names an image in the application pack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationOptions {
    pub title: String,
    pub body: String,
    pub tag: String,
    pub icon: Option<String>,
    pub silent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationPermission {
    Default,
    Granted,
    Denied,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationRequest {
    Permission,
    RequestPermission,
    Show(NotificationOptions),
    Close(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationEventKind {
    Click,
    Close,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationEvent {
    /// Host-issued, process-local ID. Replacements have distinct IDs.
    pub id: u64,
    pub kind: NotificationEventKind,
}

/// A desktop tray item. Icon paths are absolute paths inside the app pack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayOptions {
    pub id: String,
    pub icon: Option<String>,
    pub tooltip: String,
    pub menu: Menu,
}

/// Omitted fields keep their values. An empty icon path restores the app icon.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayUpdate {
    pub icon: Option<String>,
    pub tooltip: Option<String>,
    pub menu: Option<Menu>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayRequest {
    Create(TrayOptions),
    Update(u64, TrayUpdate),
    Remove(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrayGeometry {
    /// Screen position reported by the panel or OS, rounded to physical pixels.
    pub position: Option<(i32, i32)>,
    /// Icon rectangle (x, y, width, height) when the desktop exposes it.
    pub rect: Option<(i32, i32, u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayEvent {
    pub handle: u64,
    pub id: String,
    pub kind: TrayEventKind,
    pub geometry: TrayGeometry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayEventKind {
    Primary,
    Secondary,
    Context,
    Menu { command: String, revision: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayChange {
    Availability,
    Event(TrayEvent),
}

/// A window or realm owns a client. Its last reference releases its items.
pub trait TrayClient: Send + Sync {
    fn available(&self) -> bool;
    fn request(&self, request: TrayRequest, reply: ShellReply);
    fn listen(&self, receiver: Box<dyn Fn(TrayChange) + Send + Sync>);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutRequest {
    Register {
        accelerator: String,
        description: String,
    },
    Unregister(String),
    IsRegistered(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRegistration {
    pub id: u64,
    pub accelerator: String,
    /// The desktop's display label. None when the action has no assigned trigger.
    pub trigger_description: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutState {
    Pressed,
    Released,
    Changed,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutEvent {
    pub registration: ShortcutRegistration,
    pub state: ShortcutState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutChange {
    Availability,
    Event(ShortcutEvent),
}

pub trait ShortcutClient: Send + Sync {
    fn available(&self) -> bool;
    fn request(&self, request: ShortcutRequest, reply: ShellReply);
    fn listen(&self, receiver: Box<dyn Fn(ShortcutChange) + Send + Sync>);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellRequest {
    InitialActivation,
    Notification(NotificationRequest),
    Tray(TrayRequest),
    Shortcut(ShortcutRequest),
    WindowStateSave,
    WindowStateRestore,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellValue {
    InitialActivation(Option<Activation>),
    Permission(NotificationPermission),
    NotificationId(u64),
    TrayHandle(u64),
    Shortcut(ShortcutRegistration),
    ShortcutRegistered(bool),
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellError {
    Unsupported,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    Activation(Activation),
    Notification(NotificationEvent),
    Tray(TrayEvent),
    Shortcut(ShortcutEvent),
}

pub type ShellReply = Box<dyn FnOnce(Result<ShellValue, ShellError>) + Send>;

/// Options for checking whether an application update is available.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdaterCheckOptions {
    /// Additional HTTP headers sent on the initial manifest request only
    /// (cleared across cross-origin redirects).
    pub headers: Vec<(String, String)>,
    /// Optional timeout override in milliseconds for the manifest request.
    pub timeout_ms: Option<u64>,
}

/// Metadata describing an available application update.
///
/// `notes` and `pub_date` are unsigned metadata from the manifest; treat them
/// as plain text and never render them as HTML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub handle: u64,
    pub current_version: String,
    pub version: String,
    pub pub_date: Option<String>,
    pub notes: Option<String>,
    pub size: u64,
}

/// Progress update emitted while downloading an application update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateProgress {
    Started { content_length: Option<u64> },
    Progress { chunk_length: u64 },
    Finished,
}

/// Callback invoked on download progress updates from a worker thread.
pub type UpdaterProgressCallback = Arc<dyn Fn(UpdateProgress) + Send + Sync>;

/// Requests sent by native module code to the host application updater.
pub enum UpdaterRequest {
    Check(UpdaterCheckOptions),
    Download {
        handle: u64,
        on_progress: Option<UpdaterProgressCallback>,
    },
    Install {
        handle: u64,
        relaunch: bool,
    },
    Close {
        handle: u64,
    },
}

impl fmt::Debug for UpdaterRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Check(options) => f.debug_tuple("Check").field(options).finish(),
            Self::Download {
                handle,
                on_progress,
            } => f
                .debug_struct("Download")
                .field("handle", handle)
                .field("has_progress_callback", &on_progress.is_some())
                .finish(),
            Self::Install { handle, relaunch } => f
                .debug_struct("Install")
                .field("handle", handle)
                .field("relaunch", relaunch)
                .finish(),
            Self::Close { handle } => f.debug_struct("Close").field("handle", handle).finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdaterValue {
    Check(Option<UpdateInfo>),
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdaterError {
    /// The pack does not configure an updater (`updater` missing in `oxreact.config.ts`)
    /// or the host does not support application updates.
    Unsupported,
    /// Check, verification, download, or installation failed.
    Failed { name: String, message: String },
}

impl fmt::Display for UpdaterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("application updater is not configured"),
            Self::Failed { name, message } => write!(f, "{name}: {message}"),
        }
    }
}

impl std::error::Error for UpdaterError {}

pub type UpdaterReply = Box<dyn FnOnce(Result<UpdaterValue, UpdaterError>) + Send>;

/// The host side: what a module may ask of the window system.
pub trait NativeHost: Send + Sync {
    /// The live window label assigned by the host, when available.
    fn label(&self) -> Option<&str> {
        None
    }
    /// True on a thread that must service window creation requests.
    fn is_event_loop_thread(&self) -> bool {
        false
    }
    fn open_window(&self, _options: WindowOptions, reply: OpenWindowReply) {
        reply(Err("this host cannot open another window".into()));
    }
    /// Complete a shell operation once. The reply may run on any thread.
    fn shell(&self, _request: ShellRequest, reply: ShellReply) {
        reply(Err(ShellError::Unsupported));
    }
    /// Complete an application updater operation once. The reply may run on any thread.
    fn updater(&self, _request: UpdaterRequest, reply: UpdaterReply) {
        reply(Err(UpdaterError::Unsupported));
    }
    fn window(&self, op: WindowOp);
    /// Blocks the calling (module worker) thread until the user answers.
    /// `None` when cancelled.
    fn dialog(&self, request: DialogRequest) -> Option<Vec<PathBuf>>;
    /// Opens an http, https or mailto URL in the system's handler.
    fn open_external(&self, url: &str) -> Result<(), String>;
}

/// What a decision on a close request means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseRequest {
    /// Close now.
    Allow,
    /// Keep the window open; a module will close it with [`WindowOp::Close`]
    /// once the app agrees (for example, after asking about unsaved files).
    Prevent,
}

/// What kind of failure a [`ScriptErrorReport`] describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptErrorKind {
    /// An exception nothing caught.
    Uncaught,
    /// A promise rejected with no handler.
    UnhandledRejection,
}

/// Where the failing script ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptErrorRealm {
    /// The window's page, including its same-origin frames.
    Window,
    /// A dedicated worker the window started.
    Worker,
}

/// An uncaught script error or unhandled rejection, after the page's own
/// `error` or `unhandledrejection` listeners ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptErrorReport {
    pub kind: ScriptErrorKind,
    pub realm: ScriptErrorRealm,
    /// What the page's `ErrorEvent.message` holds, such as
    /// `Uncaught TypeError: x is not a function`; for a rejection,
    /// `Uncaught (in promise) ...`.
    pub message: String,
    /// The script's URL, or empty when it is unknown.
    pub filename: String,
    /// 1-based, or 0 when unknown.
    pub line: u32,
    /// 1-based, or 0 when unknown.
    pub column: u32,
    /// `error.stack` when the thrown value has one, cut to
    /// [`ScriptErrorReport::MAX_STACK`] bytes.
    pub stack: Option<String>,
    /// A listener called `preventDefault()`: the page handled the error and a
    /// browser would not have logged it.
    pub default_prevented: bool,
}

impl ScriptErrorReport {
    /// The longest `stack` a report carries, in bytes.
    pub const MAX_STACK: usize = 16 * 1024;
}

/// The app-facing registry of native modules, linked into an app runtime.
pub trait NativeDispatcher: Send + Sync {
    /// Module names this runtime provides.
    fn modules(&self) -> Vec<String>;
    /// Called once at startup with the host and the modules the pack's
    /// manifest enables (`native.modules` in oxreact.config.ts). Calls to
    /// other modules must fail.
    fn start(&self, host: Arc<dyn NativeHost>, enabled: &[String]);
    /// Bind another document to its window. Its commands and lifecycle
    /// callbacks share the process's module state. Only the primary
    /// dispatcher receives startup and exit.
    fn bind_window(
        &self,
        _id: AppWindowId,
        _host: Arc<dyn NativeHost>,
    ) -> Result<Arc<dyn NativeDispatcher>, String> {
        Err("this native dispatcher supports only one window".into())
    }
    /// Disconnect this window's event receiver, including any later attach.
    fn detach(&self) {}
    /// Called when a document starts; its events go to `events`.
    fn attach(&self, events: Arc<dyn NativeEvents>);
    /// Run a command. `reply` must be called exactly once, on any thread.
    fn invoke(&self, call: NativeCall, reply: NativeReply);
    /// The user asked to close the window (title bar, Alt+F4, ⌘Q).
    fn close_requested(&self) -> CloseRequest;
    /// The user activated the menu command `id`, by its item or its
    /// accelerator. Handlers must not block the caller (the window's event
    /// loop).
    fn menu(&self, _id: &str) {}
    /// Deliver a process shell event to enabled modules. The callback runs on
    /// the host event loop and must return promptly. Return true only if a
    /// matching handler in an enabled module completed successfully.
    fn shell_event(&self, _event: &ShellEvent) -> bool {
        false
    }
    /// A script of this window (or of a worker it started) failed with an
    /// error nothing caught. Called on the thread the script ran on, right
    /// after the page's own listeners ran; it must not block.
    fn script_error(&self, _report: &ScriptErrorReport) {}
    /// The app is ending: the window closed or the app exited. Called once,
    /// after the page has stopped, so modules can stop child processes.
    fn exit(&self) {}
}

impl fmt::Debug for dyn NativeDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeDispatcher")
            .field("modules", &self.modules())
            .finish()
    }
}

impl fmt::Debug for dyn NativeHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeHost")
    }
}

impl fmt::Debug for dyn NativeEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeEvents")
    }
}
