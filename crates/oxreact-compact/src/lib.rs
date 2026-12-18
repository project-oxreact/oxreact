// SPDX-License-Identifier: MIT
//! Experimental QuickJS-ng runtime for packed Oxreact documents.
//!
//! Each document has its own VM, module registry and event queue. All calls,
//! including teardown, belong on the creating thread. A checkpoint drains JS
//! jobs, never waits for future work, and runs between host callbacks.

pub mod bridge;
pub mod bytecode;
mod decimal;
mod modules;
mod startup;
mod workers;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use oxreact_assets::Pack;
use oxreact_types::native::NativeDispatcher;
use rquickjs::{
    CatchResultExt, Coerced, Context, Ctx, Function, Object, Persistent, Result as JsResult,
    Runtime, Value, context::EvalOptions,
};

use bridge::Bridge;
use bytecode::Bytecode;
use modules::{PackLoader, PackResolver};
use startup::Startup;

type Root = Persistent<Value<'static>>;
type Rejections = Rc<RefCell<Vec<(Root, Root, bool)>>>;

/// Thread-confined packed application. Roots must be dropped before the
/// context. The VM's rejection tracker holds only a weak reference back.
pub struct CompactDocument {
    hooks: Persistent<Object<'static>>,
    startup: RefCell<Startup>,
    rejections: Rejections,
    deadline: Rc<Cell<Instant>>,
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
        let origin = Instant::now();
        let bytecode = Bytecode::from_pack(&pack)?;
        let bridge = Bridge::new(pack.clone(), width, height, scale)?;
        if let Some(dispatcher) = dispatcher {
            bridge.set_native(dispatcher);
        }
        configure(&bridge)?;
        let mut loader = PackLoader {
            pack: pack.clone(),
            bytecode,
        };
        let runtime = Runtime::new().map_err(display)?;
        runtime.set_loader(
            PackResolver,
            PackLoader {
                pack: pack.clone(),
                bytecode: loader.bytecode.clone(),
            },
        );
        let deadline = Rc::new(Cell::new(Instant::now() + Duration::from_secs(30)));
        let stop = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= stop.get())));
        let rejections = Rejections::default();
        let weak = Rc::downgrade(&rejections);
        runtime.set_host_promise_rejection_tracker(Some(Box::new(
            move |ctx, promise, reason, handled| {
                if let Some(queue) = weak.upgrade() {
                    let promise = Persistent::save(&ctx, promise);
                    let mut events = queue.borrow_mut();
                    if handled && let Some(i) = events.iter().position(|(p, _, _)| *p == promise) {
                        events.remove(i);
                    } else {
                        events.push((promise, Persistent::save(&ctx, reason), handled));
                    }
                }
            },
        )));
        let context = Context::full(&runtime).map_err(display)?;
        let (hooks, startup) = context.with(|ctx| {
            let mut boot = || -> JsResult<_> {
                bridge.install(&ctx)?;
                viewport(&ctx, width, height, scale)?;
                let host: Object = ctx.globals().get("__oxreact")?;
                host.set(
                    "now",
                    Function::new(ctx.clone(), move || origin.elapsed().as_secs_f64() * 1000.0)?,
                )?;
                host.set(
                    "consoleWrite",
                    Function::new(ctx.clone(), |level: String, text: String| {
                        eprintln!("[{level}] {text}");
                    })?,
                )?;
                host.set(
                    "runClassicScript",
                    Function::new(ctx.clone(), modules::classic)?,
                )?;
                host.set(
                    "runFrameModule",
                    Function::new(ctx.clone(), modules::frame_module)?,
                )?;
                decimal::install(&ctx, &host)?;
                workers::install(&ctx, &host, pack.clone(), loader.bytecode.clone())?;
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
            deadline,
            context,
            bridge,
        };
        document.pump()?;
        Ok(document)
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
        self.startup.borrow_mut().advance(ctx, hooks)?;
        let events = self.rejections.take();
        if !events.is_empty() {
            let report = hook(hooks, "rejection")?;
            for (promise, reason, handled) in events {
                report.call::<_, ()>((promise.restore(ctx)?, reason.restore(ctx)?, handled))?;
            }
            drain(ctx)?;
        }
        Ok(())
    }

    /// Evaluate a classic script and stringify its completion value before
    /// returning to the host. Posted tasks remain separate event-loop turns.
    pub fn eval(&self, code: &str) -> Result<String, String> {
        self.enter("eval", |ctx, hooks| {
            let mut options = EvalOptions::default();
            options.strict = false;
            options.filename = Some(modules::DOCUMENT.to_owned());
            let result: Coerced<String> = ctx.eval_with_options(code, options)?;
            self.checkpoint(ctx, hooks)?;
            hook(hooks, "flush")?.call::<_, ()>(())?;
            Ok(result.0)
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

    fn turn(&self, frame: bool) -> Result<(), String> {
        self.enter("turn", |ctx, hooks| {
            self.checkpoint(ctx, hooks)?;
            let task = hook(hooks, "task")?;
            let start = Instant::now();
            for _ in 0..128 {
                let result = task.call::<_, Value>(())?;
                if result.as_bool() == Some(false) {
                    break;
                }
                self.checkpoint(ctx, hooks)?;
                // IndexedDB request handlers may enqueue more operations from
                // promise continuations before the transaction commits.
                if let Some(after) = result.into_function() {
                    after.call::<_, ()>(())?;
                    self.checkpoint(ctx, hooks)?;
                }
                if start.elapsed() >= Duration::from_millis(8) {
                    break;
                }
            }
            if frame {
                let time = hook(hooks, "beginFrame")?.call::<_, f64>(())?;
                let animation = hook(hooks, "animation")?;
                while animation.call::<_, bool>((time,))? {
                    self.checkpoint(ctx, hooks)?;
                }
            }
            hook(hooks, "deliver")?.call::<_, ()>(())?;
            self.checkpoint(ctx, hooks)?;
            if frame {
                hook(hooks, "beginIdle")?.call::<_, ()>(())?;
                let idle = hook(hooks, "idle")?;
                while idle.call::<_, bool>(())? {
                    self.checkpoint(ctx, hooks)?;
                }
            }
            hook(hooks, "flush")?.call(())
        })
    }

    pub fn next_wake(&self) -> Option<Duration> {
        if self.bridge.pending_work() || !self.rejections.borrow().is_empty() {
            return Some(Duration::ZERO);
        }
        match self.enter("next wake", |_, hooks| {
            hook(hooks, "wake")?.call::<_, Option<f64>>(())
        }) {
            Ok(ms) => ms.and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok()),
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
            hook(hooks, "shutdown")?.call::<_, ()>(())?;
            drain(ctx)?;
            hook(hooks, "flush")?.call(())
        })
    }
}

#[cfg(test)]
mod tests;
