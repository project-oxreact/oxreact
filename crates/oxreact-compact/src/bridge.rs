// SPDX-License-Identifier: MIT
//! Document-thread host bindings for the experimental compact runtime.
//! JS functions capture a clone of the bridge. The bridge never roots JS handles.
//! The engine borrows its pack for exactly the lifetime of the owning cell.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, mpsc::Receiver},
    time::Instant,
};

use oxreact_assets::Pack;
use oxreact_journal::BatchDecoder;
use oxreact_layout::StaticDocument;
use oxreact_types::{
    DocumentId, NodeId, Point, Size,
    a11y::{A11yNodeIds, AccessibleDocument},
    engine::{DocumentEngine, EngineError, FrameInput, MediaState, PointerMedia},
    fragment::{FragmentTree, MirrorRead},
    native::NativeDispatcher,
    pack::{MANIFEST_PATH, is_valid_pack_path},
    render::{FrameTick, ResourceMessage, ResourceSender, Viewport, resource_channel},
};
use rquickjs::{Ctx, Exception, Function, Object, Result as JsResult, TypedArray, Value};
use serde_json::{Value as Json, json};
use url::Url;

mod accessibility;
pub mod canvas;
mod delivery;
mod embedding;
mod idb;
mod journal;
// The template parser uses only the native seam and serde_json. Share its
// validation and tests without linking the V8 runtime into a compact app.
#[path = "../../oxreact-js/src/menu.rs"]
mod menu;
#[cfg(all(feature = "uiir", feature = "developer-tools"))]
mod planned;
mod platform;
mod query;
pub use platform::{Platform, Reply};
mod services;
#[cfg(feature = "app-runtime")]
pub(crate) use services::crash_directory;

self_cell::self_cell! {
    struct Engine {
        owner: Arc<Pack>,
        #[not_covariant]
        dependent: StaticDocument,
    }
}

struct State {
    engine: Option<Engine>,
    frame: embedding::Frame,
    decoder: BatchDecoder,
    #[cfg(all(feature = "uiir", feature = "developer-tools"))]
    uiir_report: Option<planned::Report>,
    staging: journal::Staging,
    canvas: Option<canvas::Capture>,
    input: FrameInput<'static>,
    resources: Option<ResourceSender>,
    receiver: Option<Receiver<ResourceMessage>>,
    ids: Rc<RefCell<A11yNodeIds>>,
    offsets: BTreeMap<NodeId, Point>,
    manifest: Json,
    url: Url,
    signal: services::Signal,
    blobs: services::Blobs,
    network: Option<services::Net>,
    blob_urls: std::collections::BTreeSet<String>,
    storage: services::Storage,
    storage_root: Option<std::path::PathBuf>,
    platform: Option<platform::Backend>,
    native: Option<Arc<dyn NativeDispatcher>>,
}

/// Cloneable, confined to the thread that owns the JS realm.
#[derive(Clone)]
pub struct Bridge(Rc<RefCell<State>>);

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge")
            .field("tick", &self.tick())
            .finish_non_exhaustive()
    }
}

fn viewport(width: u32, height: u32, scale: f64, epoch: u64) -> Result<Viewport, String> {
    if width == 0
        || height == 0
        || !scale.is_finite()
        || scale <= 0.0
        || f64::from(width.max(height)) * scale > f64::from(u32::MAX)
    {
        return Err("invalid compact viewport".into());
    }
    Ok(Viewport {
        css: Size {
            width: width as f32,
            height: height as f32,
        },
        device: [width, height].map(|v| (f64::from(v) * scale).round().max(1.) as u32),
        scale,
        epoch,
    })
}

