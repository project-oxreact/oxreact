// SPDX-License-Identifier: MIT

use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, HashMap},
    fmt,
    future::Future,
    ops::Deref,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock, RwLock, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use crate::bridge::{
    Activation, ActivationSource, AppWindowId, CloseRequest, DialogRequest, Menu, NativeCall,
    NativeDispatcher, NativeEvents, NativeHost, NativeReply, NativeResult, NotificationEvent,
    NotificationOptions, NotificationPermission, NotificationRequest, OpenWindowReply,
    ScriptErrorReport, ShellError, ShellEvent, ShellRequest, ShellValue, ShortcutEvent,
    ShortcutRegistration, ShortcutRequest, TrayEvent, TrayOptions, TrayRequest, TrayUpdate,
    UpdateInfo, UpdateProgress, UpdaterCheckOptions, UpdaterError, UpdaterRequest, UpdaterValue,
    WindowOp, WindowOptions,
};
use serde::Serialize;

#[cfg(feature = "type-export")]
#[path = "types.rs"]
pub mod types;

/// A native event name paired with its serializable payload type.
#[derive(Debug)]
pub struct Event<P> {
    name: &'static str,
    payload: std::marker::PhantomData<fn(P)>,
}

impl<P> Copy for Event<P> {}
impl<P> Clone for Event<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P> Event<P> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            payload: std::marker::PhantomData,
        }
    }
    pub const fn name(self) -> &'static str {
        self.name
    }
}

/// How a command runs: on a blocking thread, or as a future.
pub enum Invocation {
    Blocking(Box<dyn FnOnce() -> NativeResult + Send>),
    Async(Pin<Box<dyn Future<Output = NativeResult> + Send>>),
}

impl fmt::Debug for Invocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Blocking(_) => "Invocation::Blocking",
            Self::Async(_) => "Invocation::Async",
        })
    }
}

/// A command `#[export]` generates. Implement it by hand only for commands
/// whose arguments need custom parsing.
pub trait Command: Send + Sync + 'static {
    /// Wire signature for declaration generation. Handwritten commands can supply their own.
    #[cfg(feature = "type-export")]
    fn describe(&self, _types: &mut types::TypeCollection) -> Option<types::CommandShape> {
        None
    }
    fn name(&self) -> &'static str;
    /// `args` is the JSON object JavaScript passed.
    fn invoke(&self, app: App, args: String) -> Invocation;
}

/// Managed state handed to commands: `State<T>` parameters, or `App::state`.
pub struct State<T: ?Sized>(Arc<T>);

impl<T: ?Sized> Clone for State<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: ?Sized> Deref for State<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for State<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<T: ?Sized> State<T> {
    /// The shared allocation, for moving into threads.
    pub fn inner(&self) -> Arc<T> {
        Arc::clone(&self.0)
    }
}

type CloseHandler = Arc<dyn Fn(&App) -> CloseRequest + Send + Sync>;
type ActivationHandler = Arc<dyn Fn(&App, &Activation) -> bool + Send + Sync>;
type ShortcutHandler = Arc<dyn Fn(&App, &ShortcutEvent) + Send + Sync>;
type TrayHandler = Arc<dyn Fn(&App, &TrayEvent) + Send + Sync>;
type NotificationHandler = Arc<dyn Fn(&App, NotificationEvent) + Send + Sync>;
type MenuHandler = Arc<dyn Fn(&App, &str) + Send + Sync>;
type ScriptErrorHandler = Arc<dyn Fn(&App, &ScriptErrorReport) + Send + Sync>;
type SetupHandler = Box<dyn FnOnce(&App) + Send>;
type ExitHandler = Box<dyn FnOnce(&App) + Send>;

/// A named set of commands, the state they share, and lifecycle hooks.
pub struct Module {
    name: String,
    commands: Vec<Box<dyn Command>>,
    #[cfg(feature = "type-export")]
    events: Vec<types::EventShape>,
    states: Vec<(TypeId, Arc<dyn Any + Send + Sync>)>,
    setup: Vec<SetupHandler>,
    on_close: Option<CloseHandler>,
    on_menu: Option<MenuHandler>,
    activation_handlers: Vec<ActivationHandler>,
    notification_handlers: Vec<NotificationHandler>,
    shortcut_handlers: Vec<ShortcutHandler>,
    tray_handlers: Vec<TrayHandler>,
    on_exit: Vec<ExitHandler>,
}

