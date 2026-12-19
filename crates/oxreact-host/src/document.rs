// SPDX-License-Identifier: MIT

use std::{
    fs::File,
    path::Path,
    sync::{Arc, Mutex, Once, mpsc},
    thread::{self, JoinHandle, ScopedJoinHandle},
    time::{Duration, Instant},
};

use oxreact_assets::Pack;
use oxreact_compositor::Painter;
use oxreact_js::{
    DocumentShutdown, ScriptSources,
    document::{
        ChildDocumentServices, DocumentError, DocumentOptions, DocumentRunner, DocumentTask,
        InitialViewport,
    },
};
use oxreact_layout::StaticDocument;
use oxreact_types::{
    engine::{ColorScheme, MediaState, PointerMedia},
    host::HostRequest,
    pack::{MANIFEST_PATH, is_valid_pack_path},
    render::{FrameDemand, ResourceSender},
};
use url::Url;
use winit::window::Theme;

use crate::{HostError, canvas::PendingCanvasRequests, failure, pipeline::DocumentPipeline};
use crate::{
    native::{ModuleDialogs, NativeRuntime, WindowSink},
    services::{ClipboardMode, FileDialogMode, FullscreenMode, HostService},
};
use oxreact_types::native::NativeDispatcher;

include!(concat!(env!("OUT_DIR"), "/oxreact-dom.rs"));

pub(crate) const DOCUMENT_JOIN_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) type DocumentThread = Arc<Mutex<Option<JoinHandle<()>>>>;

pub(crate) fn request_document_stop(
    shutdown: &DocumentShutdown,
    tasks: &mpsc::Sender<DocumentTask>,
    pending_canvas: &PendingCanvasRequests,
) {
    shutdown.close();
    let _ = tasks.send(DocumentTask::Shutdown);
    pending_canvas.fail_all();
}

pub(crate) fn join_document_thread(document: &DocumentThread) -> Result<(), HostError> {
    let Some(document) = document.lock().unwrap().take() else {
        return Ok(());
    };
    join_thread(document)
}

pub(crate) fn join_scoped_document_thread<T>(
    document: ScopedJoinHandle<'_, T>,
) -> Result<T, HostError> {
    join_thread(document)
}

fn join_thread<T>(document: impl DocumentJoin<T>) -> Result<T, HostError> {
    let deadline = Instant::now() + DOCUMENT_JOIN_TIMEOUT;
    while !document.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if !document.is_finished() {
        eprintln!(
            "oxreact-runtime: document thread did not stop within {DOCUMENT_JOIN_TIMEOUT:?}; waiting before renderer teardown"
        );
    }
    document
        .join()
        .map_err(|_| failure("ThreadError", "document thread panicked"))
}

trait DocumentJoin<T> {
    fn is_finished(&self) -> bool;
    fn join(self) -> thread::Result<T>;
}

impl<T> DocumentJoin<T> for JoinHandle<T> {
    fn is_finished(&self) -> bool {
        JoinHandle::is_finished(self)
    }

    fn join(self) -> thread::Result<T> {
        JoinHandle::join(self)
    }
}

impl<T> DocumentJoin<T> for ScopedJoinHandle<'_, T> {
    fn is_finished(&self) -> bool {
        ScopedJoinHandle::is_finished(self)
    }

    fn join(self) -> thread::Result<T> {
        ScopedJoinHandle::join(self)
    }
}

/// The location and host endpoint belong to the same top-level document.
#[derive(Clone)]
pub(crate) struct WindowDocument {
    pub(crate) origins: oxreact_js::AppOrigins,
    pub(crate) location: Url,
    pub(crate) context: Arc<dyn oxreact_types::host::WindowContext>,
}

pub(crate) struct DocumentChannels {
    pub(crate) document: Option<WindowDocument>,
    pub(crate) resources: ResourceSender,
    pub(crate) host_requests: mpsc::Sender<HostRequest>,
    pub(crate) canvas: Option<crate::canvas::Backend>,
    pub(crate) native: Option<Arc<dyn NativeDispatcher>>,
    /// The pack configures an updater, so the page gets `updater`.
    pub(crate) updater: bool,
    /// Records the top-level document for replay. A developer hook.
    pub(crate) tap: Option<Arc<dyn oxreact_journal::JournalTap>>,
    /// Warn when a layout read forces a layout. A developer hook.
    pub(crate) forced_layout: bool,
    pub(crate) inspector: Option<crate::inspector::WindowInspector>,
}

pub(crate) struct DocumentControl {
    pub shutdown: DocumentShutdown,
    pub frame_demand: FrameDemand,
}

#[cfg(target_os = "linux")]
pub(crate) type MenuActivation = Box<dyn Fn(String, Vec<usize>) + Send>;

pub(crate) struct HostRuntime {
    #[cfg(target_os = "linux")]
    pub(crate) menu_activate: Option<MenuActivation>,
    pub(crate) document: Option<WindowDocument>,
    pub(crate) test_control: bool,
    pub(crate) clipboard: ClipboardMode,
    pub(crate) file_dialogs: FileDialogMode,
    pub(crate) fullscreen: FullscreenMode,
    /// Applies page and module window operations.
    pub(crate) window: WindowSink,
    /// The app runtime's native modules, if it has any.
    pub(crate) native: Option<NativeRuntime>,
    /// Shared process updater service (constructed from pack manifest when `None`).
    pub(crate) updater: Option<Arc<crate::updater::UpdaterService>>,
    /// Records the top-level document for replay. A developer hook.
    pub(crate) tap: Option<Arc<dyn oxreact_journal::JournalTap>>,
    /// Warn when a layout read forces a layout. A developer hook.
    pub(crate) forced_layout: bool,
    pub(crate) inspector: Option<crate::inspector::WindowInspector>,
}