impl Bridge {
    pub fn new(pack: Arc<Pack>, width: u32, height: u32, scale: f64) -> Result<Self, String> {
        let viewport = viewport(width, height, scale, 1)?;
        let initial = pack.document().map_err(message)?;
        let mut decoder = BatchDecoder::new(initial.id).map_err(message)?;
        // StaticDocument replays these records once. Seed the live decoder with
        // exactly the same node generations before accepting incremental batches.
        for bytes in initial.batches() {
            decoder.validate(bytes).map_err(message)?.commit();
        }
        // Only live DOM flushes count toward probation. The plan binds the
        // decoder's existing startup atoms lazily on the first such flush.
        #[cfg(all(feature = "uiir", feature = "developer-tools"))]
        let uiir_report = planned::install(&mut decoder)?;
        let manifest = pack
            .read_entry(MANIFEST_PATH)
            .map_err(message)?
            .map(|asset| serde_json::from_slice::<Json>(&asset.bytes))
            .transpose()
            .map_err(message)?;
        let path = match &manifest {
            Some(m) => m["entry_html"]
                .as_str()
                .filter(|s| is_valid_pack_path(s))
                .ok_or("invalid manifest entry_html")?,
            None => "/index.html",
        };
        let mut url = Url::parse("http://oxreact.invalid/").map_err(message)?;
        if path != "/index.html" {
            url.path_segments_mut()
                .map_err(|_| "invalid origin")?
                .clear()
                .extend(path[1..].split('/'));
        }
        let (resources, receiver) = resource_channel();
        let media = MediaState {
            primary_pointer: PointerMedia::Fine,
            any_fine_pointer: true,
            primary_hover: true,
            any_hover: true,
            ..Default::default()
        };
        let signal = services::Signal::new();
        let blobs = services::Blobs::default();
        let engine = Engine::try_new(pack, |pack| {
            let engine =
                StaticDocument::from_pack(pack, url.clone(), resources.clone()).map_err(message)?;
            Ok::<_, String>(embedding::configure(
                engine, &signal, &blobs, &viewport, &media,
            ))
        })?;
        let now = Instant::now();
        let tick = FrameTick {
            sequence: 0,
            vsync: now,
            present_at: now,
            commit_deadline: now,
            viewport,
        };
        Ok(Self(Rc::new(RefCell::new(State {
            engine: Some(engine),
            frame: embedding::Frame::root(now),
            decoder,
            #[cfg(all(feature = "uiir", feature = "developer-tools"))]
            uiir_report,
            canvas: None,
            staging: Default::default(),
            input: FrameInput {
                tick,
                media,
                scroll: Default::default(),
            },
            resources: Some(resources),
            receiver: Some(receiver),
            ids: Default::default(),
            offsets: Default::default(),
            manifest: manifest.unwrap_or_default(),
            url,
            signal,
            blobs,
            network: None,
            blob_urls: Default::default(),
            storage: Default::default(),
            storage_root: None,
            platform: None,
            native: None,
        }))))
    }

    // The main realm and every observer use one monotonic origin.
    // Frame ticks can advance independently while a document loads.
    pub(crate) fn time_origin(&self) -> Instant {
        self.0.borrow().frame.time_origin
    }

    pub fn tick(&self) -> FrameTick {
        self.0.borrow().input.tick
    }

    /// Configure the headless test document before its first script. Child
    /// frames and subsequent resizes inherit the same media state.
    #[cfg(feature = "developer-tools")]
    pub fn set_initial_scrollbar_theme(&self, theme: oxreact_types::engine::ScrollbarTheme) {
        let mut state = self.0.borrow_mut();
        let State { engine, input, .. } = &mut *state;
        input.media.scrollbars.theme = theme;
        if let Some(engine) = engine {
            engine.with_dependent_mut(|_, engine| {
                engine.set_media_state(&input.tick.viewport, &input.media)
            });
        }
    }

    pub fn set_tick(&self, tick: FrameTick) {
        let mut state = self.0.borrow_mut();
        let input = &mut state.input;
        if tick.viewport != input.tick.viewport {
            let media = input.media;
            if let Some(engine) = &mut state.engine {
                engine
                    .with_dependent_mut(|_, engine| engine.set_media_state(&tick.viewport, &media));
            }
        }
        state.input.tick = tick;
    }
    pub fn resize(&self, width: u32, height: u32, scale: f64) -> Result<(), String> {
        let mut tick = self.tick();
        tick.viewport = viewport(width, height, scale, tick.viewport.epoch.saturating_add(1))?;
        self.set_tick(tick);
        Ok(())
    }
    pub fn resources(&self) -> ResourceSender {
        self.0.borrow().resources.clone().expect("live document")
    }
    pub fn take_receiver(&self) -> Option<Receiver<ResourceMessage>> {
        self.0.borrow_mut().receiver.take()
    }
    pub fn take_resources(&self) -> Option<Receiver<ResourceMessage>> {
        self.take_receiver()
    }

    /// Use an isolated application storage directory. Set before install.
    pub fn set_storage_root(&self, root: std::path::PathBuf) {
        self.0.borrow_mut().storage_root = Some(root);
    }

    /// Configure an already-started, app-scoped dispatcher before install.
    pub fn set_native(&self, dispatcher: Arc<dyn NativeDispatcher>) {
        self.0.borrow_mut().native = Some(dispatcher);
    }
    fn engine<R>(
        &self,
        f: impl FnOnce(&mut StaticDocument<'_>, &FrameInput<'_>) -> Result<R, EngineError>,
    ) -> Result<R, EngineError> {
        let mut state = self.0.borrow_mut();
        let State { engine, input, .. } = &mut *state;
        let engine = engine
            .as_mut()
            .ok_or(EngineError::Unsupported("document has been removed"))?;
        engine.with_dependent_mut(|_, engine| f(engine, input))
    }