impl fmt::Debug for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Module")
            .field("name", &self.name)
            .field(
                "commands",
                &self
                    .commands
                    .iter()
                    .map(|command| command.name())
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl Module {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            commands: Vec::new(),
            #[cfg(feature = "type-export")]
            events: Vec::new(),
            states: Vec::new(),
            setup: Vec::new(),
            on_close: None,
            on_menu: None,
            activation_handlers: Vec::new(),
            notification_handlers: Vec::new(),
            shortcut_handlers: Vec::new(),
            tray_handlers: Vec::new(),
            on_exit: Vec::new(),
        }
    }

    /// Add commands, usually `handlers![...]`.
    pub fn commands(mut self, commands: Vec<Box<dyn Command>>) -> Self {
        self.commands.extend(commands);
        self
    }

    /// Register a payload for typed JavaScript listeners.
    #[cfg(feature = "type-export")]
    pub fn event<P: Serialize + types::WireType>(mut self, event: Event<P>) -> Self {
        self.events.push(types::EventShape::new(event));
        self
    }

    #[cfg(not(feature = "type-export"))]
    pub fn event<P: Serialize>(self, _event: Event<P>) -> Self {
        self
    }

    /// Share a value with every command of every module, as `State<T>`.
    pub fn manage<T: Send + Sync + 'static>(mut self, state: T) -> Self {
        self.states.push((TypeId::of::<T>(), Arc::new(state)));
        self
    }

    /// Run once at startup, after the host is ready and before any command.
    pub fn setup(mut self, setup: impl FnOnce(&App) + Send + 'static) -> Self {
        self.setup.push(Box::new(setup));
        self
    }

    /// Decide what happens when the user asks to close the window. Return
    /// `CloseRequest::Prevent` to keep it open (and close it later with
    /// `app.window().close()`), for example to ask about unsaved work.
    pub fn on_close_requested(
        mut self,
        handler: impl Fn(&App) -> CloseRequest + Send + Sync + 'static,
    ) -> Self {
        self.on_close = Some(Arc::new(handler));
        self
    }

    /// Handle menu commands: `id` is the activated item's
    /// (`MenuItem::Command`), by click or accelerator. Runs on a blocking
    /// thread; the page's native API hears the same id.
    pub fn on_menu(mut self, handler: impl Fn(&App, &str) + Send + Sync + 'static) -> Self {
        self.on_menu = Some(Arc::new(handler));
        self
    }

    /// Handle a launch with associated URLs or files. Shell callbacks run in
    /// delivery order on the host thread. Move blocking work to a worker.
    pub fn on_open(mut self, handler: impl Fn(&App, &Activation) + Send + Sync + 'static) -> Self {
        self.activation_handlers
            .push(Arc::new(move |app, activation| {
                if activation.targets.is_empty() {
                    return false;
                }
                handler(app, activation);
                true
            }));
        self
    }

    /// Receive changes and activation for this window’s global shortcuts.
    pub fn on_global_shortcut(
        mut self,
        handler: impl Fn(&App, &ShortcutEvent) + Send + Sync + 'static,
    ) -> Self {
        self.shortcut_handlers.push(Arc::new(handler));
        self
    }
    /// Handle clicks and menu commands from items belonging to this window.
    pub fn on_tray(mut self, handler: impl Fn(&App, &TrayEvent) + Send + Sync + 'static) -> Self {
        self.tray_handlers.push(Arc::new(handler));
        self
    }

    /// Observe desktop notification clicks, closures and service loss on the host thread.
    pub fn on_notification(
        mut self,
        handler: impl Fn(&App, NotificationEvent) + Send + Sync + 'static,
    ) -> Self {
        self.notification_handlers.push(Arc::new(handler));
        self
    }

    /// Handle every forwarded launch, including one with no file or URL.
    pub fn on_second_launch(
        mut self,
        handler: impl Fn(&App, &Activation) + Send + Sync + 'static,
    ) -> Self {
        self.activation_handlers
            .push(Arc::new(move |app, activation| {
                if activation.source != ActivationSource::SecondLaunch {
                    return false;
                }
                handler(app, activation);
                true
            }));
        self
    }

    /// Run once when the app ends (the window closed or the app exited),
    /// after the page has stopped: stop child processes here.
    pub fn on_exit(mut self, handler: impl FnOnce(&App) + Send + 'static) -> Self {
        self.on_exit.push(Box::new(handler));
        self
    }
}

struct WindowSlot {
    host: Arc<OnceLock<Arc<dyn NativeHost>>>,
    label: String,
    events: Option<Arc<dyn NativeEvents>>,
}

struct Shared {
    primary_host: Arc<OnceLock<Arc<dyn NativeHost>>>,
    states: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    windows: RwLock<BTreeMap<AppWindowId, WindowSlot>>,
    runtime: OnceLock<tokio::runtime::Handle>,
    script_error_handlers: RwLock<Vec<(u64, ScriptErrorHandler)>>,
    next_subscription: AtomicU64,
    script_errors_in_flight: AtomicUsize,
}

/// How many script error handlers may be running or queued at once. A page
/// that throws in a loop would otherwise queue work without limit; reports
/// past the limit are dropped.
const SCRIPT_ERRORS_IN_FLIGHT: usize = 256;

/// A registered callback, ended by [`Subscription::cancel`]. Dropping it
/// leaves the callback registered.
pub struct Subscription {
    shared: Weak<Shared>,
    id: u64,
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Subscription")
    }
}

impl Subscription {
    /// Stop calling the callback. Reports already handed to it still arrive.
    pub fn cancel(self) {
        if let Some(shared) = self.shared.upgrade() {
            shared
                .script_error_handlers
                .write()
                .unwrap_or_else(|poison| poison.into_inner())
                .retain(|(id, _)| *id != self.id);
        }
    }
}

/// The app as commands see it: state, events and the window. Cheap to clone
/// and safe to move to other threads.
#[derive(Clone)]
pub struct App {
    shared: Arc<Shared>,
    id: AppWindowId,
    host: Arc<OnceLock<Arc<dyn NativeHost>>>,
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("App")
    }
}

impl App {
    /// Local reports left by earlier runs of this app.
    pub fn crash_reports(&self) -> &crate::crash::CrashReports {
        crate::crash::current().unwrap_or_else(|| {
            static EMPTY: std::sync::LazyLock<crate::crash::CrashReports> =
                std::sync::LazyLock::new(|| {
                    crate::crash::CrashReports::new(
                        None,
                        crate::crash::CrashApp {
                            name: String::new(),
                            identifier: String::new(),
                            version: None,
                        },
                        std::time::Instant::now(),
                    )
                });
            &EMPTY
        })
    }

