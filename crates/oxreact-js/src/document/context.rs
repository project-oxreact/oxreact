// SPDX-License-Identifier: MIT

//! Bootstrap a packed document in a fresh context of the window isolate.

use std::{cell::RefCell, collections::BTreeMap, pin::Pin, rc::Rc, sync::Arc, time::Instant};

use oxreact_types::{
    engine::{DocumentEngine, MediaState},
    pack::ScriptKind,
    render::FramePainter,
};
use url::Url;
use v8::{Function, Global, Local, Object, PinScope};

use super::{
    DocumentError, DocumentOptions, Realm, StartupScript, function, millis, runtime_module,
    set_viewport, setup,
};
use crate::{
    bindings::{self, Bridge, FrameState, get, set, with_bridge},
    bitmap,
    bootstrap::{self, PackedDocument},
    canvas, clone_value,
    context_slots::{ContextKey, ContextSlots},
    crypto, css, data, fonts, input,
    loader::{self, RUNTIME_ENTRY, RUNTIME_JOURNAL, ScriptSources},
    native, navigation, network, observer, platform,
    task_loop::{TaskLoop, call, install_task_host},
    wasm, worker,
};

#[derive(Clone)]
pub(super) struct RelatedRealms(pub(super) Global<Object>);

pub(super) struct RealmInit<'pack, 'engine> {
    pub(super) options: DocumentOptions,
    pub(super) packed: &'pack [u8],
    pub(super) sources: ScriptSources,
    pub(super) engine: Box<dyn DocumentEngine + 'engine>,
    pub(super) painter: Box<dyn FramePainter + 'engine>,
    pub(super) clock: Rc<dyn Fn() -> Instant>,
    pub(super) initial_media: MediaState,
}

pub(super) struct DocumentIsolate<'engine> {
    pub(super) frames: Option<Box<super::frames::FrameTree<'engine>>>,
    pub(super) inspector: Option<Rc<crate::inspector::InspectorSession>>,
    v8: v8::OwnedIsolate,
    // Context bindings point into these allocations. Drop the isolate first.
    bridges: BTreeMap<ContextKey, Pin<Box<RefCell<Bridge<'engine>>>>>,
}

impl<'engine> DocumentIsolate<'engine> {
    pub(super) fn new() -> Self {
        let mut v8 = crate::crash::new_isolate(crate::isolate_params());
        crate::errors::install_isolate(&mut v8);
        Self {
            v8,
            bridges: BTreeMap::new(),
            frames: None,
            inspector: None,
        }
    }

    pub(super) fn inspect(&mut self, target: crate::inspector::InspectorTarget) {
        self.inspector = Some(crate::inspector::InspectorSession::install(
            &mut self.v8,
            target,
        ));
    }

    pub(super) fn heap_sample(&mut self) -> serde_json::Value {
        // HeapStatistics::external_memory only counts backing stores in
        // this V8. A zero adjustment reads the GC pressure total, including canvases.
        let registered = self.v8.adjust_amount_of_external_allocated_memory(0);
        let heap = self.v8.get_heap_statistics();
        let spaces: Vec<_> = (0..self.v8.number_of_heap_spaces())
            .filter_map(|index| self.v8.get_heap_space_statistics(index))
            .map(|space| {
                serde_json::json!({
                    "name": space.space_name().to_string_lossy(),
                    "usedBytes": space.space_used_size(),
                    "totalBytes": space.space_size(),
                })
            })
            .collect();
        serde_json::json!({
            "scope": "document isolate",
            "usedBytes": heap.used_heap_size(),
            "totalBytes": heap.total_heap_size(),
            "physicalBytes": heap.total_physical_size(),
            "externalBytes": heap.external_memory(),
            "registeredExternalBytes": registered,
            "spaces": spaces,
        })
    }

    pub(super) fn handle(&self) -> v8::IsolateHandle {
        self.v8.thread_safe_handle()
    }