    fn js_engine<R>(
        &self,
        ctx: &Ctx<'_>,
        f: impl FnOnce(&mut StaticDocument<'_>) -> R,
    ) -> JsResult<R> {
        self.engine(|engine, _| Ok(f(engine)))
            .map_err(|e| engine_error(ctx, e))
    }

    /// Read the last layout of a live document. Do not re-enter JS inside the callback.
    pub fn with_snapshot<R>(&self, f: impl FnOnce(&FragmentTree, &dyn MirrorRead) -> R) -> R {
        let state = self.0.borrow();
        let engine = state.engine.as_ref().expect("live document");
        engine.with_dependent(|_, engine| {
            let (tree, mirror) = engine.snapshot();
            f(tree, mirror)
        })
    }

    fn hits(&self, point: Point) -> Result<Vec<NodeId>, String> {
        self.layout_local()?;
        let id = self.document_id();
        let scale = self.tick().viewport.scale;
        self.with_snapshot(|tree, mirror| {
            let (hits, properties) =
                oxreact_paint::build_hit_test_for_document(id, tree, mirror, scale)
                    .map_err(message)?;
            Ok(oxreact_paint::hit_test_tree_all(&hits, &properties, point))
        })
    }
    pub fn hit_test(&self, point: Point) -> Result<Option<NodeId>, String> {
        Ok(self.hits(point)?.into_iter().next())
    }
    pub(crate) fn worker_observer(&self) -> crate::workers::ErrorObserver {
        let native = self.0.borrow().native.clone();
        Arc::new(move |report| {
            if let Some(dispatcher) = &native {
                dispatcher.script_error(report);
            }
        })
    }

    pub(crate) fn error_sink(&self) -> crate::contract::ErrorSink {
        let native = self.0.borrow().native.clone();
        Rc::new(move |report| {
            if let Some(dispatcher) = &native {
                dispatcher.script_error(report);
            }
            if !report.default_prevented {
                eprintln!(
                    "{}:{}:{}: {}",
                    report.filename, report.line, report.column, report.message
                );
            }
        })
    }

    pub fn install<'js>(&self, ctx: &Ctx<'js>) -> JsResult<()> {
        if !self.is_live() {
            return Err(js_error(ctx, "document has been removed"));
        }
        let host = Object::new(ctx.clone())?;
        crate::contract::install_error_reporting(
            ctx,
            &host,
            oxreact_types::realm::ScriptErrorRealm::Window,
            self.error_sink(),
        )?;
        host.set("os", std::env::consts::OS)?;
        host.set("arch", std::env::consts::ARCH)?;
        host.set(
            "logError",
            Function::new(ctx.clone(), |s: String| eprintln!("JavaScript error: {s}"))?,
        )?;
        host.set(
            "microtaskCheckpoint",
            Function::new(ctx.clone(), |ctx: Ctx<'js>| crate::drain(&ctx))?,
        )?;
        ctx.eval::<(), _>(include_str!("bridge/regexp.js"))?;
        journal::install(self, ctx, &host)?;
        canvas::install(self, ctx, &host)?;
        query::install(self, ctx, &host)?;
        delivery::install(self, ctx, &host)?;
        services::install(self, ctx, &host)?;
        platform::install(self, ctx, &host)?;
        idb::install(self, ctx, &host)?;
        embedding::install(self, ctx, &host)?;
        ctx.globals().set("__oxreact", host)
    }
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn js_error(ctx: &Ctx<'_>, error: impl std::fmt::Display) -> rquickjs::Error {
    Exception::throw_type(ctx, &message(error))
}
fn engine_error(ctx: &Ctx<'_>, error: EngineError) -> rquickjs::Error {
    if matches!(error, EngineError::InvalidSelector) {
        Exception::throw_syntax(ctx, &message(error))
    } else {
        js_error(ctx, error)
    }
}
fn value<'js>(ctx: &Ctx<'js>, data: Json) -> JsResult<Value<'js>> {
    ctx.json_parse(data.to_string())
}
fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

// rquickjs 0.15 requires unsafe for borrowed backing storage. Use integer
// indexed access to an actual typed array and finish copying before borrowing
// any engine state. as_raw gives the real length even if JS shadows .length.
fn copy_bytes(view: &TypedArray<'_, u8>) -> JsResult<Vec<u8>> {
    let len = view
        .as_raw()
        .ok_or_else(|| js_error(view.ctx(), "detached buffer"))?
        .len();
    (0..len).map(|i| view.as_object().get(i as u32)).collect()
}

#[cfg(test)]
mod tests;