pub(crate) fn desktop_media(theme: Option<Theme>) -> MediaState {
    MediaState {
        scrollbars: crate::scrollbars::profile(),
        color_scheme: if theme == Some(Theme::Dark) {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        },
        primary_pointer: PointerMedia::Fine,
        primary_hover: true,
        any_fine_pointer: true,
        any_hover: true,
        ..MediaState::default()
    }
}

pub(crate) fn open_pack(path: &Path) -> Result<Pack, HostError> {
    let file = File::open(path)
        .map_err(|error| failure("PackError", format_args!("{}: {error}", path.display())))?;
    let pack = Pack::open_file(file)
        .map_err(|error| failure("PackError", format_args!("{}: {error}", path.display())))?;
    crate::crash::configure(&pack)?;
    Ok(pack)
}

fn v8_worker_count(available_cpus: usize) -> u32 {
    available_cpus.saturating_sub(1).clamp(1, 2) as u32
}

pub(crate) fn initialize_v8() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let cpus = thread::available_parallelism().map_or(1, |n| n.get());
        oxreact_js::initialize_engine(v8_worker_count(cpus));
        oxreact_layout::configure_worker_pool(cpus);
    });
}

pub(crate) fn document_location(pack: &Pack) -> Result<(Url, bool), HostError> {
    manifest_location(manifest(pack)?.as_ref())
}

pub(crate) fn manifest(pack: &Pack) -> Result<Option<serde_json::Value>, HostError> {
    pack.read_entry(MANIFEST_PATH)
        .map_err(|error| failure("PackError", error))?
        .map(|asset| serde_json::from_slice::<serde_json::Value>(&asset.bytes))
        .transpose()
        .map_err(|error| failure("PackError", error))
}

fn manifest_location(manifest: Option<&serde_json::Value>) -> Result<(Url, bool), HostError> {
    let path = match manifest {
        None => "/index.html",
        Some(manifest) => manifest
            .get("entry_html")
            .and_then(serde_json::Value::as_str)
            .filter(|path| is_valid_pack_path(path))
            .ok_or_else(|| failure("PackError", "invalid manifest entry_html"))?,
    };
    let origin = manifest.and_then(|manifest| manifest.pointer("/dev/origin"));
    let mut url = if let Some(origin) = origin {
        origin
            .as_str()
            .and_then(|origin| Url::parse(origin).ok())
            .filter(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
            .ok_or_else(|| failure("PackError", "invalid manifest dev.origin"))?
    } else {
        Url::parse("http://oxreact.invalid/").unwrap()
    };
    if path != "/index.html" {
        url.path_segments_mut()
            .unwrap()
            .clear()
            .extend(path[1..].split('/'));
    }
    Ok((url, origin.is_some()))
}

pub(crate) fn runner<'pack>(
    pack: &'pack Arc<Pack>,
    painter: Painter,
    channels: DocumentChannels,
    initial: impl Into<InitialViewport>,
    test_control: bool,
    control: DocumentControl,
    clock: impl Fn() -> Instant + 'static,
) -> Result<DocumentRunner<'pack>, HostError> {
    let DocumentControl {
        shutdown,
        frame_demand,
    } = control;
    let DocumentChannels {
        document,
        resources,
        host_requests,
        canvas,
        native,
        updater,
        tap,
        forced_layout,
        inspector,
    } = channels;
    let InitialViewport {
        tick: initial_tick,
        media,
    } = initial.into();
    let packed = pack
        .document_bytes()
        .map_err(|error| failure("PackError", error))?;
    let (entry, dev) = document_location(pack)?;
    let (url, context, origins) = match document {
        Some(window) => (window.location, Some(window.context), window.origins),
        None => (entry, None, Default::default()),
    };
    oxreact_native::crash::set_window(
        context
            .as_ref()
            .map_or(oxreact_types::host::AppWindowId::PRIMARY, |w| {
                w.current().id()
            })
            .to_string(),
        url.as_str(),
    );
    let registry = origins.blobs.for_document(&url);
    let engine_registry = registry.clone();
    let resolver: Arc<oxreact_assets::BlobResolver> = Arc::new(move |url| {
        engine_registry
            .resolve(url)
            .map(|asset| (asset.bytes, asset.mime))
    });
    let image_demand = frame_demand.clone();
    // Use the same scrollbar profile for every document in the window.
    let scrollbars = std::env::var("OXREACT_VISIBLE_SCROLLBARS").as_deref() != Ok("0");
    let configure = move |engine: StaticDocument<'pack>| {
        engine
            .with_visible_scrollbars(scrollbars)
            .with_image_frame_demand(image_demand.clone())
            .with_blob_resolver(resolver.clone())
    };
    let engine = configure(
        StaticDocument::from_pack(pack, url.clone(), resources.clone())
            .map_err(|error| failure("DocumentError", error))?,
    );
    let mut sources =
        ScriptSources::from_pack(Arc::clone(pack), |path| dom_module(path).map(str::to_owned))
            .with_blob_registry(registry.clone())
            .with_host_requests(host_requests)
            .with_shutdown(shutdown);
    if let Some(inspector) = inspector {
        sources = sources.with_inspector(inspector.target, inspector.wait);
    }
    sources.window_context = context;
    sources.origins = origins;
    let sources = if let Some(canvas) = canvas.clone() {
        sources.with_canvas_backend(canvas)
    } else {
        sources
    };
    let sources = if dev {
        sources.with_dev_server()
    } else {
        sources
    };
    let sources = if let Some(native) = native {
        sources.with_native(native)
    } else {
        sources
    };
    let sources = if updater {
        sources.with_updater()
    } else {
        sources
    };
    let sources = if forced_layout {
        sources.with_forced_layout_detection()
    } else {
        sources
    };
    let sources = if let Some(tap) = tap {
        sources.with_journal_tap(tap)
    } else {
        sources
    };
    let child_painter = painter.child_painters();
    DocumentRunner::new_with_frame_factory(
        DocumentOptions {
            url: url.into(),
            initial_tick,
            time_origin: initial_tick.vsync,
            test_control,
            frame_demand,
        },
        packed,
        sources,
        Box::new(engine),
        Box::new(painter),
        clock,
        media,
        Some(Box::new(move |root, quirks, base| {
            let resources = resources
                .child_document()
                .map_err(|error| DocumentError::Setup(error.to_string()))?;
            let canvas = canvas.as_ref().map(|backend| {
                Box::new(backend.for_document(resources.clone()))
                    as Box<dyn oxreact_js::CanvasBackend>
            });
            let child = StaticDocument::blank(pack, root, quirks, base.clone(), resources.clone())
                .map_err(DocumentError::Engine)?;
            Ok(ChildDocumentServices {
                canvas,
                engine: Box::new(configure(child)),
                painter: Box::new(child_painter(resources)),
            })
        })),
    )
    .map_err(|error| failure("DocumentError", error))
}

