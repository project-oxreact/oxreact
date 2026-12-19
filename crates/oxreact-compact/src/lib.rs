// SPDX-License-Identifier: MIT
//! Experimental QuickJS-ng runtime for packed Oxreact documents.
//!
//! Each window has its own VM. Its frames share a job queue. All calls,
//! including teardown, belong on the creating thread. A checkpoint drains JS
//! jobs, never waits for future work, and runs between host callbacks.

// App-specific executables call the same desktop host as the stock binary.
#[cfg(feature = "app-runtime")]
extern crate self as oxreact_compact;
#[cfg(feature = "app-runtime")]
mod desktop;
#[cfg(feature = "app-runtime")]
pub mod native_runtime;

pub mod bridge;
pub mod bytecode;
pub mod contract;
mod decimal;
mod frames;
mod modules;
mod prepared;
mod startup;
mod workers;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use oxreact_assets::Pack;
use oxreact_types::{DocumentId, native::NativeDispatcher};
use rquickjs::{
    CatchResultExt, Coerced, Context, Ctx, Function, Object, Persistent, Result as JsResult,
    Runtime, Value, context::EvalOptions,
};

use bridge::Bridge;
use bytecode::Bytecode;
use contract::{Rejections, Stop};
use modules::{PackLoader, PackResolver};
use oxreact_types::realm::{Jobs, ScriptErrorRealm};
pub use prepared::PreparedPack;
use startup::Startup;

/// Thread-confined packed application. Roots must be dropped before the
/// context. The VM's rejection tracker holds only a weak reference back.
pub struct CompactDocument {
    hooks: Persistent<Object<'static>>,
    startup: RefCell<Startup>,
    rejections: Rejections,
    stop: Stop,
    deadline: Rc<Cell<Instant>>,
    frames: Rc<frames::Frames>,
    mouse: Cell<Option<frames::Mouse>>,
    cursor: Cell<usize>,
    context: Context,
    bridge: Bridge,
}

impl std::fmt::Debug for CompactDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompactDocument")
            .field("bridge", &self.bridge)
            .finish_non_exhaustive()
    }
}

fn viewport(ctx: &Ctx<'_>, width: u32, height: u32, scale: f64) -> JsResult<()> {
    let global = ctx.globals();
    global.set("innerWidth", width)?;
    global.set("innerHeight", height)?;
    global.set("devicePixelRatio", scale)
}

fn hook<'js>(hooks: &Object<'js>, name: &str) -> JsResult<Function<'js>> {
    hooks.get(name)
}

fn drain(ctx: &Ctx<'_>) -> JsResult<()> {
    ctx.drain_jobs().map_err(|err| match err.into_value(ctx) {
        Ok(value) => ctx.throw(value),
        Err(error) => error,
    })
}