    fn new() -> Self {
        let host = Arc::new(OnceLock::new());
        let primary = WindowSlot {
            host: Arc::clone(&host),
            label: "main".into(),
            events: None,
        };
        Self {
            shared: Arc::new(Shared {
                primary_host: host.clone(),
                states: RwLock::default(),
                windows: RwLock::new(BTreeMap::from([(AppWindowId::PRIMARY, primary)])),
                runtime: OnceLock::new(),
                script_error_handlers: RwLock::default(),
                next_subscription: AtomicU64::new(1),
                script_errors_in_flight: AtomicUsize::new(0),
            }),
            id: AppWindowId::PRIMARY,
            host,
        }
    }

    /// Hear every uncaught script error and unhandled promise rejection of
    /// the app's windows, their frames and their workers, with no JavaScript:
    /// the callback gets the window's `App`. It runs on a blocking thread
    /// after the page's own `error` and `unhandledrejection` listeners ran,
    /// so `default_prevented` says whether the page handled the failure.
    /// Reports are not ordered across threads, and a page that fails in a
    /// tight loop has reports dropped past a fixed backlog. Register in
    /// `setup`; a panic in the callback is caught and printed.
    pub fn on_script_error(
        &self,
        handler: impl Fn(&App, &ScriptErrorReport) + Send + Sync + 'static,
    ) -> Subscription {
        let id = self
            .shared
            .next_subscription
            .fetch_add(1, Ordering::Relaxed);
        self.shared
            .script_error_handlers
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((id, Arc::new(handler)));
        Subscription {
            shared: Arc::downgrade(&self.shared),
            id,
        }
    }

    /// Emit a payload using its registered event descriptor.
    pub fn emit_typed<P: Serialize>(&self, event: Event<P>, payload: &P) -> Result<(), Error> {
        self.emit(event.name(), payload)
    }

    /// Send `payload`, serialized, to every JavaScript listener of `event`.
    /// Events before the page starts or after it closes are dropped, which
    /// is not an error.
    pub fn emit<P: Serialize>(&self, event: &str, payload: P) -> Result<(), Error> {
        let json = serde_json::to_string(&payload).map_err(|error| Error(error.to_string()))?;
        let events = self
            .shared
            .windows
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .filter_map(|slot| slot.events.clone())
            .collect::<Vec<_>>();
        for sink in events {
            sink.emit(event, json.clone());
        }
        Ok(())
    }

    /// State registered with `Module::manage` or `App::manage`, if any.
    pub fn state<T: Send + Sync + 'static>(&self) -> Option<State<T>> {
        let states = self
            .shared
            .states
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let state = states.get(&TypeId::of::<T>())?.clone();
        state.downcast::<T>().ok().map(State)
    }

    /// Add state at runtime. Returns false if a `T` is already managed.
    pub fn manage<T: Send + Sync + 'static>(&self, state: T) -> bool {
        let mut states = self
            .shared
            .states
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if states.contains_key(&TypeId::of::<T>()) {
            return false;
        }
        states.insert(TypeId::of::<T>(), Arc::new(state));
        true
    }

    /// The runtime async commands run on, for spawning background work.
    pub fn runtime(&self) -> tokio::runtime::Handle {
        self.shared.runtime.get_or_init(runtime).clone()
    }

    pub fn global_shortcuts(&self) -> GlobalShortcuts<'_> {
        GlobalShortcuts(self)
    }
    pub fn tray(&self) -> SystemTray<'_> {
        SystemTray(self)
    }

    /// Access notifications offered by the current desktop.
    pub fn notifications(&self) -> Notifications<'_> {
        Notifications(self)
    }

    /// Access the application updater when configured in `oxreact.config.ts`.
    pub fn updater(&self) -> Updater<'_> {
        Updater(self)
    }

    async fn updater_call(&self, request: UpdaterRequest) -> Result<UpdaterValue, UpdaterError> {
        let host = self.host.get().ok_or(UpdaterError::Unsupported)?;
        let (send, receive) = tokio::sync::oneshot::channel();
        host.updater(
            request,
            Box::new(move |value| {
                let _ = send.send(value);
            }),
        );
        receive.await.map_err(|_| UpdaterError::Unsupported)?
    }

    async fn shell(&self, request: ShellRequest) -> Result<ShellValue, ShellError> {
        let host = self.host.get().ok_or(ShellError::Unsupported)?;
        let (send, receive) = tokio::sync::oneshot::channel();
        host.shell(
            request,
            Box::new(move |value| {
                let _ = send.send(value);
            }),
        );
        receive.await.map_err(|_| ShellError::Unsupported)?
    }

    /// Desktop launch information supplied by the host.
    pub fn activation(&self) -> Activations<'_> {
        Activations(self)
    }

    /// Query whether this app receives launches from other processes.
    pub fn single_instance(&self) -> SingleInstance<'_> {
        SingleInstance(self)
    }

    pub fn window(&self) -> Window {
        Window(self.clone())
    }

    /// A handle to the original window, even after it closes.
    pub fn primary_window(&self) -> Window {
        Window(Self {
            shared: self.shared.clone(),
            id: AppWindowId::PRIMARY,
            host: self.shared.primary_host.clone(),
        })
    }

    /// Look up a live window by its host label.
    pub fn window_by_label(&self, label: &str) -> Option<Window> {
        let windows = self
            .shared
            .windows
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let (&id, slot) = windows.iter().find(|(_, slot)| slot.label == label)?;
        Some(self.bound_window(id, slot))
    }

    fn bound_window(&self, id: AppWindowId, slot: &WindowSlot) -> Window {
        Window(Self {
            shared: self.shared.clone(),
            id,
            host: slot.host.clone(),
        })
    }

    /// Open the app entry or route and wait for its first presentation.
    pub async fn create_window(&self, options: WindowOptions) -> Result<Window, String> {
        let (send, receive) = tokio::sync::oneshot::channel();
        self.open_window(
            options,
            Box::new(move |result| {
                let _ = send.send(result);
            }),
        )?;
        self.created_window(
            receive
                .await
                .map_err(|_| "the app stopped before the window opened")??,
        )
    }

    /// Whether blocking for a desktop reply would prevent the host from delivering it.
    pub fn is_event_loop_thread(&self) -> bool {
        self.host
            .get()
            .is_some_and(|host| host.is_event_loop_thread())
    }

    /// Synchronous counterpart for blocking module commands.
    pub fn create_window_blocking(&self, options: WindowOptions) -> Result<Window, String> {
        if self.is_event_loop_thread() {
            return Err("open a window asynchronously from an event-loop callback".into());
        }
        let (send, receive) = std::sync::mpsc::channel();
        self.open_window(
            options,
            Box::new(move |result| {
                let _ = send.send(result);
            }),
        )?;
        self.created_window(
            receive
                .recv()
                .map_err(|_| "the app stopped before the window opened")??,
        )
    }

    fn open_window(&self, options: WindowOptions, reply: OpenWindowReply) -> Result<(), String> {
        self.host
            .get()
            .ok_or("the window system is not available")?
            .open_window(options, reply);
        Ok(())
    }

    fn created_window(&self, id: AppWindowId) -> Result<Window, String> {
        let windows = self
            .shared
            .windows
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let slot = windows.get(&id).ok_or("the new window has closed")?;
        Ok(self.bound_window(id, slot))
    }

    /// Show a native dialog. Blocks the calling thread, so call it from a
    /// sync command or `spawn_blocking`, never from an async command.
    pub fn dialog(&self, request: DialogRequest) -> Option<Vec<PathBuf>> {
        self.host.get()?.dialog(request)
    }

    /// Open an http, https or mailto URL in the system's handler.
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        match self.host.get() {
            Some(host) => host.open_external(url),
            None => Err("the window system is not available".into()),
        }
    }
}