#[cfg(target_os = "linux")]
fn menu_document(
    resources: &ResourceSender,
    painter: &impl Fn(ResourceSender) -> Painter,
) -> Result<oxreact_js::document::MenuDocument<'static>, DocumentError> {
    static PACK: std::sync::OnceLock<Result<Arc<Pack>, String>> = std::sync::OnceLock::new();
    let pack = PACK
        .get_or_init(|| {
            Pack::embedded(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/linux-menu.oxpak"
            )))
            .map(Arc::new)
            .map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(|err| DocumentError::Setup(err.clone()))?;
    let url = Url::parse("https://menu.oxreact.invalid/index.html").unwrap();
    let sender = resources
        .child_document()
        .map_err(|err| DocumentError::Setup(err.to_string()))?;
    let engine = StaticDocument::from_pack(pack, url.clone(), sender.clone())
        .map_err(DocumentError::Engine)?;
    Ok(oxreact_js::document::MenuDocument {
        url: url.into(),
        packed: pack
            .document_bytes()
            .map_err(|e| DocumentError::Setup(e.to_string()))?,
        sources: ScriptSources::from_pack(Arc::clone(pack), |path| {
            dom_module(path).map(str::to_owned)
        }),
        engine: Box::new(engine),
        painter: Box::new(painter(sender)),
    })
}

pub(crate) fn run_packed(
    pack: Arc<Pack>,
    (tasks, wake_tasks): (mpsc::Receiver<DocumentTask>, mpsc::Sender<DocumentTask>),
    pipeline: DocumentPipeline,
    runtime: HostRuntime,
    control: DocumentControl,
    clock: impl Fn() -> Instant + 'static,
    mut committed: impl FnMut(Option<u32>),
) -> Result<(), HostError> {
    let DocumentControl {
        shutdown,
        frame_demand,
    } = control;
    let stop_tasks = wake_tasks.clone();
    let Some((initial, title)) = InitialViewport::receive_with_title(&tasks) else {
        shutdown.close();
        let _ = stop_tasks.send(DocumentTask::Shutdown);
        return Ok(());
    };
    let startup = oxreact_gpu::StartupSpan::new("document-bootstrap-and-first-commit");
    let pack_manifest = manifest(&pack)?;
    let updater = runtime
        .updater
        .or_else(|| crate::updater::UpdaterService::from_manifest(pack_manifest.as_ref()));
    if let Some(native) = &runtime.native {
        let dialogs = match &runtime.file_dialogs {
            FileDialogMode::Queued(queue) => ModuleDialogs::Queued(queue.clone()),
            FileDialogMode::System => ModuleDialogs::System,
        };
        native.start(
            runtime.window.clone(),
            dialogs,
            pack_manifest.as_ref(),
            updater.clone(),
        );
    }
    let dispatcher = runtime
        .native
        .as_ref()
        .map(|native| Arc::clone(&native.dispatcher));
    let has_updater = updater.is_some();
    let host_service = match HostService::start_with_updater(
        wake_tasks.clone(),
        runtime.clipboard,
        runtime.file_dialogs,
        runtime.fullscreen,
        runtime.window,
        updater,
    ) {
        Ok(service) => service,
        Err(error) => {
            shutdown.close();
            let _ = stop_tasks.send(DocumentTask::Shutdown);
            return Err(error);
        }
    };
    #[cfg(target_os = "linux")]
    let menu_services = runtime.menu_activate.map(|activate| {
        (
            activate,
            pipeline.resources.clone(),
            pipeline.painter.child_painters(),
        )
    });
    let window_context = runtime
        .document
        .as_ref()
        .map(|window| Arc::clone(&window.context));
    let mut runner = match runner(
        &pack,
        pipeline.painter,
        DocumentChannels {
            document: runtime.document,
            resources: pipeline.resources,
            host_requests: host_service.sender(),
            canvas: pipeline.canvas,
            native: dispatcher,
            updater: has_updater,
            tap: runtime.tap,
            forced_layout: runtime.forced_layout,
            inspector: runtime.inspector,
        },
        initial,
        runtime.test_control,
        DocumentControl {
            shutdown: shutdown.clone(),
            frame_demand,
        },
        clock,
    ) {
        Ok(runner) => runner,
        Err(_) if shutdown.is_closed() => return Ok(()),
        Err(error) => {
            shutdown.close();
            let _ = stop_tasks.send(DocumentTask::Shutdown);
            return Err(error);
        }
    };
    #[cfg(target_os = "linux")]
    if let Some((activate, resources, painter)) = menu_services {
        runner.enable_window_menu(move || menu_document(&resources, &painter), activate);
    }
    if let Some(window) = window_context {
        let tasks = wake_tasks.clone();
        if let Some(publish) = window.connect_accessibility(Box::new(move |request| {
            let _ = tasks.send(DocumentTask::Accessibility(request));
        })) {
            runner.set_accessibility_sink(publish);
        }
    }
    if let Some(title) = title {
        runner.set_accessibility_title(title);
    }
    runner.set_network_wakeup(wake_tasks);
    if let Err(error) = runner.frame(initial.tick) {
        if shutdown.is_closed() {
            // Render can close the document while startup is still in flight.
            return Ok(());
        }
        shutdown.close();
        let _ = stop_tasks.send(DocumentTask::Shutdown);
        return Err(failure("DocumentError", error));
    }
    drop(startup);
    committed(None);
    let result = runner.run(tasks, |frame| committed(frame.last_keydown_in_batch));
    if result.is_err() {
        shutdown.close();
        let _ = stop_tasks.send(DocumentTask::Shutdown);
    }
    result.map_err(|error| failure("DocumentError", error))
}