    pub(super) fn enter<T>(
        &mut self,
        realm: &mut Realm,
        run: impl FnOnce(&mut PinScope<'_, '_>, &mut Realm) -> T,
    ) -> T {
        v8::scope!(let scope, &mut self.v8);
        let context = Local::new(scope, &realm.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        run(scope, realm)
    }

    pub(super) fn bootstrap(
        &mut self,
        init: RealmInit<'_, 'engine>,
    ) -> Result<Realm, DocumentError> {
        self.create(init, false)
    }

    pub(super) fn bootstrap_child(
        &mut self,
        init: RealmInit<'_, 'engine>,
    ) -> Result<Realm, DocumentError> {
        self.create(init, true)
    }

    fn create(
        &mut self,
        init: RealmInit<'_, 'engine>,
        child: bool,
    ) -> Result<Realm, DocumentError> {
        v8::scope!(let scope, &mut self.v8);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        if !child && let Some(inspector) = &self.inspector {
            let url = Url::parse(&init.options.url).map_err(setup)?;
            inspector.set_sources(&init.sources, &url);
            let origin = url.origin().ascii_serialization();
            inspector.frame_created(scope, &init.options.url, &origin, None, None);
        }
        if self.frames.is_some() {
            let null = v8::null(scope);
            let object = v8::Object::with_prototype_and_properties(scope, null.into(), &[], &[]);
            let tables = RelatedRealms(Global::new(scope, object));
            scope.set_context_slot(tables);
        }
        let realm = init.install(scope, child, None, |scope, bridge| {
            let key = ContextKey::current(scope).expect("installed context slots");
            let bridge = self
                .bridges
                .entry(key)
                .or_insert_with(|| Box::pin(RefCell::new(bridge)));
            // SAFETY: The allocation stays pinned until context slots are
            // cleared or the window disposes the isolate.
            unsafe { bindings::register(scope, bridge) };
        });
        let realm = realm.and_then(|realm| {
            if let Some(tree) = self.frames.as_deref() {
                // SAFETY: the boxed tree keeps this address until the window is disposed.
                unsafe { tree.install(scope, &realm) }?;
            }
            Ok(realm)
        });
        if realm.is_err() {
            crate::inspector::InspectorSession::frame_destroyed(scope, false);
            let key = ContextKey::current(scope);
            context.detach_global();
            scope.clear_context_slots();
            if let Some(key) = key {
                self.bridges.remove(&key);
            }
        }
        realm
    }

    pub(super) fn reset_caret_blink(&self, root: ContextKey, visible: bool) {
        self.bridges[&root]
            .borrow_mut()
            .painter
            .reset_caret_blink(visible);
    }

    pub(super) fn commit_window(
        &self,
        root: ContextKey,
        tick: &oxreact_types::render::FrameTick,
        focus: oxreact_types::render::FrameFocus,
        menu: Option<(ContextKey, bool, oxreact_types::Rect)>,
    ) -> Result<(oxreact_types::render::FrameId, Option<Instant>), DocumentError> {
        // Other documents (frames, child windows) are not recorded; the tap
        // is told so the file says it is partial.
        let menu_key = menu.map(|(key, ..)| key);
        let others = self
            .bridges
            .keys()
            .any(|key| *key != root && Some(*key) != menu_key);
        let mut bridge = self.bridges[&root].borrow_mut();
        let Bridge {
            engine,
            painter,
            tap,
            input,
            ..
        } = &mut *bridge;
        let (fragments, mirror) = engine.snapshot();
        let menu_bridge = menu.and_then(|(key, active, app_viewport)| {
            Some((self.bridges.get(&key)?.borrow(), active, app_viewport))
        });
        let menu = menu_bridge.as_ref().map(|(bridge, active, app_viewport)| {
            let (fragments, mirror) = bridge.engine.snapshot();
            oxreact_types::render::MenuSnapshot {
                id: bridge.painter.document_id(),
                fragments,
                mirror,
                app_viewport: *app_viewport,
                active: *active,
            }
        });
        let mut commit = |children: &[oxreact_types::render::EmbeddedDocument<'_>]| {
            if let Some(tap) = tap.as_mut() {
                tap.frame(
                    painter.document_id(),
                    tick,
                    input,
                    focus,
                    others || !children.is_empty(),
                );
            }
            painter.commit_documents(
                tick,
                fragments,
                mirror,
                oxreact_types::render::WindowDocuments { children, menu },
                focus,
            )
        };
        let id = match &self.frames {
            Some(tree) => tree.with_snapshots(commit),
            None => commit(&[]),
        }
        .map_err(DocumentError::Paint)?;
        Ok((id, painter.next_caret_blink()))
    }

    pub(super) fn memory_pressure(&mut self, level: v8::MemoryPressureLevel) {
        self.v8.memory_pressure_notification(level);
    }

    pub(super) fn retire(&mut self, mut realm: Realm) {
        let key = realm.key;
        self.enter(&mut realm, |scope, _| {
            if ContextKey::current(scope) != Some(key) {
                return;
            }
            let context = scope.get_current_context();
            if context.get_microtask_queue().is_some() {
                context.detach_global();
            }
            scope.clear_context_slots();
        });
        self.bridges.remove(&key);
        drop(realm);
        // A surviving cross-realm reference can still refer to this context.
        self.v8
            .context_disposed_notification(v8::ContextDependants::SomeDependants);
    }
}

impl<'engine> RealmInit<'_, 'engine> {
    pub(super) fn install(
        self,
        scope: &mut PinScope<'_, '_>,
        child: bool,
        blank: Option<&super::frames::FrameWindow>,
        register: impl FnOnce(&mut PinScope<'_, '_>, Bridge<'engine>),
    ) -> Result<Realm, DocumentError> {
        let RealmInit {
            options,
            packed,
            mut sources,
            engine,
            painter,
            clock,
            initial_media,
        } = self;
        let shutdown = sources.shutdown.clone();
        shutdown.check()?;
        let packed = match blank {
            Some(blank) => PackedDocument::blank(super::frames::ROOT, blank.quirks),
            None => PackedDocument::read(packed).map_err(setup)?,
        };
        let url = Url::parse(&options.url).map_err(setup)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(setup("packed document URL must be HTTP or HTTPS"));
        }
        let context = scope.get_current_context();
        let task_clock = Rc::clone(&clock);
        let origin = options.time_origin;
        let host = install_task_host(scope, move || millis(task_clock(), origin)).map_err(setup)?;
        if crate::inspector::FrameId::current(scope).is_some() {
            let enabled = v8::Boolean::new(scope, true);
            set(scope, host, "inspectorReportsExceptions", enabled.into())
                .ok_or_else(|| setup("inspector error mirror"))?;
        }
        crate::broadcast::install(scope, host, url.origin(), sources.origins.broadcast.clone())
            .ok_or_else(|| setup("broadcast bindings"))?;
        network::install(scope, host, url.clone(), &sources, true)
            .ok_or_else(|| setup("failed to install networking bindings"))?;
        canvas::install(scope, host, sources.canvas.take())
            .ok_or_else(|| setup("failed to install canvas bindings"))?;
        bitmap::install(scope, host).ok_or_else(|| setup("failed to install bitmap binding"))?;
        data::install(scope, host, &url, sources.blobs.clone())
            .ok_or_else(|| setup("failed to install blob bindings"))?;
        crypto::install(scope, host).ok_or_else(|| setup("failed to install crypto bindings"))?;
        clone_value::install(scope, host)
            .ok_or_else(|| setup("failed to install clone bindings"))?;
        fonts::install(scope, host).ok_or_else(|| setup("failed to install font bindings"))?;
        platform::install(scope, host, sources.host_requests.take(), sources.updater)
            .ok_or_else(|| setup("failed to install host services"))?;
        let dev = sources.dev;
        // Each native window owns its app bindings. A child may reuse its
        // initial about:blank global on navigation.
        if !child {
            native::install(
                scope,
                host,
                sources.native.take(),
                sources.window_context.clone(),
            )
            .ok_or_else(|| setup("failed to install native module bindings"))?;
        }
        // Detection reports through the page's console, so it turns that on.
        let forced_layout = sources.forced_layout && !child;
        let console = bindings::console_enabled(dev || forced_layout, options.test_control);
        worker::install(scope, host, &sources, console)
            .ok_or_else(|| setup("failed to install worker bindings"))?;
        if !child && let Some(context) = sources.window_context.take() {
            crate::windows::install(scope, host, context, url.origin().ascii_serialization())
                .ok_or_else(|| setup("failed to install window bindings"))?;
        }
        let tap = sources
            .journal_tap
            .take()
            .filter(|_| !child)
            .map(|sink| crate::bindings::Tap { sink, origin: None });
        loader::install(scope, url, sources);
        bindings::install(scope, host, console, forced_layout)
            .ok_or_else(|| setup("failed to install native bindings"))?;
        navigation::install(scope, host).ok_or_else(|| setup("failed to install URL bindings"))?;
        let base_changed = Function::new(scope, super::document_base_changed)
            .ok_or_else(|| setup("document base notification"))?;
        set(scope, host, "documentBaseChanged", base_changed.into())
            .ok_or_else(|| setup("document base notification"))?;
        if !child
            && oxreact_native::crash::current().is_some_and(|store| store.directory().is_some())
        {
            let changed = Function::new(scope, super::document_url_changed)
                .ok_or_else(|| setup("document URL notification"))?;
            set(scope, host, "documentURLChanged", changed.into())
                .ok_or_else(|| setup("document URL notification"))?;
        }
        input::install(scope, host).ok_or_else(|| setup("failed to install inputResult"))?;
        wasm::install(scope, host)
            .ok_or_else(|| setup("failed to install WebAssembly task tracking"))?;
        observer::install(scope, host)
            .ok_or_else(|| setup("failed to install observer bindings"))?;
        css::install(scope, host).ok_or_else(|| setup("failed to install stylesheet bindings"))?;
        if child {
            guard_child_bindings(scope, host).ok_or_else(|| setup("child document bindings"))?;
        }
        let global = context.global(scope);
        set(scope, global, "__oxreact", host.into())
            .ok_or_else(|| setup("failed to install __oxreact"))?;
        set_viewport(scope, global, options.initial_tick.viewport)?;
        if let Some(tables) = scope.context_slot::<RelatedRealms>().cloned() {
            let module = runtime_module(scope, "oxreact-runtime:///related-realms.js")?;
            let install = function(scope, module, "installRelatedRealms")?;
            let tables = Local::new(scope, tables.0);
            call(scope, install, &[tables.into()]).map_err(setup)?;
        }
        let api = runtime_module(scope, RUNTIME_ENTRY)?;
        let journal_module = runtime_module(scope, RUNTIME_JOURNAL)?;
        let journal_class = if forced_layout {
            "TracingJournal"
        } else {
            "Journal"
        };
        let constructor = function(scope, journal_module, journal_class)?;
        let sink = get(scope, host, "flush").ok_or_else(|| setup("missing journal sink"))?;
        let journal = constructor
            .new_instance(scope, &[sink])
            .ok_or_else(|| setup("could not create Journal"))?;
        let replay = function(scope, api, "bootstrapDocument")?;
        let (document, decoder) =
            bootstrap::replay_document(scope, &packed, replay, journal).map_err(setup)?;
        let document_id = painter.document_id();
        let bridge = Bridge {
            shutdown,
            engine,
            painter,
            decoder,
            dirty: false,
            overlay_dirty: false,
            staging: Default::default(),
            scroll_dirty: false,
            scroll_delivery: Vec::new(),
            tap,
            input: FrameState {
                tick: options.initial_tick,
                media: initial_media,
                scroll: Default::default(),
            },
        };
        register(scope, bridge);
        with_bridge(scope, |bridge| {
            bridge
                .engine
                .set_media_state(&bridge.input.tick.viewport, &bridge.input.media);
        });
        let dom_options = Object::new(scope);
        if let Some(blank) = blank {
            blank.set_options(scope, dom_options, &options.url)?;
        }
        let display_url = blank.map_or(options.url.as_str(), |frame| frame.url.as_str());
        let url = v8::String::new(scope, display_url).ok_or_else(|| setup("document URL"))?;
        set(scope, dom_options, "url", url.into()).ok_or_else(|| setup("document URL"))?;
        let install = function(scope, api, "installDOM")?;
        call(
            scope,
            install,
            &[global.into(), document.into(), dom_options.into()],
        )
        .map_err(setup)?;
        let install_native = function(scope, api, "installDocumentBindings")?;
        call(
            scope,
            install_native,
            &[global.into(), document.into(), host.into()],
        )
        .map_err(setup)?;
        let packed_links = css::packed_stylesheets(scope, &packed)
            .ok_or_else(|| setup("packed stylesheet links"))?;
        let install_cssom = function(scope, api, "installCSSOM")?;
        call(
            scope,
            install_cssom,
            &[document.into(), host.into(), packed_links.into()],
        )
        .map_err(setup)?;
        let install_scroll = function(scope, api, "installScroll")?;
        let scroll =
            call(scope, install_scroll, &[global.into(), document.into()]).map_err(setup)?;
        let scroll = Local::<Object>::try_from(scroll).map_err(setup)?;
        let sync_scroll = function(scope, scroll, "sync")?;
        let dispatch_scroll = function(scope, scroll, "dispatch")?;
        let install_media = function(scope, api, "installMedia")?;
        let media = call(scope, install_media, &[global.into(), host.into()]).map_err(setup)?;
        let media = Local::<Function>::try_from(media).map_err(setup)?;
        let install_observers = function(scope, api, "installObservers")?;
        let report = Function::new(scope, report_callback_error)
            .ok_or_else(|| setup("observer error reporter"))?;
        let observers = call(
            scope,
            install_observers,
            &[global.into(), host.into(), report.into()],
        )
        .map_err(setup)?;
        let observers = Local::<Object>::try_from(observers).map_err(setup)?;
        let deliver_resize = function(scope, observers, "deliverResize")?;
        let queue_intersections = function(scope, observers, "queueIntersection")?;
        let animation = function(scope, api, "dispatchAnimationEvent")?;
        let pending_records = function(scope, api, "hasPendingRecords")?;
        let install_input = function(scope, api, "installInput")?;
        let input = call(scope, install_input, &[document.into(), host.into()]).map_err(setup)?;
        let input = Local::<Function>::try_from(input).map_err(setup)?;
        let timing = function(scope, api, "installTiming")?;
        let timing = call(scope, timing, &[global.into(), host.into()]).map_err(setup)?;
        let timing = Local::<Object>::try_from(timing).map_err(setup)?;
        let tasks = TaskLoop::new(scope, timing).map_err(setup)?;
        let install_workers = function(scope, api, "installWorkers")?;
        let workers = call(
            scope,
            install_workers,
            &[global.into(), document.into(), host.into()],
        )
        .map_err(setup)?;
        let workers = Local::<Function>::try_from(workers)
            .ok()
            .map(|workers| Global::new(scope, workers));
        let install_navigation = function(scope, api, "installNavigation")?;
        let navigation = call(
            scope,
            install_navigation,
            &[global.into(), document.into(), host.into()],
        )
        .map_err(setup)?;
        let navigation = Local::<Function>::try_from(navigation)
            .ok()
            .map(|f| Global::new(scope, f));
        let install_network = function(scope, api, "installNetworking")?;
        let network = call(
            scope,
            install_network,
            &[global.into(), document.into(), host.into()],
        )
        .map_err(setup)?;
        let network = Local::<Object>::try_from(network).map_err(setup)?;
        let flush_local_storage = function(scope, network, "flushLocalStorage")?;
        let load_script = function(scope, network, "loadScript")?;
        let fetch_module = function(scope, network, "fetchModule")?;
        loader::install_dev_fetch(scope, fetch_module);
        let network = function(scope, network, "dispatch")?;
        for name in [
            "installConsole",
            "installFiles",
            "installCrypto",
            "installFormData",
            "installWasm",
            "installCSSNamespace",
        ] {
            let install = function(scope, api, name)?;
            call(scope, install, &[global.into(), host.into()]).map_err(setup)?;
        }
        let install_indexed_db = function(scope, api, "installIndexedDB")?;
        let drain_indexed_db =
            call(scope, install_indexed_db, &[global.into(), host.into()]).map_err(setup)?;
        let drain_indexed_db = Local::<Function>::try_from(drain_indexed_db).map_err(setup)?;
        let install_platform = function(scope, api, "installPlatform")?;
        let host_reply = call(
            scope,
            install_platform,
            &[global.into(), document.into(), host.into()],
        )
        .map_err(setup)?;
        let host_reply = Local::<Function>::try_from(host_reply).map_err(setup)?;
        let install_native = function(scope, api, "installNative")?;
        let native = call(scope, install_native, &[global.into(), host.into()]).map_err(setup)?;
        let native = Local::<Function>::try_from(native)
            .ok()
            .map(|native| Global::new(scope, native));
        let canvas_lost = function(scope, api, "dispatchCanvasLost")?;
        let image_resource = function(scope, api, "dispatchImageResult")?;
        let fullscreen_change = function(scope, api, "dispatchFullscreenChange")?;
        let focused_document = function(scope, api, "focusedFrameDocument")?;
        let window_state = function(scope, api, "dispatchWindowState")?;
        let updater_event = function(scope, api, "dispatchUpdaterEvent")?;
        clone_value::prepare(scope).ok_or_else(|| setup("failed to stash clone prototypes"))?;
        let install_fonts = function(scope, api, "installFonts")?;
        let font_resource = call(
            scope,
            install_fonts,
            &[global.into(), document.into(), host.into()],
        )
        .map_err(setup)?;
        let font_resource = Local::<Function>::try_from(font_resource).map_err(setup)?;
        let install_canvas = function(scope, api, "installCanvas")?;
        call(
            scope,
            install_canvas,
            &[global.into(), document.into(), host.into()],
        )
        .map_err(setup)?;
        let flush = function(scope, api, "flushDocument")?;
        let focus_fixup = function(scope, api, "runFocusFixup")?;
        let finish = function(scope, api, "finishDocumentStartup")?;
        let resize = function(scope, api, "notifyWindowResize")?;
        let scripts = packed
            .scripts()
            .filter(|(entry, _, _)| entry.kind != ScriptKind::ExternalStylesheet)
            .map(|(entry, source, base)| StartupScript {
                kind: entry.kind,
                node: entry.node_id,
                source: source.units().collect(),
                base: String::from_utf16_lossy(&base.units().collect::<Vec<_>>()),
            })
            .collect();
        Ok(Realm {
            document_id,
            key: ContextKey::current(scope).unwrap(),
            context: Global::new(scope, context),
            navigation,
            tasks,
            flush: Global::new(scope, flush),
            finish: Global::new(scope, finish),
            resize: Global::new(scope, resize),
            sync_scroll: Global::new(scope, sync_scroll),
            dispatch_scroll: Global::new(scope, dispatch_scroll),
            media: Global::new(scope, media),
            animation: Global::new(scope, animation),
            deliver_resize: Global::new(scope, deliver_resize),
            focus_fixup: Global::new(scope, focus_fixup),
            queue_intersections: Global::new(scope, queue_intersections),
            pending_records: Global::new(scope, pending_records),
            network: Global::new(scope, network),
            load_script: Global::new(scope, load_script),
            font_resource: Global::new(scope, font_resource),
            canvas_lost: Global::new(scope, canvas_lost),
            image_resource: Global::new(scope, image_resource),
            host_reply: Global::new(scope, host_reply),
            fullscreen_change: Global::new(scope, fullscreen_change),
            focused_document: Global::new(scope, focused_document),
            window_state: Global::new(scope, window_state),
            updater_event: Global::new(scope, updater_event),
            drain_indexed_db: Global::new(scope, drain_indexed_db),
            flush_local_storage: Global::new(scope, flush_local_storage),
            network_queued: Arc::default(),
            native,
            native_queued: Arc::default(),
            workers,
            worker_queued: Arc::default(),
            demand: options.frame_demand,
            media_changed: false,
            in_frame: false,
            input: Global::new(scope, input),
            viewport_changed: false,
            document: Global::new(scope, document),
            scripts,
            pending: None,
            started: false,
            document_node: packed.header.document_node_id,
            origin,
            clock,
            test_control: options.test_control,
        })
    }
}