fn display(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl CompactDocument {
    /// Validate the pack, install the realm, then run the initial script turn.
    /// A pending top-level await resumes through pump or frame.
    pub fn open(pack: Arc<Pack>, width: u32, height: u32, scale: f64) -> Result<Self, String> {
        Self::open_with_native(pack, width, height, scale, None)
    }

    /// The caller owns the lifetime of the already-started native dispatcher.
    pub fn open_with_native(
        pack: Arc<Pack>,
        width: u32,
        height: u32,
        scale: f64,
        dispatcher: Option<Arc<dyn NativeDispatcher>>,
    ) -> Result<Self, String> {
        Self::open_configured(pack, width, height, scale, dispatcher, |_| Ok(()))
    }

    /// Connect rendering services before any realm code can request readback.
    pub fn open_configured(
        pack: Arc<Pack>,
        width: u32,
        height: u32,
        scale: f64,
        dispatcher: Option<Arc<dyn NativeDispatcher>>,
        configure: impl FnOnce(&Bridge) -> Result<(), String>,
    ) -> Result<Self, String> {
        Self::open_prepared(
            PreparedPack::try_from(pack)?,
            width,
            height,
            scale,
            dispatcher,
            |bridge, _| configure(bridge),
        )
    }

    /// Consume a verified pack. Host setup receives that same pack before
    /// any application code runs on the document thread.
    pub fn open_prepared(
        prepared: PreparedPack,
        width: u32,
        height: u32,
        scale: f64,
        dispatcher: Option<Arc<dyn NativeDispatcher>>,
        configure: impl FnOnce(&Bridge, &Pack) -> Result<(), String>,
    ) -> Result<Self, String> {
        let (pack, bytecode) = prepared.into_parts();
        let host = startup::phase("compact-host");
        let bridge = Bridge::new(pack.clone(), width, height, scale)?;
        let origin = bridge.time_origin();
        if let Some(dispatcher) = dispatcher {
            bridge.set_native(dispatcher);
        }
        configure(&bridge, &pack)?;
        drop(host);
        let realm = startup::phase("compact-realm");
        let mut loader = PackLoader {
            pack: pack.clone(),
            bytecode,
        };
        let runtime = Runtime::new().map_err(display)?;
        runtime.set_loader(
            PackResolver(pack.clone()),
            PackLoader {
                pack: pack.clone(),
                bytecode: loader.bytecode.clone(),
            },
        );
        let deadline = Rc::new(Cell::new(Instant::now() + Duration::from_secs(30)));
        let watchdog = deadline.clone();
        let stop = Stop::default();
        stop.install(&runtime, move || Instant::now() >= watchdog.get());
        let rejections = Rejections::install(&runtime);
        let context = Context::full(&runtime).map_err(display)?;
        let frames = frames::Frames::new(&context, pack, loader.bytecode.clone(), origin)
            .map_err(display)?;
        let (hooks, startup) = context.with(|ctx| {
            let boot = || -> JsResult<_> {
                frames.install(&ctx, &bridge, true, false)?;
                drop(realm);
                startup::bootstrap(&ctx, &mut loader)
            };
            boot()
                .catch(&ctx)
                .map_err(|err| format!("compact DOM bootstrap: {err}"))
        })?;
        let document = Self {
            hooks,
            startup: RefCell::new(startup),
            rejections,
            stop,
            deadline,
            frames,
            mouse: Cell::default(),
            cursor: Cell::new(0),
            context,
            bridge,
        };
        // Includes the first script checkpoint, tasks, reactions and any
        // synchronous host calls they make. A pending TLA may outlive it.
        let _turn = startup::phase("compact-initial-turn");
        document.pump()?;
        Ok(document)
    }

    /// A thread-safe interrupt for the window and all its related frames.
    pub fn interrupt(&self) -> Stop {
        self.stop.clone()
    }

    pub fn bridge(&self) -> &Bridge {
        &self.bridge
    }

    fn enter<T>(
        &self,
        label: &str,
        run: impl for<'js> FnOnce(&Ctx<'js>, &Object<'js>) -> JsResult<T>,
    ) -> Result<T, String> {
        self.deadline.set(Instant::now() + Duration::from_secs(30));
        self.context.with(|ctx| {
            self.hooks
                .clone()
                .restore(&ctx)
                .and_then(|hooks| run(&ctx, &hooks))
                .catch(&ctx)
                .map_err(|err| format!("compact {label}: {err}"))
        })
    }

    fn checkpoint<'js>(&self, ctx: &Ctx<'js>, hooks: &Object<'js>) -> JsResult<()> {
        drain(ctx)?;
        if !self.startup.borrow().complete {
            hook(hooks, "enter")?.call::<_, ()>(())?;
            self.startup.borrow_mut().advance(ctx, hooks)?;
        }
        if self.rejections.ready() {
            let frames = self.frames.clone();
            let root = hooks.clone();
            let mut realm = contract::Realm::new(
                ctx.clone(),
                self.stop.clone(),
                self.rejections.clone(),
                ScriptErrorRealm::Window,
            )
            .with_sink(self.bridge.error_sink())
            .with_frames(Box::new(move |origin| {
                if origin.as_raw() == root.ctx().as_raw() {
                    return hook(&root, "rejection").ok();
                }
                frames.ids().into_iter().find_map(|id| {
                    let child = frames.hooks(root.ctx(), id).ok()??;
                    if child.ctx().as_raw() == origin.as_raw() {
                        hook(&child, "rejection").ok()
                    } else {
                        None
                    }
                })
            }));
            for _ in 0..oxreact_types::realm::CHECKPOINT_ROUNDS {
                if !realm.notify_rejections() {
                    break;
                }
                drain(ctx)?;
            }
        }
        Ok(())
    }

    /// Evaluate a classic script and stringify its completion value before
    /// returning to the host. Posted tasks remain separate event-loop turns.
    pub fn eval(&self, code: &str) -> Result<String, String> {
        self.eval_in(DocumentId::ROOT, code)
    }

    /// Evaluate in the addressed generation only. A stale or opaque target
    /// must never fall through to the top-level document.
    pub fn eval_in(&self, id: DocumentId, code: &str) -> Result<String, String> {
        self.enter("eval", |ctx, hooks| {
            let owner = self.realm(ctx, hooks, id)?.ok_or_else(|| {
                rquickjs::Exception::throw_type(ctx, "frame is no longer accessible")
            })?;
            hook(&owner, "enter")?.call::<_, ()>(())?;
            let mut options = EvalOptions::default();
            options.strict = false;
            options.filename = Some(modules::DOCUMENT.to_owned());
            let result: Coerced<String> = owner.ctx().eval_with_options(code, options)?;
            self.checkpoint(ctx, hooks)?;
            self.flush_all(ctx, hooks)?;
            Ok(result.0)
        })
    }

    /// The compositor may leave fullscreen independently of the page.
    pub fn fullscreen_changed(&self, active: bool) -> Result<(), String> {
        self.enter("fullscreen", |ctx, hooks| {
            hook(hooks, "enter")?.call::<_, ()>(())?;
            hook(hooks, "fullscreen")?.call::<_, ()>((active,))?;
            self.checkpoint(ctx, hooks)?;
            self.flush_all(ctx, hooks)
        })
    }

    pub fn resize(&self, width: u32, height: u32, scale: f64) -> Result<(), String> {
        self.bridge.resize(width, height, scale)?;
        self.enter("resize", |ctx, hooks| {
            viewport(ctx, width, height, scale)?;
            hook(hooks, "resize")?.call::<_, ()>(())?;
            self.checkpoint(ctx, hooks)
        })?;
        self.pump()
    }

    /// Bounded task slice. A continuously reposting app must yield to input.
    pub fn pump(&self) -> Result<(), String> {
        self.turn(false)
    }

    /// Run the frame's snapshot of animation callbacks, then layout delivery.
    pub fn frame(&self) -> Result<(), String> {
        self.turn(true)
    }

    fn realm<'js>(
        &self,
        ctx: &Ctx<'js>,
        root: &Object<'js>,
        id: DocumentId,
    ) -> JsResult<Option<Object<'js>>> {
        if id == DocumentId::ROOT {
            Ok(Some(root.clone()))
        } else {
            self.frames.hooks(ctx, id)
        }
    }

    fn realms<'js>(
        &self,
        ctx: &Ctx<'js>,
        root: &Object<'js>,
    ) -> JsResult<Vec<(DocumentId, Object<'js>)>> {
        let mut realms = vec![(DocumentId::ROOT, root.clone())];
        for id in self.frames.ids() {
            if let Some(child) = self.frames.hooks(ctx, id)? {
                realms.push((id, child));
            }
        }
        Ok(realms)
    }

    fn flush_all<'js>(&self, ctx: &Ctx<'js>, root: &Object<'js>) -> JsResult<()> {
        for (_, owner) in self.realms(ctx, root)? {
            hook(&owner, "flush")?.call::<_, ()>(())?;
        }
        Ok(())
    }

    fn turn(&self, frame: bool) -> Result<(), String> {
        self.enter("turn", |ctx, hooks| {
            self.checkpoint(ctx, hooks)?;
            let start = Instant::now();
            for _ in 0..128 {
                let mut worked = false;
                let realms = self.realms(ctx, hooks)?;
                for offset in 0..realms.len() {
                    let index = (self.cursor.get() + offset) % realms.len();
                    let (id, owner) = &realms[index];
                    hook(owner, "enter")?.call::<_, ()>(())?;
                    let result = hook(owner, "task")?.call::<_, Value>(())?;
                    if result.as_bool() == Some(false) {
                        continue;
                    }
                    self.cursor.set(index + 1);
                    worked = true;
                    self.checkpoint(ctx, hooks)?;
                    // A transaction can be extended by a request's promise jobs.
                    if let Some(after) = result.into_function()
                        && self.realm(ctx, hooks, *id)?.is_some()
                    {
                        hook(owner, "enter")?.call::<_, ()>(())?;
                        after.call::<_, ()>(())?;
                        self.checkpoint(ctx, hooks)?;
                    }
                    break;
                }
                if !worked || start.elapsed() >= Duration::from_millis(8) {
                    break;
                }
            }
            if frame {
                // One vsync timestamp for the whole window. In-process
                // hosts without a compositor use the turn's start time.
                let tick = self.bridge.tick();
                let time = self.frames.timestamp(if tick.sequence == 0 {
                    start
                } else {
                    tick.vsync
                });
                let animations = self.realms(ctx, hooks)?;
                for (_, owner) in &animations {
                    hook(owner, "beginFrame")?.call::<_, ()>(())?;
                }
                for (id, _) in animations {
                    while let Some(owner) = self.realm(ctx, hooks, id)? {
                        hook(&owner, "enter")?.call::<_, ()>(())?;
                        if !hook(&owner, "animation")?.call::<_, bool>((time,))? {
                            break;
                        }
                        self.checkpoint(ctx, hooks)?;
                    }
                }
            }
            self.flush_all(ctx, hooks)?;
            for (id, _) in self.realms(ctx, hooks)? {
                let Some(owner) = self.realm(ctx, hooks, id)? else {
                    continue;
                };
                hook(&owner, "enter")?.call::<_, ()>(())?;
                if self.frames.take_resize(id) {
                    hook(&owner, "resize")?.call::<_, ()>((self.bridge.tick().viewport.scale,))?;
                    self.checkpoint(ctx, hooks)?;
                    if self.realm(ctx, hooks, id)?.is_none() {
                        continue;
                    }
                }
                hook(&owner, "deliver")?.call::<_, ()>(())?;
                self.checkpoint(ctx, hooks)?;
            }
            if frame {
                for (id, _) in self.realms(ctx, hooks)? {
                    let Some(owner) = self.realm(ctx, hooks, id)? else {
                        continue;
                    };
                    hook(&owner, "beginIdle")?.call::<_, ()>(())?;
                    while self.realm(ctx, hooks, id)?.is_some() {
                        hook(&owner, "enter")?.call::<_, ()>(())?;
                        if !hook(&owner, "idle")?.call::<_, bool>(())? {
                            break;
                        }
                        self.checkpoint(ctx, hooks)?;
                    }
                }
            }
            self.flush_all(ctx, hooks)
        })
    }

    pub fn next_wake(&self) -> Option<Duration> {
        if self.bridge.pending_work() || self.rejections.ready() {
            return Some(Duration::ZERO);
        }
        match self.enter("next wake", |ctx, hooks| {
            let mut wait = None;
            for (_, owner) in self.realms(ctx, hooks)? {
                if let Some(ms) = hook(&owner, "wake")?.call::<_, Option<f64>>(())?
                    && let Ok(duration) = Duration::try_from_secs_f64(ms / 1000.)
                {
                    wait = Some(wait.map_or(duration, |d: Duration| d.min(duration)));
                }
            }
            Ok(wait)
        }) {
            Ok(wait) => wait,
            Err(err) => {
                eprintln!("{err}");
                None
            }
        }
    }

    /// Deliver close events and flush once, without servicing another timer.
    /// Dropping without shutdown still releases all roots and the VM.
    pub fn shutdown(self) -> Result<(), String> {
        self.enter("shutdown", |ctx, hooks| {
            for (id, _) in self.realms(ctx, hooks)?.into_iter().rev() {
                if let Some(owner) = self.realm(ctx, hooks, id)? {
                    hook(&owner, "enter")?.call::<_, ()>(())?;
                    hook(&owner, "shutdown")?.call::<_, ()>(())?;
                }
            }
            drain(ctx)?;
            self.flush_all(ctx, hooks)
        })
    }
}

#[cfg(test)]
mod tests;