#[cfg(test)]
mod tests {
    use oxreact_compositor::FrameMailbox;
    use oxreact_paint::Primitive;
    use oxreact_types::{
        Size,
        render::{FrameTick, Viewport, resource_channel},
    };

    #[test]
    fn v8_workers_leave_room_for_foreground_threads() {
        assert_eq!([1, 2, 3, 4, 32].map(v8_worker_count), [1, 1, 2, 2, 2]);
    }

    #[test]
    fn resolves_pack_entries_against_the_declared_dev_origin() {
        use serde_json::json;

        let manifest = json!({
            "entry_html": "/nested/index.html",
            "dev": { "origin": "http://127.0.0.1:5173", "entry": "/src/main.tsx" },
        });
        let (url, dev) = super::manifest_location(Some(&manifest)).unwrap();
        assert!(dev);
        assert_eq!(url.as_str(), "http://127.0.0.1:5173/nested/index.html");
        let (url, dev) =
            super::manifest_location(Some(&json!({ "entry_html": "/check.html" }))).unwrap();
        assert!(!dev);
        assert_eq!(url.as_str(), "http://oxreact.invalid/check.html");
        let invalid = json!({
            "entry_html": "/index.html",
            "dev": { "origin": "http://127.0.0.1:5173/subdir" },
        });
        assert_eq!(
            super::manifest_location(Some(&invalid)).unwrap_err().name,
            "PackError"
        );
    }

    #[test]
    fn serves_the_root_index_at_the_origin_root() {
        use serde_json::json;

        let packed = json!({ "entry_html": "/index.html" });
        let dev = json!({
            "entry_html": "/index.html",
            "dev": { "origin": "http://127.0.0.1:5173" },
        });
        for (manifest, expected) in [
            (None, "http://oxreact.invalid/"),
            (Some(&packed), "http://oxreact.invalid/"),
            (Some(&dev), "http://127.0.0.1:5173/"),
        ] {
            assert_eq!(manifest_location(manifest).unwrap().0.as_str(), expected);
        }
    }

    use super::*;

    fn test_runner(
        pack: &Arc<Pack>,
        demand: FrameDemand,
    ) -> (
        (
            HostService,
            mpsc::Receiver<oxreact_types::render::ResourceMessage>,
        ),
        DocumentRunner<'_>,
        Arc<FrameMailbox>,
        FrameTick,
    ) {
        initialize_v8();
        let mailbox = Arc::new(FrameMailbox::default());
        let (resources, updates) = resource_channel();
        let painter = Painter::new(Arc::clone(&mailbox), resources.clone());
        let first = crate::static_tick(Viewport {
            css: Size {
                width: 40.0,
                height: 30.0,
            },
            device: [60, 45],
            scale: 1.5,
            epoch: 1,
        });
        let (host_tasks, _host_replies) = mpsc::channel();
        let host_service = HostService::start(
            host_tasks,
            ClipboardMode::Memory(crate::services::MemoryClipboard::default()),
            FileDialogMode::Queued(crate::services::FileDialogQueue::default()),
            FullscreenMode::Recorded(Default::default()),
            crate::native::RecordedWindow::default().sink(),
        )
        .unwrap();
        let runner = runner(
            pack,
            painter,
            DocumentChannels {
                document: None,
                resources,
                host_requests: host_service.sender(),
                canvas: None,
                native: None,
                updater: false,
                tap: None,
                inspector: None,
                forced_layout: false,
            },
            first,
            true,
            DocumentControl {
                shutdown: DocumentShutdown::default(),
                frame_demand: demand,
            },
            move || first.vsync,
        )
        .unwrap();
        ((host_service, updates), runner, mailbox, first)
    }

    fn fixture_pack() -> Arc<Pack> {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-js.oxpak");
        Arc::new(open_pack(&fixture).unwrap())
    }