/// The I/O runtime shared by async commands and the network transport.
pub fn runtime() -> tokio::runtime::Handle {
    crate::shared_runtime()
        .or_else(|| tokio::runtime::Handle::try_current().ok())
        .expect("oxreact-native: no async runtime")
}

/// An event payload that could not be serialized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Read the first launch even when the module attaches later.
#[derive(Debug)]
pub struct Activations<'a>(&'a App);

impl Activations<'_> {
    pub async fn initial(&self) -> Result<Option<Activation>, ShellError> {
        match self.0.shell(ShellRequest::InitialActivation).await? {
            ShellValue::InitialActivation(a) => Ok(a),
            _ => Err(unexpected_reply()),
        }
    }
}

fn unexpected_reply() -> ShellError {
    ShellError::Failed("unexpected desktop shell reply".into())
}

#[derive(Debug)]
pub struct GlobalShortcuts<'a>(&'a App);

impl GlobalShortcuts<'_> {
    pub async fn register(
        &self,
        accelerator: &str,
        description: &str,
    ) -> Result<ShortcutRegistration, ShellError> {
        let request = ShortcutRequest::Register {
            accelerator: accelerator.into(),
            description: description.into(),
        };
        match self.0.shell(ShellRequest::Shortcut(request)).await? {
            ShellValue::Shortcut(registration) => Ok(registration),
            _ => Err(unexpected_reply()),
        }
    }
    pub async fn unregister(&self, accelerator: &str) -> Result<(), ShellError> {
        match self
            .0
            .shell(ShellRequest::Shortcut(ShortcutRequest::Unregister(
                accelerator.into(),
            )))
            .await?
        {
            ShellValue::Done => Ok(()),
            _ => Err(unexpected_reply()),
        }
    }
    pub async fn is_registered(&self, accelerator: &str) -> Result<bool, ShellError> {
        match self
            .0
            .shell(ShellRequest::Shortcut(ShortcutRequest::IsRegistered(
                accelerator.into(),
            )))
            .await?
        {
            ShellValue::ShortcutRegistered(value) => Ok(value),
            _ => Err(unexpected_reply()),
        }
    }
}

#[derive(Debug)]
pub struct SystemTray<'a>(&'a App);