// A saved DOM method can still call its original host after the frame is
// removed. Check the callee's context before touching any retired Rust state.
fn guard_child_bindings(scope: &mut PinScope<'_, '_>, host: Local<Object>) -> Option<()> {
    let keys = host.get_own_property_names(scope, Default::default())?;
    for index in 0..keys.length() {
        let key = keys.get_index(scope, index)?;
        let value = host.get(scope, key)?;
        if value.is_function() {
            let generation =
                v8::BigInt::new_from_u64(scope, ContextKey::current(scope)?.generation());
            let layout = matches!(
                key.to_rust_string_lossy(scope).as_str(),
                "query" | "queryNumber" | "matchMedia" | "scrollOffset" | "dragImage"
            );
            let layout = v8::Boolean::new(scope, layout);
            let data =
                v8::Array::new_with_elements(scope, &[value, generation.into(), layout.into()]);
            let guarded = Function::builder(call_child_binding)
                .data(data.into())
                .build(scope)?;
            host.set(scope, key, guarded.into())?;
        }
    }
    Some(())
}

fn call_child_binding(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let data = Local::<v8::Array>::try_from(args.data()).unwrap();
    let generation = data
        .get_index(scope, 1)
        .and_then(|v| Local::<v8::BigInt>::try_from(v).ok())
        .map(|v| v.u64_value().0);
    if ContextKey::current(scope).map(ContextKey::generation) != generation
        || scope.get_current_context().get_microtask_queue().is_none()
        || super::frames::retired(scope)
    {
        bindings::throw(scope, "document has been removed", false);
        return;
    }
    if data.get_index(scope, 2).unwrap().is_true()
        && let Err(error) = super::frame_viewport::sync(scope)
    {
        bindings::throw(scope, &error.to_string(), false);
        return;
    }
    let binding = Local::<Function>::try_from(data.get_index(scope, 0).unwrap()).unwrap();
    let values: Vec<_> = (0..args.length()).map(|i| args.get(i)).collect();
    if let Some(value) = binding.call(scope, args.this().into(), &values) {
        result.set(value);
    }
}

/// Web IDL reports a callback exception at the callback's global object.
fn report_callback_error(
    scope: &mut PinScope,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let Ok(callback) = Local::<Function>::try_from(args.get(0)) else {
        return;
    };
    let Some(context) = callback.get_creation_context(scope) else {
        return;
    };
    let error = Local::new(scope, args.get(1));
    let scope = &mut v8::ContextScope::new(scope, context);
    if !super::frames::retired(scope) {
        super::report(scope, error, None);
    }
}

#[cfg(test)]
#[path = "stress_tests.rs"]
mod stress_tests;