    #[test]
    fn a_key_queued_after_a_tick_can_dispatch_in_its_commit_batch() {
        use oxreact_types::{
            DocumentId, NodeId,
            host::{Input, InputTask, KeyKind},
        };
        let pack = fixture_pack();
        let (_services, mut runner, _, mut tick) = test_runner(&pack, FrameDemand::default());
        runner.frame(tick).unwrap();
        let (tasks, incoming) = mpsc::channel();
        tick.sequence += 1;
        tasks.send(DocumentTask::Frame(tick)).unwrap();
        tasks
            .send(DocumentTask::Input {
                task: InputTask {
                    document: DocumentId::ROOT,
                    request: 7,
                    target: NodeId::NONE,
                    related: NodeId::NONE,
                    time: tick.vsync,
                    modifiers: Default::default(),
                    input: Input::Key {
                        kind: KeyKind::Down,
                        key: "a".into(),
                        code: "KeyA".into(),
                        location: 0,
                        repeat: false,
                        composing: false,
                    },
                },
                reply: None,
                coordinates: None,
            })
            .unwrap();
        let mut batches = Vec::new();
        runner
            .run(incoming, |frame| {
                batches.push(frame.last_keydown_in_batch);
                if batches.len() == 1 {
                    tick.sequence += 1;
                    tasks.send(DocumentTask::Frame(tick)).unwrap();
                } else {
                    tasks.send(DocumentTask::Shutdown).unwrap();
                }
            })
            .unwrap();
        assert_eq!(batches, [Some(7), None]);
    }