impl SystemTray<'_> {
    pub async fn create(&self, options: TrayOptions) -> Result<TrayItem, ShellError> {
        match self
            .0
            .shell(ShellRequest::Tray(TrayRequest::Create(options)))
            .await?
        {
            ShellValue::TrayHandle(handle) => Ok(TrayItem {
                app: self.0.clone(),
                handle,
            }),
            _ => Err(ShellError::Failed("invalid tray handle".into())),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TrayItem {
    app: App,
    handle: u64,
}

impl TrayItem {
    pub fn handle(&self) -> u64 {
        self.handle
    }
    pub async fn update(&self, update: TrayUpdate) -> Result<(), ShellError> {
        self.apply(TrayRequest::Update(self.handle, update)).await
    }
    pub async fn remove(&self) -> Result<(), ShellError> {
        self.apply(TrayRequest::Remove(self.handle)).await
    }
    async fn apply(&self, request: TrayRequest) -> Result<(), ShellError> {
        match self.app.shell(ShellRequest::Tray(request)).await? {
            ShellValue::Done => Ok(()),
            _ => Err(ShellError::Failed("invalid tray response".into())),
        }
    }
}

/// The process notification service, shared by the app's windows.
#[derive(Debug)]
pub struct Notifications<'a>(&'a App);

impl Notifications<'_> {
    async fn permission_for(
        &self,
        request: NotificationRequest,
    ) -> Result<NotificationPermission, ShellError> {
        match self.0.shell(ShellRequest::Notification(request)).await? {
            ShellValue::Permission(p) => Ok(p),
            _ => Err(unexpected_reply()),
        }
    }
    pub async fn permission(&self) -> Result<NotificationPermission, ShellError> {
        self.permission_for(NotificationRequest::Permission).await
    }
    pub async fn request_permission(&self) -> Result<NotificationPermission, ShellError> {
        self.permission_for(NotificationRequest::RequestPermission)
            .await
    }
    pub async fn show(&self, options: NotificationOptions) -> Result<Notification, ShellError> {
        match self
            .0
            .shell(ShellRequest::Notification(NotificationRequest::Show(
                options,
            )))
            .await?
        {
            ShellValue::NotificationId(id) => Ok(Notification {
                app: self.0.clone(),
                id,
            }),
            _ => Err(unexpected_reply()),
        }
    }
}

/// A shown notification. Closing an already retired notification succeeds.
#[derive(Clone, Debug)]
pub struct Notification {
    app: App,
    id: u64,
}

impl Notification {
    pub fn id(&self) -> u64 {
        self.id
    }
    pub async fn close(&self) -> Result<(), ShellError> {
        match self
            .app
            .shell(ShellRequest::Notification(NotificationRequest::Close(
                self.id,
            )))
            .await?
        {
            ShellValue::Done => Ok(()),
            _ => Err(unexpected_reply()),
        }
    }
}

/// Single-instance registration for this app.
#[derive(Debug)]
pub struct SingleInstance<'a>(&'a App);

impl SingleInstance<'_> {
    pub async fn enabled(&self) -> bool {
        matches!(self.0.activation().initial().await, Ok(Some(_)))
    }
}

/// Application updater client, backed by the host updater service.
#[derive(Debug)]
pub struct Updater<'a>(&'a App);

impl Updater<'_> {
    /// Check the configured manifest endpoint for an update newer than this build.
    pub async fn check(&self) -> Result<Option<Update>, UpdaterError> {
        self.check_with(UpdaterCheckOptions::default()).await
    }

    /// Check the configured manifest endpoint with custom headers or timeout.
    pub async fn check_with(
        &self,
        options: UpdaterCheckOptions,
    ) -> Result<Option<Update>, UpdaterError> {
        match self.0.updater_call(UpdaterRequest::Check(options)).await? {
            UpdaterValue::Check(info) => Ok(info.map(|info| Update {
                app: self.0.clone(),
                info,
            })),
            _ => Err(unexpected_updater_reply()),
        }
    }
}

fn unexpected_updater_reply() -> UpdaterError {
    UpdaterError::Failed {
        name: "UpdaterError".into(),
        message: "unexpected updater reply".into(),
    }
}

/// A verified update handle returned by [`Updater::check`].
#[derive(Clone, Debug)]
pub struct Update {
    app: App,
    info: UpdateInfo,
}

impl Update {
    pub fn handle(&self) -> u64 {
        self.info.handle
    }

    pub fn current_version(&self) -> &str {
        &self.info.current_version
    }

    pub fn version(&self) -> &str {
        &self.info.version
    }

    /// Unsigned publication date from the manifest; display as plain text only.
    pub fn pub_date(&self) -> Option<&str> {
        self.info.pub_date.as_deref()
    }

    /// Unsigned release notes from the manifest; display as plain text only.
    pub fn notes(&self) -> Option<&str> {
        self.info.notes.as_deref()
    }

    pub fn size(&self) -> u64 {
        self.info.size
    }

    pub fn info(&self) -> &UpdateInfo {
        &self.info
    }

    /// Download and cryptographically verify the update artifact, reporting
    /// progress to `on_progress`.
    pub async fn download(
        &self,
        on_progress: impl Fn(UpdateProgress) + Send + Sync + 'static,
    ) -> Result<(), UpdaterError> {
        match self
            .app
            .updater_call(UpdaterRequest::Download {
                handle: self.info.handle,
                on_progress: Some(Arc::new(on_progress)),
            })
            .await?
        {
            UpdaterValue::Done => Ok(()),
            _ => Err(unexpected_updater_reply()),
        }
    }

    /// Atomically install a previously downloaded update, optionally relaunching.
    pub async fn install(&self, relaunch: bool) -> Result<(), UpdaterError> {
        match self
            .app
            .updater_call(UpdaterRequest::Install {
                handle: self.info.handle,
                relaunch,
            })
            .await?
        {
            UpdaterValue::Done => Ok(()),
            _ => Err(unexpected_updater_reply()),
        }
    }

    /// Download, verify, and atomically install the update in one step.
    pub async fn download_and_install(
        &self,
        on_progress: impl Fn(UpdateProgress) + Send + Sync + 'static,
        relaunch: bool,
    ) -> Result<(), UpdaterError> {
        self.download(on_progress).await?;
        self.install(relaunch).await
    }