    #[test]
    fn accessibility_publication_follows_window_activation_and_node_lifetime() {
        use oxreact_types::a11y::{
            FullOrDelta,
            accesskit::{Action, ActionRequest, Role, TreeId},
        };
        let pack = fixture_pack();
        let (_service, mut runner, _, tick) = test_runner(&pack, FrameDemand::new(|| {}));
        let (send, updates) = mpsc::channel();
        runner.set_accessibility_sink(move |update| send.send(update).unwrap());
        runner.eval("const b=document.createElement('button'); b.textContent='Save'; document.body.appendChild(b); b.focus()").unwrap();
        runner.frame(tick).unwrap();
        assert!(updates.try_recv().is_err());
        runner.activate_accessibility(1);
        runner.frame(tick).unwrap();
        let full = updates.try_recv().unwrap();
        assert!(full.follows(1, None));
        let (id, button) = full
            .update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some("Save"))
            .unwrap();
        assert_eq!(full.update.focus, *id);
        assert!(button.bounds().unwrap().width() > 0.);
        let click = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: *id,
            data: None,
        };
        assert!(runner.resolve_accessibility_action(1, &click).is_some());
        runner.eval("b.remove()").unwrap();
        runner.frame(tick).unwrap();
        let delta = updates.try_recv().unwrap();
        assert!(delta.follows(1, Some(0)));
        assert!(runner.resolve_accessibility_action(1, &click).is_none());
        runner.activate_accessibility(2);
        runner.deactivate_accessibility(1);
        runner.frame(tick).unwrap();
        assert_eq!(updates.try_recv().unwrap().kind, FullOrDelta::Full);
        runner.deactivate_accessibility(2);
        runner.eval("document.body.appendChild(b)").unwrap();
        runner.frame(tick).unwrap();
        assert!(updates.try_recv().is_err());
    }

    #[test]
    fn title_only_updates_rename_the_window_and_survive_reactivation() {
        use oxreact_types::a11y::accesskit::Role;
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (send, updates) = mpsc::channel();
        runner.set_accessibility_sink(move |update| send.send(update).unwrap());
        runner.eval("document.title='Document title'").unwrap();
        runner.set_accessibility_title("Native window".into());
        runner.activate_accessibility(1);
        runner.frame(tick).unwrap();
        let full = updates.try_recv().unwrap().update;
        let label = |role| {
            full.nodes
                .iter()
                .find(|(_, n)| n.role() == role)
                .unwrap()
                .1
                .label()
        };
        assert_eq!(label(Role::RootWebArea), Some("Document title"));
        assert_eq!(label(Role::Window), Some("Native window"));
        runner.set_accessibility_title("Renamed".into());
        runner.frame(tick).unwrap();
        let delta = updates.try_recv().unwrap().update;
        assert_eq!(delta.nodes.len(), 1);
        assert_eq!(delta.nodes[0].1.label(), Some("Renamed"));
        runner.deactivate_accessibility(1);
        runner.activate_accessibility(2);
        runner.frame(tick).unwrap();
        assert!(
            updates
                .try_recv()
                .unwrap()
                .update
                .nodes
                .iter()
                .any(|(_, n)| n.role() == Role::Window && n.label() == Some("Renamed"))
        );
    }

    #[test]
    fn actions_recheck_connected_targets_and_frame_owners_before_publication() {
        use oxreact_types::a11y::accesskit::{Action, ActionRequest, TreeId};
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (tx, rx) = mpsc::channel();
        runner.set_accessibility_sink(move |update| tx.send(update).unwrap());
        runner.eval("const f=document.body.appendChild(document.createElement('iframe')); const d=f.contentDocument; const b=d.body.appendChild(d.createElement('div')); b.setAttribute('role','button'); b.setAttribute('aria-label','Child')").unwrap();
        runner.activate_accessibility(5);
        runner.frame(tick).unwrap();
        let full = rx.recv().unwrap();
        let id = full
            .update
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Child"))
            .unwrap()
            .0;
        let click = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        };
        for (script, exposed) in [
            ("f.style.display='none'", false),
            ("f.style.display='block'", true),
            ("b.setAttribute('role','group')", false),
            ("b.setAttribute('role','button')", true),
            ("b.setAttribute('aria-hidden','true')", false),
            ("b.removeAttribute('aria-hidden')", true),
            (
                "const dialog=document.body.appendChild(document.createElement('dialog')); dialog.showModal()",
                false,
            ),
            ("dialog.close()", true),
            ("f.remove()", false),
        ] {
            runner.eval(script).unwrap();
            assert_eq!(
                runner.resolve_accessibility_action(5, &click).is_some(),
                exposed,
                "{script}"
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn a_queued_click_cannot_run_after_its_native_session_ends() {
        use oxreact_types::a11y::{
            A11yActionToken, A11yRequest,
            accesskit::{Action, ActionRequest, TreeId},
        };
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (tx, updates) = mpsc::channel();
        runner.set_accessibility_sink(move |update| tx.send(update).unwrap());
        runner.eval("let clicks=0; const b=document.body.appendChild(document.createElement('button')); b.onclick=()=>clicks++; b.focus()").unwrap();
        runner.activate_accessibility(1);
        runner.frame(tick).unwrap();
        let tree = updates.try_recv().unwrap().update;
        let session = Arc::new(());
        let (tasks, incoming) = mpsc::channel();
        tasks
            .send(DocumentTask::Accessibility(A11yRequest::Action {
                session: A11yActionToken::new(&session),
                epoch: 1,
                request: ActionRequest {
                    target_tree: TreeId::ROOT,
                    target_node: tree.focus,
                    action: Action::Click,
                    data: None,
                },
            }))
            .unwrap();
        // V8 is busy. The native session ends with its click still first in the queue.
        drop(session);
        tasks
            .send(DocumentTask::Accessibility(A11yRequest::Deactivate {
                epoch: 1,
            }))
            .unwrap();
        let (reply, count) = mpsc::channel();
        tasks
            .send(DocumentTask::Eval {
                script: "clicks".into(),
                reply,
            })
            .unwrap();
        drop(tasks);
        runner.run(incoming, |_| {}).unwrap();
        assert_eq!(count.try_recv().unwrap().unwrap(), "0");
    }

    #[test]
    fn native_value_and_focus_reach_the_provider_while_presentation_is_stalled() {
        use oxreact_types::a11y::{
            A11yRequest,
            accesskit::{Action, ActionData, ActionRequest, Role, TreeId},
        };
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (tx, updates) = mpsc::channel();
        runner.set_accessibility_sink(move |update| tx.send(update).unwrap());
        runner.eval("const field = document.body.appendChild(document.createElement('input')); field.value='Ada'").unwrap();
        runner.activate_accessibility(1);
        runner.frame(tick).unwrap();
        let full = updates.try_recv().unwrap().update;
        let (field, _) = full
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::TextInput)
            .unwrap();
        let session = Arc::new(());
        let (tasks, incoming) = mpsc::channel();
        for (action, data) in [
            (Action::Focus, None),
            (Action::SetValue, Some(ActionData::Value("Robin".into()))),
        ] {
            tasks
                .send(DocumentTask::Accessibility(A11yRequest::Action {
                    session: oxreact_types::a11y::A11yActionToken::new(&session),
                    epoch: 1,
                    request: ActionRequest {
                        action,
                        data,
                        target_tree: TreeId::ROOT,
                        target_node: *field,
                    },
                }))
                .unwrap();
        }
        let (reply, value) = mpsc::channel();
        tasks
            .send(DocumentTask::Eval {
                script: "field.value".into(),
                reply,
            })
            .unwrap();
        drop(tasks);
        runner
            .run(incoming, |_| panic!("unexpected renderer tick"))
            .unwrap();
        assert_eq!(value.try_recv().unwrap().unwrap(), r#""Robin""#);
        let delta = updates
            .try_recv()
            .expect("UIA readback needs a published delta");
        assert!(delta.follows(1, Some(0)));
        assert_eq!(delta.update.focus, *field);
        assert!(
            delta
                .update
                .nodes
                .iter()
                .any(|(id, node)| id == field && node.value() == Some("Robin"))
        );
    }

    #[test]
    fn queued_native_selection_preserves_backward_endpoints_and_rejects_old_ranges() {
        use oxreact_types::a11y::{
            A11yRequest,
            accesskit::{Action, ActionData, ActionRequest, TreeId},
        };
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (tx, rx) = mpsc::channel();
        runner.set_accessibility_sink(move |update| tx.send(update).unwrap());
        runner.eval("const field = document.body.appendChild(document.createElement('textarea')); field.value='A😀'; field.focus(); field.setSelectionRange(1,3,'backward')").unwrap();
        runner.activate_accessibility(12);
        runner.frame(tick).unwrap();
        let tree = rx.recv().unwrap().update;
        let (_, field) = tree.nodes.iter().find(|(id, _)| *id == tree.focus).unwrap();
        let request = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: TreeId::ROOT,
            target_node: tree.focus,
            data: Some(ActionData::SetTextSelection(
                *field.text_selection().unwrap(),
            )),
        };
        runner.eval("field.setSelectionRange(0,0)").unwrap();
        let (tasks, incoming) = mpsc::channel();
        let (reply, replies) = mpsc::channel();
        let session = Arc::new(());
        let select = |epoch| {
            tasks
                .send(DocumentTask::Accessibility(A11yRequest::Action {
                    session: oxreact_types::a11y::A11yActionToken::new(&session),
                    epoch,
                    request: request.clone(),
                }))
                .unwrap()
        };
        let read = || {
            tasks
                .send(DocumentTask::Eval {
                    script: "[field.selectionStart, field.selectionEnd, field.selectionDirection]"
                        .into(),
                    reply: reply.clone(),
                })
                .unwrap()
        };
        select(11);
        read();
        select(12);
        read();
        tasks
            .send(DocumentTask::Eval {
                script: "field.value='edited'".into(),
                reply: mpsc::channel().0,
            })
            .unwrap();
        select(12);
        read();
        drop(tasks);
        runner.run(incoming, |_| {}).unwrap();
        for expected in [
            r#"[0,0,"forward"]"#,
            r#"[1,3,"backward"]"#,
            r#"[6,6,"forward"]"#,
        ] {
            assert_eq!(replies.recv().unwrap().unwrap(), expected);
        }
    }

    #[test]
    fn accessibility_field_edits_keep_frame_coordinates_and_survive_a_full_rebuild() {
        use oxreact_types::a11y::accesskit::Role;
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (tx, rx) = mpsc::channel();
        runner.set_accessibility_sink(move |update| tx.send(update).unwrap());
        runner
            .eval(
                "const topField=document.body.appendChild(document.createElement('textarea'));
            const frame=document.body.appendChild(document.createElement('iframe'));
            frame.style.marginLeft='40px';
            const child=frame.contentDocument;
            const field=child.body.appendChild(child.createElement('textarea'));
            field.setAttribute('aria-label','Notes');",
            )
            .unwrap();
        runner.activate_accessibility(1);
        runner.frame(tick).unwrap();
        let full = rx.try_recv().unwrap().update;
        let (id, original) = full
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Notes"))
            .unwrap();
        runner.eval("field.value='Edited'").unwrap();
        runner.frame(tick).unwrap();
        let patch = rx.try_recv().unwrap();
        assert!(patch.follows(1, Some(0)));
        let field = patch.update.nodes.iter().find(|(k, _)| k == id).unwrap();
        assert_eq!(field.1.bounds(), original.bounds());
        assert_eq!(field.1.value(), Some("Edited"));
        assert!(
            patch
                .update
                .nodes
                .iter()
                .all(|(k, n)| k == id || n.role() == Role::TextRun)
        );

        // The root can consume its local patch before the child requests a
        // complete projection in the same checkpoint.
        runner
            .eval("topField.value='Root edit'; field.setAttribute('aria-label','Renamed')")
            .unwrap();
        runner.frame(tick).unwrap();
        let mixed = rx.try_recv().unwrap();
        assert!(mixed.follows(1, Some(1)));
        assert!(
            mixed.update.nodes.iter().any(
                |(_, n)| n.role() == Role::MultilineTextInput && n.value() == Some("Root edit")
            )
        );
        assert!(
            mixed
                .update
                .nodes
                .iter()
                .any(|(k, n)| k == id && n.label() == Some("Renamed"))
        );
    }

    #[test]
    fn native_selection_checks_the_field_after_an_intervening_dom_edit() {
        use oxreact_types::a11y::accesskit::{Action, ActionData, ActionRequest, TreeId};
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (tx, rx) = mpsc::channel();
        runner.set_accessibility_sink(move |update| tx.send(update).unwrap());
        runner.eval("const field = document.body.appendChild(document.createElement('textarea')); field.value='A😀'; field.focus(); field.setSelectionRange(1,3,'backward')").unwrap();
        runner.activate_accessibility(12);
        runner.frame(tick).unwrap();
        let tree = rx.recv().unwrap().update;
        let field = tree.nodes.iter().find(|(id, _)| *id == tree.focus).unwrap();
        let request = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: TreeId::ROOT,
            target_node: field.0,
            data: Some(ActionData::SetTextSelection(
                *field.1.text_selection().unwrap(),
            )),
        };
        let (_, anchor, focus) = runner
            .resolve_accessibility_selection(12, &request)
            .unwrap();
        assert_eq!((anchor, focus), (3, 1));
        runner.eval("field.value='changed'").unwrap();
        assert!(
            runner
                .resolve_accessibility_selection(12, &request)
                .is_none()
        );
    }

    #[test]
    fn native_selection_rejects_an_endpoint_after_line_reflow() {
        use oxreact_types::a11y::accesskit::{Action, ActionData, ActionRequest, TreeId};
        let pack = fixture_pack();
        let (_services, mut runner, _, tick) = test_runner(&pack, FrameDemand::default());
        let (tx, rx) = mpsc::channel();
        runner.set_accessibility_sink(move |update| tx.send(update).unwrap());
        runner.eval("const f=document.body.appendChild(document.createElement('textarea')); f.style.width='260px'; f.value='one two three four five six seven'; f.focus(); f.setSelectionRange(4,22,'backward')").unwrap();
        runner.activate_accessibility(1);
        runner.frame(tick).unwrap();
        let tree = rx.recv().unwrap().update;
        let node = tree.nodes.iter().find(|(id, _)| *id == tree.focus).unwrap();
        let request = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: TreeId::ROOT,
            target_node: node.0,
            data: Some(ActionData::SetTextSelection(
                *node.1.text_selection().unwrap(),
            )),
        };
        assert!(
            runner
                .resolve_accessibility_selection(1, &request)
                .is_some()
        );
        runner.eval("f.style.width='45px'").unwrap();
        assert!(
            runner
                .resolve_accessibility_selection(1, &request)
                .is_none()
        );
    }

    #[test]
    #[ignore = "requires an Excalidraw pack in OXREACT_A11Y_EXCALIDRAW_PACK"]
    fn measure_accessibility_on_excalidraw() {
        let path = std::env::var_os("OXREACT_A11Y_EXCALIDRAW_PACK").unwrap();
        let pack = Arc::new(open_pack(Path::new(&path)).unwrap());
        let (_services, mut runner, _, mut tick) = test_runner(&pack, FrameDemand::default());
        tick.viewport.css = Size {
            width: 1280.,
            height: 800.,
        };
        tick.viewport.scale = 1.;
        tick.viewport.device = [1280, 800];
        let (send, updates) = mpsc::channel();
        runner.set_accessibility_sink(move |update| send.send((Instant::now(), update)).unwrap());
        for _ in 0..30 {
            tick.sequence += 1;
            runner.frame(tick).unwrap();
        }
        let count = runner
            .eval("document.querySelectorAll('button').length")
            .unwrap();
        assert!(
            count.parse::<usize>().unwrap() >= 5,
            "app toolbar did not mount: {count}"
        );
        let mut sample = |runner: &mut DocumentRunner<'_>, operation: &str| {
            tick.sequence += 1;
            let start = Instant::now();
            runner.frame(tick).unwrap();
            let (published, update) = updates.try_recv().expect("changed frame should publish");
            let nodes = &update.update.nodes;
            let runs = nodes
                .iter()
                .filter(|(_, node)| node.role() == oxreact_types::a11y::accesskit::Role::TextRun)
                .count();
            let bytes = serde_json::to_vec(&update.update).unwrap().len();
            eprintln!(
                "accessibility operation={operation} frame={} frame_to_sink_us={} emitted={} emitted_runs={runs} update_json_bytes={bytes}",
                tick.sequence,
                published.duration_since(start).as_micros(),
                nodes.len()
            );
        };
        runner.activate_accessibility(1);
        sample(&mut runner, "activate");
        for seq in 0..12 {
            runner
                .eval(&format!(
                    "document.querySelector('button').setAttribute('aria-label', 'Tool {seq}')"
                ))
                .unwrap();
            sample(&mut runner, "label");
        }
        // Mount a normal field on the loaded editor page so value, selection
        // and scroll changes can be measured independently of pointer input.
        runner.eval("const field = document.body.appendChild(document.createElement('textarea')); field.focus()").unwrap();
        sample(&mut runner, "mount");
        for _ in 0..12 {
            runner.eval("field.value += 'x'").unwrap();
            sample(&mut runner, "value");
        }
        for offset in 0..12 {
            runner
                .eval(&format!("field.setSelectionRange({offset}, {offset})"))
                .unwrap();
            sample(&mut runner, "caret");
        }
        runner.eval("const scroller = document.body.appendChild(document.createElement('div')); scroller.style.cssText = 'position:fixed;top:0;left:0;width:80px;height:30px;overflow:auto'; scroller.appendChild(document.createElement('div')).style.height = '500px'").unwrap();
        sample(&mut runner, "mount-scroll");
        for step in 1..=12 {
            runner
                .eval(&format!("scroller.scrollTop = {}", step * 5))
                .unwrap();
            sample(&mut runner, "scroll");
        }
        for i in 0..12 {
            runner
                .eval(r#"document.querySelector('[data-testid="main-menu-trigger"]').click()"#)
                .unwrap();
            let open = runner
                .eval(r#"!!document.querySelector('[data-testid="image-export-button"]')"#)
                .unwrap();
            let opening = i % 2 == 0;
            assert_eq!(open, opening.to_string());
            sample(
                &mut runner,
                if opening { "menu-open" } else { "menu-close" },
            );
        }
    }

    #[test]
    fn paint_follows_frame_focus_and_native_activation_without_a_journal_edit() {
        use oxreact_types::{DocumentId, render::FrameFocus};
        let pack = fixture_pack();
        let (send, redraws) = mpsc::channel();
        let demand = FrameDemand::new(move || {
            let _ = send.send(());
        });
        let (_service, mut runner, mailbox, tick) = test_runner(&pack, demand.clone());
        runner.eval("const f = document.body.appendChild(document.createElement('iframe')); const child = f.contentDocument; child.body.appendChild(child.createElement('input')).focus()").unwrap();
        runner.frame(tick).unwrap();
        let active = mailbox.take_latest().unwrap();
        let focused = active.frame.focus.active_document;
        assert_ne!(focused, DocumentId::ROOT);
        assert!(
            active
                .frame
                .display_list
                .iter()
                .any(|item| item.document == focused)
        );
        assert!(active.frame.focus.window_active);

        demand.begin_tick();
        while redraws.try_recv().is_ok() {}
        runner.window_state(false, true).unwrap();
        assert!(redraws.try_recv().is_ok());
        runner.frame(tick).unwrap();
        let inactive = mailbox.take_latest().unwrap();
        assert_eq!(
            inactive.frame.focus,
            FrameFocus {
                active_document: focused,
                window_active: false
            }
        );
        assert_eq!(inactive.frame.damage, oxreact_paint::Damage::Full);

        runner.window_state(true, true).unwrap();
        runner.frame(tick).unwrap();
        assert_eq!(
            mailbox.take_latest().unwrap().frame.focus,
            active.frame.focus
        );
        runner.eval("f.remove()").unwrap();
        runner.frame(tick).unwrap();
        assert_eq!(
            mailbox.take_latest().unwrap().frame.focus,
            FrameFocus::default()
        );
    }

    #[test]
    fn successive_ticks_update_device_metrics_before_the_resize_handler() {
        let pack = fixture_pack();
        let (_service, mut runner, mailbox, first) = test_runner(&pack, FrameDemand::default());
        runner.frame(first).unwrap();
        let resized = crate::static_tick(Viewport {
            css: Size {
                width: 60.0,
                height: 30.0,
            },
            device: [120, 60],
            scale: 2.0,
            epoch: 2,
        });
        runner.frame(resized).unwrap();
        let frame = mailbox.take_latest().unwrap();
        assert_eq!(frame.viewport, resized.viewport);
        let Primitive::RoundedRect { color, .. } = frame.frame.display_list[0].primitive else {
            panic!("expected a canvas fill");
        };
        assert_eq!(color.rgba, [36.0 / 255.0, 104.0 / 255.0, 32.0 / 255.0, 1.0]);
    }
}