    /// Release the handle and delete any staged temporary file.
    pub async fn close(&self) -> Result<(), UpdaterError> {
        match self
            .app
            .updater_call(UpdaterRequest::Close {
                handle: self.info.handle,
            })
            .await?
        {
            UpdaterValue::Done => Ok(()),
            _ => Err(unexpected_updater_reply()),
        }
    }
}

/// The app window, for module code.
#[derive(Clone)]
pub struct Window(App);

impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Window")
    }
}

impl Window {
    /// This window's stable process-local identity.
    pub fn id(&self) -> AppWindowId {
        self.0.id
    }

    /// Host-assigned label, including after this handle's window closes.
    pub fn label(&self) -> String {
        self.0
            .host
            .get()
            .and_then(|host| host.label())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if self.id() == AppWindowId::PRIMARY {
                    "main".into()
                } else {
                    format!("window-{}", self.id())
                }
            })
    }

    pub fn request_close(&self) {
        self.op(WindowOp::RequestClose);
    }

    /// Emit a payload using its registered event descriptor.
    pub fn emit_typed<P: Serialize>(&self, event: Event<P>, payload: &P) -> Result<(), Error> {
        self.emit(event.name(), payload)
    }

    /// Deliver an event only to the document attached to this window.
    pub fn emit<P: Serialize>(&self, event: &str, payload: P) -> Result<(), Error> {
        let json = serde_json::to_string(&payload).map_err(|error| Error(error.to_string()))?;
        let sink = self
            .0
            .shared
            .windows
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&self.id())
            .and_then(|slot| slot.events.clone());
        if let Some(sink) = sink {
            sink.emit(event, json);
        }
        Ok(())
    }

    fn op(&self, op: WindowOp) {
        if let Some(host) = self.0.host.get() {
            host.window(op);
        }
    }
    pub fn focus(&self) {
        self.op(WindowOp::Focus);
    }

    pub fn set_title(&self, title: impl Into<String>) {
        self.op(WindowOp::SetTitle(title.into()));
    }
    pub fn set_zoom(&self, factor: f64) {
        self.op(WindowOp::SetZoom(factor));
    }

    /// Save this window's persistent state, if `shell.windowState` is on.
    pub async fn save_state(&self) -> Result<(), Error> {
        self.window_state(ShellRequest::WindowStateSave).await
    }

    /// Restore this window's persistent state, if `shell.windowState` is on.
    pub async fn restore_state(&self) -> Result<(), Error> {
        self.window_state(ShellRequest::WindowStateRestore).await
    }

    async fn window_state(&self, request: ShellRequest) -> Result<(), Error> {
        match self.0.shell(request).await {
            Ok(ShellValue::Done) => Ok(()),
            Ok(_) => Err(Error("unexpected window state reply".into())),
            Err(ShellError::Unsupported) => Err(Error("window state is not enabled".into())),
            Err(ShellError::Failed(message)) => Err(Error(message)),
        }
    }
    /// Close this window even if its close handler would prevent the request.
    pub fn close(&self) {
        self.op(WindowOp::Close);
    }
    pub fn relaunch(&self) {
        self.op(WindowOp::Relaunch);
    }
    pub fn exit(&self, code: i32) {
        self.op(WindowOp::Exit(code));
    }
    /// Replace the window's menu (`None` removes it). Activated commands
    /// reach `Module::on_menu` handlers.
    pub fn set_menu(&self, menu: Option<Menu>) {
        self.op(WindowOp::SetMenu(menu));
    }
}

struct Entry {
    module: String,
    command: Box<dyn Command>,
}

/// The modules of an app runtime, as the host sees them.
pub struct Dispatcher {
    app: App,
    modules: Arc<Modules>,
}

struct Modules {
    names: Vec<String>,
    commands: HashMap<(String, String), Entry>,
    enabled: RwLock<Vec<String>>,
    setup: Mutex<Vec<SetupHandler>>,
    on_close: Vec<CloseHandler>,
    on_menu: Vec<MenuHandler>,
    activation_handlers: Vec<(String, ActivationHandler)>,
    notification_handlers: Vec<(String, NotificationHandler)>,
    shortcut_handlers: Vec<(String, ShortcutHandler)>,
    tray_handlers: Vec<(String, TrayHandler)>,
    on_exit: Mutex<Vec<ExitHandler>>,
}

impl fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dispatcher")
            .field("modules", &self.modules.names)
            .finish_non_exhaustive()
    }
}

/// Collect modules into the dispatcher `oxreact_host::runtime_main` takes.
pub fn dispatcher(modules: impl IntoIterator<Item = Module>) -> Arc<Dispatcher> {
    let app = App::new();
    let mut names = Vec::new();
    let mut commands = HashMap::new();
    let mut setup = Vec::new();
    let mut on_close = Vec::new();
    let mut on_menu = Vec::new();
    let mut activation_handlers = Vec::new();
    let mut notification_handlers = Vec::new();
    let mut shortcut_handlers = Vec::new();
    let mut tray_handlers = Vec::new();
    let mut on_exit = Vec::new();
    for module in modules {
        for (id, state) in module.states {
            app.shared
                .states
                .write()
                .unwrap_or_else(|poison| poison.into_inner())
                .insert(id, state);
        }
        for command in module.commands {
            let key = (module.name.clone(), command.name().to_owned());
            commands.insert(
                key,
                Entry {
                    module: module.name.clone(),
                    command,
                },
            );
        }
        setup.extend(module.setup);
        on_close.extend(module.on_close);
        on_menu.extend(module.on_menu);
        shortcut_handlers.extend(
            module
                .shortcut_handlers
                .into_iter()
                .map(|h| (module.name.clone(), h)),
        );
        tray_handlers.extend(
            module
                .tray_handlers
                .into_iter()
                .map(|h| (module.name.clone(), h)),
        );
        notification_handlers.extend(
            module
                .notification_handlers
                .into_iter()
                .map(|handler| (module.name.clone(), handler)),
        );
        activation_handlers.extend(
            module
                .activation_handlers
                .into_iter()
                .map(|handler| (module.name.clone(), handler)),
        );
        on_exit.extend(module.on_exit);
        names.push(module.name);
    }
    Arc::new(Dispatcher {
        app,
        modules: Arc::new(Modules {
            names,
            commands,
            enabled: RwLock::default(),
            setup: Mutex::new(setup),
            on_close,
            on_menu,
            activation_handlers,
            notification_handlers,
            shortcut_handlers,
            tray_handlers,
            on_exit: Mutex::new(on_exit),
        }),
    })
}

impl Dispatcher {
    /// The app handle, for tests and for code that drives modules directly.
    pub fn app(&self) -> &App {
        &self.app
    }

    fn error(message: impl fmt::Display) -> NativeResult {
        Err(serde_json::to_string(&message.to_string()).unwrap_or_else(|_| "\"error\"".into()))
    }
}

impl NativeDispatcher for Dispatcher {
    fn modules(&self) -> Vec<String> {
        self.modules
            .enabled
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn start(&self, host: Arc<dyn NativeHost>, enabled: &[String]) {
        if let Some(label) = host.label()
            && let Some(primary) = self
                .app
                .shared
                .windows
                .write()
                .unwrap_or_else(|poison| poison.into_inner())
                .get_mut(&self.app.id)
        {
            primary.label = label.to_owned();
        }
        let _ = self.app.host.set(host);
        *self
            .modules
            .enabled
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = self
            .modules
            .names
            .iter()
            .filter(|name| enabled.contains(name))
            .cloned()
            .collect();
        for name in enabled {
            if !self.modules.names.contains(name) {
                eprintln!(
                    "oxreact-native: oxreact.config.ts enables module {name:?}, which this runtime does not contain"
                );
            }
        }
        let setup = std::mem::take(
            &mut *self
                .modules
                .setup
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        );
        for run in setup {
            run(&self.app);
        }
    }

    fn bind_window(
        &self,
        id: AppWindowId,
        host: Arc<dyn NativeHost>,
    ) -> Result<Arc<dyn NativeDispatcher>, String> {
        let label = host
            .label()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("window-{id}"));
        let host = Arc::new(OnceLock::from(host));
        let mut windows = self
            .app
            .shared
            .windows
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if windows.values().any(|slot| slot.label == label) {
            return Err(format!("window label {label:?} is already in use"));
        }
        let std::collections::btree_map::Entry::Vacant(slot) = windows.entry(id) else {
            return Err(format!("native window {id} already exists"));
        };
        slot.insert(WindowSlot {
            host: host.clone(),
            label,
            events: None,
        });
        Ok(Arc::new(Self {
            app: App {
                shared: Arc::clone(&self.app.shared),
                id,
                host,
            },
            modules: Arc::clone(&self.modules),
        }))
    }

    fn detach(&self) {
        self.app
            .shared
            .windows
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&self.app.id);
    }

    fn attach(&self, events: Arc<dyn NativeEvents>) {
        if let Some(slot) = self
            .app
            .shared
            .windows
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .get_mut(&self.app.id)
        {
            slot.events = Some(events);
        }
    }

    fn invoke(&self, call: NativeCall, reply: NativeReply) {
        let enabled = self
            .modules
            .enabled
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains(&call.module);
        if !enabled {
            reply(Self::error(format_args!(
                "native module {:?} is not enabled in oxreact.config.ts",
                call.module
            )));
            return;
        }
        let Some(entry) = self
            .modules
            .commands
            .get(&(call.module.clone(), call.command.clone()))
        else {
            reply(Self::error(format_args!(
                "native module {:?} has no command {:?}",
                call.module, call.command
            )));
            return;
        };
        debug_assert_eq!(entry.module, call.module);
        let runtime = self.app.runtime();
        let name = call.command;
        match entry.command.invoke(self.app.clone(), call.args) {
            Invocation::Blocking(run) => {
                runtime.spawn_blocking(move || {
                    let result = crate::crash::in_thread("native", || {
                        crate::crash::caught(std::panic::AssertUnwindSafe(run))
                    })
                    .unwrap_or_else(|_| Self::error(format_args!("command {name:?} panicked")));
                    reply(result);
                });
            }
            Invocation::Async(future) => {
                let mut future = future;
                let task = runtime.spawn(std::future::poll_fn(move |cx| {
                    crate::crash::in_thread("native", || {
                        crate::crash::caught(std::panic::AssertUnwindSafe(|| {
                            future.as_mut().poll(cx)
                        }))
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    })
                }));
                runtime.spawn(async move {
                    reply(task.await.unwrap_or_else(|_| {
                        Self::error(format_args!("command {name:?} panicked"))
                    }));
                });
            }
        }
    }

    fn close_requested(&self) -> CloseRequest {
        let prevent = self
            .modules
            .on_close
            .iter()
            .any(|handler| handler(&self.app) == CloseRequest::Prevent);
        if prevent {
            CloseRequest::Prevent
        } else {
            CloseRequest::Allow
        }
    }

    fn shell_event(&self, event: &ShellEvent) -> bool {
        let enabled = self.modules();
        let activation = match event {
            ShellEvent::Activation(a) => a,
            ShellEvent::Shortcut(event) => {
                let mut handled = false;
                for (name, handler) in &self.modules.shortcut_handlers {
                    if enabled.contains(name) {
                        if crate::crash::caught(std::panic::AssertUnwindSafe(|| {
                            handler(&self.app, event)
                        }))
                        .is_ok()
                        {
                            handled = true;
                        } else {
                            eprintln!(
                                "oxreact-native: module {name:?} panicked handling a global shortcut"
                            );
                        }
                    }
                }
                return handled;
            }
            ShellEvent::Tray(event) => {
                let mut handled = false;
                for (name, handler) in &self.modules.tray_handlers {
                    if enabled.contains(name) {
                        match crate::crash::caught(std::panic::AssertUnwindSafe(|| {
                            handler(&self.app, event)
                        })) {
                            Ok(()) => handled = true,
                            Err(_) => eprintln!(
                                "oxreact-native: module {name:?} panicked handling tray item {:?}",
                                event.id
                            ),
                        }
                    }
                }
                return handled;
            }
            ShellEvent::Notification(event) => {
                let mut handled = false;
                for (name, handler) in &self.modules.notification_handlers {
                    if enabled.contains(name) {
                        if crate::crash::caught(std::panic::AssertUnwindSafe(|| {
                            handler(&self.app, *event)
                        }))
                        .is_ok()
                        {
                            handled = true;
                        } else {
                            eprintln!(
                                "oxreact-native: module {name:?} panicked while handling notification {}",
                                event.id
                            );
                        }
                    }
                }
                return handled;
            }
        };
        let mut handled = false;
        for (name, handler) in &self.modules.activation_handlers {
            if enabled.contains(name) {
                match crate::crash::caught(std::panic::AssertUnwindSafe(|| {
                    handler(&self.app, activation)
                })) {
                    Ok(matched) => handled |= matched,
                    Err(_) => eprintln!(
                        "oxreact-native: module {name:?} panicked while handling activation {}",
                        activation.id
                    ),
                }
            }
        }
        handled
    }

    fn menu(&self, id: &str) {
        if self.modules.on_menu.is_empty() {
            return;
        }
        let handlers = self.modules.on_menu.clone();
        let app = self.app.clone();
        let id = id.to_owned();
        self.app.runtime().spawn_blocking(move || {
            for handler in handlers {
                if crate::crash::caught(std::panic::AssertUnwindSafe(|| handler(&app, &id)))
                    .is_err()
                {
                    eprintln!("oxreact-native: a menu handler panicked on {id:?}");
                }
            }
        });
    }

    fn script_error(&self, report: &ScriptErrorReport) {
        let shared = &self.app.shared;
        let handlers: Vec<_> = shared
            .script_error_handlers
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .map(|(_, handler)| handler.clone())
            .collect();
        if handlers.is_empty() {
            return;
        }
        if shared
            .script_errors_in_flight
            .fetch_add(1, Ordering::AcqRel)
            >= SCRIPT_ERRORS_IN_FLIGHT
        {
            shared
                .script_errors_in_flight
                .fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let app = self.app.clone();
        let report = report.clone();
        self.app.runtime().spawn_blocking(move || {
            for handler in handlers {
                if crate::crash::caught(std::panic::AssertUnwindSafe(|| handler(&app, &report)))
                    .is_err()
                {
                    eprintln!("oxreact-native: a script error handler panicked");
                }
            }
            app.shared
                .script_errors_in_flight
                .fetch_sub(1, Ordering::AcqRel);
        });
    }

    fn exit(&self) {
        let handlers = std::mem::take(
            &mut *self
                .modules
                .on_exit
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        );
        for handler in handlers {
            handler(&self.app);
        }
    }
}

/// Used by `#[export]`; not part of the API.
#[doc(hidden)]
pub mod __private {
    use crate::bridge::NativeResult;
    pub use serde;
    use serde::{Serialize, de::DeserializeOwned};

    pub fn parse_args<T: DeserializeOwned>(command: &str, args: &str) -> Result<T, String> {
        serde_json::from_str(if args.is_empty() { "{}" } else { args }).map_err(|error| {
            json_error(format_args!(
                "invalid arguments for command {command:?}: {error}"
            ))
        })
    }

    pub fn missing_state(command: &str, type_name: &str) -> String {
        json_error(format_args!(
            "command {command:?} needs state {type_name}, which no module manages"
        ))
    }

    fn json_error(message: std::fmt::Arguments<'_>) -> String {
        serde_json::to_string(&message.to_string()).unwrap_or_else(|_| "\"error\"".into())
    }

    pub fn ok<T: Serialize + ?Sized>(value: &T) -> NativeResult {
        serde_json::to_string(value)
            .map_err(|error| json_error(format_args!("could not serialize the result: {error}")))
    }

    pub fn result<T: Serialize, E: Serialize>(value: Result<T, E>) -> NativeResult {
        match value {
            Ok(value) => ok(&value),
            Err(error) => Err(serde_json::to_string(&error).unwrap_or_else(|error| {
                json_error(format_args!("could not serialize the error: {error}"))
            })),
        }
    }
}
