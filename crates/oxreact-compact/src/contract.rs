// SPDX-License-Identifier: MIT
//! QuickJS-ng's side of the engine-neutral realm contract in
//! `oxreact_types::realm`, the counterpart of `oxreact-js`'s `v8_realm`.
//!
//! This module names rquickjs, oxreact-types and std only. A compact realm
//! adopts it in place of its own interrupt deadline, job draining and
//! rejection queue, and gains what those lack today:
//!
//! - [`Stop`] lets any thread stop running script, as `Interrupt` requires,
//!   next to the owner's watchdog.
//! - [`Realm::checkpoint`] repeats while rejection listeners reject more
//!   promises, up to `CHECKPOINT_ROUNDS`, with the reference's event text.
//! - [`Realm::evaluate_json`] returns `JSON.stringify` of the completion, as
//!   the V8 runner's host evaluation does, and an exception as data.
//! - [`Realm::run_engine_task`] collects cycles when the owner is idle, so
//!   `FinalizationRegistry` callbacks that release DOM nodes run without
//!   waiting for the allocator's threshold.
//! - [`install_error_reporting`] gives oxreact-dom the `locateError` and
//!   `notifyScriptError` host functions, and [`Realm`] reports unhandled
//!   rejections, so failures reach the error sinks as `ScriptErrorReport`s.
//!
//! The tests run the shared `realm::conformance` cases against a real
//! runtime and pin the cases where QuickJS-ng still differs.

use std::{
    cell::RefCell,
    collections::VecDeque,
    fmt,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use oxreact_types::realm::{
    Abrupt, CONTRACT_VERSION, EngineInfo, EngineTasks, Evaluate, Exception, Interrupt, Jobs,
    Located, ScriptErrorKind, ScriptErrorRealm, ScriptErrorReport, clip_stack, uncaught_message,
};
use rquickjs::{
    Array, Coerced, Ctx, Error, Function, Object, Persistent, Promise, Runtime, Value,
    context::EvalOptions,
};

/// The QuickJS-ng release that rquickjs 0.15.0, pinned in this crate's
/// manifest, compiles in.
pub const QUICKJS_NG_VERSION: &str = "0.18.0";

/// How many reported rejections stay tracked for a later `rejectionhandled`,
/// as in the reference.
const REPORTED_LIMIT: usize = 1000;

/// The engine a compact realm runs on.
pub fn engine_info() -> EngineInfo {
    EngineInfo {
        name: "quickjs-ng",
        version: QUICKJS_NG_VERSION.to_owned(),
        jit: false,
        contract: CONTRACT_VERSION,
    }
}

/// Stops running script from any thread. Unlike V8's termination, which
/// ends once the stopped script returns, a stop holds until `resume`.
#[derive(Clone, Debug, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Makes `runtime` stop at its next interrupt check once this is stopped
    /// or `watchdog` says the running call took too long.
    pub fn install(&self, runtime: &Runtime, mut watchdog: impl FnMut() -> bool + 'static) {
        let stop = Arc::clone(&self.0);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            stop.load(Ordering::Acquire) || watchdog()
        })));
    }
}

/// Shares a flag an owner already checks, such as a worker's stop flag.
impl From<Arc<AtomicBool>> for Stop {
    fn from(flag: Arc<AtomicBool>) -> Self {
        Self(flag)
    }
}

impl Interrupt for Stop {
    fn terminate(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn resume(&self) {
        self.0.store(false, Ordering::Release);
    }
}

type Rooted = (Persistent<Promise<'static>>, Persistent<Value<'static>>);

#[derive(Default)]
struct Tracked {
    /// Rejected with no handler since the last notification.
    pending: Vec<Rooted>,
    /// Reported as unhandled, oldest first.
    reported: VecDeque<Rooted>,
    /// Reported, then given a handler.
    handled: Vec<Rooted>,
    /// Given a handler while a notification held the pending list.
    late: Vec<Persistent<Promise<'static>>>,
    notifying: bool,
}

fn same<'js>(
    ctx: &Ctx<'js>,
    rooted: &Persistent<Promise<'static>>,
    promise: &Promise<'js>,
) -> bool {
    rooted
        .clone()
        .restore(ctx)
        .is_ok_and(|rooted| rooted.as_value() == promise.as_value())
}

impl Tracked {
    fn track<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        promise: Promise<'js>,
        reason: Value<'js>,
        handled: bool,
    ) {
        if !handled {
            self.pending.push((
                Persistent::save(ctx, promise),
                Persistent::save(ctx, reason),
            ));
        } else if let Some(index) = self
            .pending
            .iter()
            .position(|(p, _)| same(ctx, p, &promise))
        {
            self.pending.remove(index);
        } else if let Some(index) = self
            .reported
            .iter()
            .position(|(p, _)| same(ctx, p, &promise))
        {
            let reported = self.reported.remove(index).expect("index is in range");
            self.handled.push(reported);
        } else if self.notifying {
            self.late.push(Persistent::save(ctx, promise));
        }
    }
}

/// The runtime's promise rejection tracker, shared by its realms. The
/// runtime holds only a weak reference, so the owner drops this, and the
/// roots in it, before the runtime.
#[derive(Clone, Default)]
pub struct Rejections(Rc<RefCell<Tracked>>);

impl fmt::Debug for Rejections {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tracked = self.0.borrow();
        formatter
            .debug_struct("Rejections")
            .field("pending", &tracked.pending.len())
            .field("reported", &tracked.reported.len())
            .finish_non_exhaustive()
    }
}

impl Rejections {
    pub(crate) fn ready(&self) -> bool {
        let tracked = self.0.borrow();
        !tracked.pending.is_empty() || !tracked.handled.is_empty()
    }

    pub fn install(runtime: &Runtime) -> Self {
        let rejections = Self::default();
        let tracked = Rc::downgrade(&rejections.0);
        runtime.set_host_promise_rejection_tracker(Some(Box::new(
            move |ctx, promise, reason, handled| {
                let (Some(tracked), Some(promise)) = (tracked.upgrade(), promise.into_promise())
                else {
                    return;
                };
                tracked.borrow_mut().track(&ctx, promise, reason, handled);
            },
        )));
        rejections
    }
}

/// Where the error sinks of a realm are: the native dispatcher, test
/// observers, a crash reporter.
pub type ErrorSink = Rc<dyn Fn(&ScriptErrorReport)>;

// A promise retains its creating context. Resolve that document immediately
// before dispatch, since a listener can remove or navigate the next frame.
type FrameRouter<'js> = Box<dyn Fn(&Ctx<'js>) -> Option<Function<'js>> + 'js>;

/// One QuickJS-ng realm as the contract sees it, created for the duration of
/// a host call inside `Context::with`.
pub struct Realm<'js> {
    ctx: Ctx<'js>,
    stop: Stop,
    rejections: Rejections,
    kind: ScriptErrorRealm,
    /// `(type, promise, reason, text) => proceed`, as oxreact-dom's
    /// `setRejectionDispatcher` hands it to the host.
    dispatcher: Option<Function<'js>>,
    router: Option<FrameRouter<'js>>,
    /// oxreact-dom's `reportScriptError`, for exceptions jobs throw.
    reporter: Option<Function<'js>>,
    sink: Option<ErrorSink>,
    attached: bool,
    collected: bool,
}

impl fmt::Debug for Realm<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Realm")
            .field("kind", &self.kind)
            .field("stopped", &self.stop.is_stopped())
            .field("attached", &self.attached)
            .finish_non_exhaustive()
    }
}

impl<'js> Realm<'js> {
    pub fn new(ctx: Ctx<'js>, stop: Stop, rejections: Rejections, kind: ScriptErrorRealm) -> Self {
        Self {
            ctx,
            stop,
            rejections,
            kind,
            dispatcher: None,
            router: None,
            reporter: None,
            sink: None,
            attached: true,
            collected: false,
        }
    }

    pub(crate) fn with_frames(mut self, router: FrameRouter<'js>) -> Self {
        self.router = Some(router);
        self
    }

    /// Fires rejection events through `dispatcher`.
    pub fn with_dispatcher(mut self, dispatcher: Function<'js>) -> Self {
        self.dispatcher = Some(dispatcher);
        self
    }

    /// Reports an exception a job throws through oxreact-dom's
    /// `reportScriptError`, which fires `error` and notifies the sinks.
    pub fn with_reporter(mut self, reporter: Function<'js>) -> Self {
        self.reporter = Some(reporter);
        self
    }

    /// Sends unhandled rejections to `sink` after their listeners ran.
    pub fn with_sink(mut self, sink: ErrorSink) -> Self {
        self.sink = Some(sink);
        self
    }

    /// The frame that owns this realm was removed. It takes no more tasks.
    pub fn detach(&mut self) {
        self.attached = false;
    }

    fn report_exception(&self, error: Value<'js>) {
        if let Some(reporter) = &self.reporter
            && reporter.call::<_, ()>((error,)).is_err()
        {
            // The page's report path threw in turn; nothing else can run it.
            let _ = self.ctx.catch();
        }
    }

    /// Fires one rejection event. True unless a listener canceled it.
    fn fire(&self, kind: &str, rooted: &Rooted, text: &str) -> bool {
        let (Ok(promise), Ok(reason)) = (
            rooted.0.clone().restore(&self.ctx),
            rooted.1.clone().restore(&self.ctx),
        ) else {
            return true;
        };
        let dispatcher = match &self.router {
            Some(route) => route(promise.ctx()),
            None => self.dispatcher.clone(),
        };
        let Some(dispatcher) = dispatcher else {
            return true;
        };
        match dispatcher.call::<_, Value>((kind, promise, reason, text)) {
            Ok(proceed) => proceed.as_bool() != Some(false),
            Err(_) => {
                let _ = self.ctx.catch();
                true
            }
        }
    }
}

impl Jobs for Realm<'_> {
    fn run_jobs(&mut self) -> bool {
        while !self.stop.is_stopped() {
            match self.ctx.drain_jobs() {
                Ok(()) => return true,
                Err(error) => {
                    let value = error.into_value(&self.ctx);
                    if self.stop.is_stopped() {
                        break;
                    }
                    if let Ok(value) = value {
                        self.report_exception(value);
                    }
                }
            }
        }
        false
    }

    fn notify_rejections(&mut self) -> bool {
        let (handled, pending) = {
            let mut tracked = self.rejections.0.borrow_mut();
            let handled = std::mem::take(&mut tracked.handled);
            let pending = std::mem::take(&mut tracked.pending);
            tracked.notifying = !pending.is_empty();
            (handled, pending)
        };
        if handled.is_empty() && pending.is_empty() {
            return false;
        }
        for rooted in &handled {
            self.fire("rejectionhandled", rooted, "");
        }
        for rooted in pending {
            let given_handler = {
                let tracked = self.rejections.0.borrow();
                let promise = rooted.0.clone().restore(&self.ctx);
                promise.is_ok_and(|promise| {
                    tracked
                        .late
                        .iter()
                        .any(|late| same(&self.ctx, late, &promise))
                })
            };
            if given_handler {
                continue;
            }
            let reason = rooted.1.clone().restore(&self.ctx).ok();
            let detail = reason
                .as_ref()
                .map_or_else(String::new, |reason| describe(reason));
            let text = uncaught_message(ScriptErrorKind::UnhandledRejection, &detail);
            let proceed = self.fire("unhandledrejection", &rooted, &text);
            if let Some(sink) = &self.sink {
                let (mut located, stack) = reason
                    .as_ref()
                    .map(|reason| (locate(reason), stack_of(reason)))
                    .unwrap_or_default();
                located.message = text;
                sink(&located.report(
                    ScriptErrorKind::UnhandledRejection,
                    self.kind,
                    stack.as_deref(),
                    !proceed,
                ));
            }
            let mut tracked = self.rejections.0.borrow_mut();
            tracked.reported.push_back(rooted);
            if tracked.reported.len() > REPORTED_LIMIT {
                tracked.reported.pop_front();
            }
        }
        let mut tracked = self.rejections.0.borrow_mut();
        tracked.notifying = false;
        tracked.late.clear();
        true
    }

    fn is_attached(&mut self) -> bool {
        self.attached
    }
}

impl EngineTasks for Realm<'_> {
    /// QuickJS-ng frees acyclic garbage at once and queues its finalizers as
    /// jobs. Cycles, such as DOM nodes linked to their parents, wait for a
    /// collection. This runs one per realm handle, so an owner calls
    /// `run_engine_tasks` when idle and as often as it will pay for a full
    /// cycle collection.
    fn run_engine_task(&mut self) -> bool {
        if self.collected || self.stop.is_stopped() {
            return false;
        }
        self.collected = true;
        self.ctx.run_gc();
        true
    }
}

impl Evaluate for Realm<'_> {
    fn evaluate_json(&mut self, url: &str, source: &str) -> Result<Option<String>, Abrupt> {
        if self.stop.is_stopped() {
            return Err(Abrupt::Terminated);
        }
        let mut options = EvalOptions::default();
        options.filename = Some(url.to_owned());
        options.strict = false;
        let completion = self
            .ctx
            .eval_with_options::<Value, _>(source, options)
            .and_then(|value| self.ctx.json_stringify(value))
            .and_then(|text| text.map(|text| text.to_string()).transpose());
        match completion {
            Ok(text) => Ok(text),
            Err(Error::Exception) => {
                let value = self.ctx.catch();
                if self.stop.is_stopped() {
                    return Err(Abrupt::Terminated);
                }
                let located = locate(&value);
                Err(Abrupt::Threw(Exception {
                    text: printed(&value),
                    filename: located.filename,
                    line: located.line,
                    column: located.column,
                }))
            }
            Err(error) => Err(Abrupt::Threw(Exception {
                text: error.to_string(),
                ..Exception::default()
            })),
        }
    }
}

/// `String(value)`, or a placeholder when that throws.
fn printed(value: &Value<'_>) -> String {
    match value.get::<Coerced<String>>() {
        Ok(Coerced(text)) => text,
        Err(_) => {
            let _ = value.ctx().catch();
            "[object]".into()
        }
    }
}

/// The value as the reference prints a rejection reason: `String(value)` for
/// a primitive, `Name: message` for an Error and `[object Tag]` for another
/// object, without calling the page's `toString`.
pub fn describe(value: &Value<'_>) -> String {
    let Some(object) = value.as_object() else {
        if let Some(symbol) = value.as_symbol() {
            return match symbol.description() {
                Ok(description) if !description.is_undefined() => {
                    format!("Symbol({})", printed(&description))
                }
                _ => "Symbol()".into(),
            };
        }
        return printed(value);
    };
    if object.is_error() {
        let name = object
            .get::<_, Option<String>>("name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Error".into());
        let message = object
            .get::<_, Option<String>>("message")
            .ok()
            .flatten()
            .unwrap_or_default();
        return if message.is_empty() {
            name
        } else {
            format!("{name}: {message}")
        };
    }
    let tag = value
        .ctx()
        .eval::<Function, _>("Object.prototype.toString")
        .and_then(|to_string| {
            to_string.call::<_, String>((rquickjs::function::This(value.clone()),))
        });
    tag.unwrap_or_else(|_| {
        let _ = value.ctx().catch();
        "[object Object]".into()
    })
}

/// Where QuickJS-ng attributes an Error: its own `fileName`, `lineNumber`
/// and `columnNumber`, or the first frame of its stack. A thrown primitive
/// has no location; the reference has one, from where it was thrown.
fn locate(value: &Value<'_>) -> Located {
    let mut located = Located::default();
    let Some(object) = value.as_object().filter(|_| value.is_error()) else {
        return located;
    };
    if let (Ok(Some(filename)), Ok(Some(line))) = (
        object.get::<_, Option<String>>("fileName"),
        object.get::<_, Option<u32>>("lineNumber"),
    ) {
        located.filename = filename;
        located.line = line;
        located.column = object
            .get::<_, Option<u32>>("columnNumber")
            .ok()
            .flatten()
            .unwrap_or_default();
        return located;
    }
    let stack = stack_of(value).unwrap_or_default();
    // A frame reads `    at name (url:line:column)` or `    at url:line:column`.
    let frame = stack
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("at "));
    let place = frame.map(|frame| {
        frame
            .rsplit_once(" (")
            .map_or(frame, |(_, place)| place.trim_end_matches(')'))
    });
    let mut parts = place
        .map(|place| place.rsplitn(3, ':'))
        .into_iter()
        .flatten();
    let (column, line, filename) = (parts.next(), parts.next(), parts.next());
    if let (Some(Ok(column)), Some(Ok(line)), Some(filename)) = (
        column.map(str::parse::<u32>),
        line.map(str::parse::<u32>),
        filename,
    ) {
        located.filename = filename.to_owned();
        located.line = line;
        located.column = column;
    }
    located
}

/// `value.stack` when it is a string, cut to the report's limit.
fn stack_of(value: &Value<'_>) -> Option<String> {
    let stack = value
        .as_object()?
        .get::<_, Option<String>>("stack")
        .ok()??;
    Some(clip_stack(&stack).to_owned())
}

/// `ToUint32`, as the reference reads `notifyScriptError`'s line and column.
fn uint32(number: f64) -> u32 {
    if number.is_finite() {
        number.trunc().rem_euclid(4_294_967_296.0) as u32
    } else {
        0
    }
}

/// Installs oxreact-dom's error host functions on `host`:
///
/// - `locateError(error)` returns `[filename, line, column, message]` for an
///   error the page reports itself, as `reportError` does.
/// - `notifyScriptError(error, filename, line, column, message,
///   defaultPrevented)` is called by the page's report after its `error`
///   listeners ran, and sends one `ScriptErrorReport` to `sink`.
pub fn install_error_reporting<'js>(
    ctx: &Ctx<'js>,
    host: &Object<'js>,
    kind: ScriptErrorRealm,
    sink: ErrorSink,
) -> rquickjs::Result<()> {
    let locate_error = Function::new(ctx.clone(), |ctx: Ctx<'js>, error: Value<'js>| {
        let mut located = locate(&error);
        located.message = uncaught_message(ScriptErrorKind::Uncaught, &describe(&error));
        let result = Array::new(ctx)?;
        result.set(0, located.filename)?;
        result.set(1, located.line)?;
        result.set(2, located.column)?;
        result.set(3, located.message)?;
        Ok::<_, rquickjs::Error>(result)
    })?;
    host.set("locateError", locate_error)?;
    let notify = Function::new(
        ctx.clone(),
        move |error: Value<'js>,
              filename: Coerced<String>,
              line: Coerced<f64>,
              column: Coerced<f64>,
              message: Coerced<String>,
              prevented: Coerced<bool>| {
            let located = Located {
                message: message.0,
                filename: filename.0,
                line: uint32(line.0),
                column: uint32(column.0),
            };
            let stack = stack_of(&error);
            sink(&located.report(
                ScriptErrorKind::Uncaught,
                kind,
                stack.as_deref(),
                prevented.0,
            ));
        },
    )?;
    host.set("notifyScriptError", notify)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_types::realm::{TaskQueue, conformance, run_engine_tasks};
    use rquickjs::Context;

    /// A runtime, its rejection tracker and one context, dropped roots first.
    struct Engine {
        rejections: Rejections,
        stop: Stop,
        context: Context,
        _runtime: Runtime,
    }

    fn engine() -> Engine {
        let runtime = Runtime::new().unwrap();
        let stop = Stop::default();
        stop.install(&runtime, || false);
        let rejections = Rejections::install(&runtime);
        let context = Context::full(&runtime).unwrap();
        Engine {
            rejections,
            stop,
            context,
            _runtime: runtime,
        }
    }

    impl Engine {
        fn with<R>(&self, run: impl FnOnce(&mut Realm<'_>) -> R) -> R {
            self.context.with(|ctx| {
                let mut realm = Realm::new(
                    ctx,
                    self.stop.clone(),
                    self.rejections.clone(),
                    ScriptErrorRealm::Window,
                );
                run(&mut realm)
            })
        }
    }

    fn json(realm: &mut Realm<'_>, source: &str) -> String {
        realm.evaluate_json("<test>", source).unwrap().unwrap()
    }

    /// Where QuickJS-ng does not meet the shared cases yet. The test fails
    /// when another case fails or one of these starts to pass.
    const KNOWN_DIFFERENCES: &[&str] = &["thrown string"];

    #[test]
    fn quickjs_ng_passes_the_shared_cases_except_the_known_differences() {
        let engine = engine();
        let interrupt: Arc<dyn Interrupt> = Arc::new(engine.stop.clone());
        let (evaluation, mut failures) = engine.with(|realm| {
            let evaluation = conformance::evaluation(realm, "app://conformance.js");
            let mut failures = conformance::jobs(realm);
            failures.extend(conformance::termination(realm, interrupt));
            (evaluation, failures)
        });
        for name in KNOWN_DIFFERENCES {
            let position = evaluation
                .iter()
                .position(|failure| failure.starts_with(&format!("{name}:")));
            assert!(position.is_some(), "{name} passes now: {evaluation:#?}");
        }
        failures.extend(evaluation.into_iter().filter(|failure| {
            !KNOWN_DIFFERENCES
                .iter()
                .any(|name| failure.starts_with(&format!("{name}:")))
        }));
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn errors_are_located_from_quickjs_ng_frames() {
        let engine = engine();
        engine.with(|realm| {
            let Err(Abrupt::Threw(exception)) =
                realm.evaluate_json("app://test.js", "\n  throw new RangeError('far')")
            else {
                panic!("expected an exception");
            };
            assert_eq!(exception.text, "RangeError: far");
            assert_eq!(exception.filename, "app://test.js");
            assert_eq!(exception.line, 2);
            assert!(exception.column > 0, "{exception:?}");
        });
    }

    #[test]
    fn a_shared_stop_flag_stops_the_realm_and_its_rejection_events() {
        let flag = Arc::new(AtomicBool::new(false));
        let engine = engine();
        engine.with(|realm| {
            let dispatcher = realm
                .ctx
                .eval::<Function, _>("globalThis.fired = 0; () => { fired++; return true; }")
                .unwrap();
            let mut realm = Realm::new(
                realm.ctx.clone(),
                Stop::from(Arc::clone(&flag)),
                realm.rejections.clone(),
                ScriptErrorRealm::Worker,
            )
            .with_dispatcher(dispatcher);
            json(&mut realm, "Promise.reject(1); 0");
            flag.store(true, Ordering::Release);
            assert!(!realm.run_jobs());
            assert_eq!(realm.evaluate_json("<test>", "1"), Err(Abrupt::Terminated));
            Stop::from(Arc::clone(&flag)).resume();
            realm.checkpoint();
            assert_eq!(json(&mut realm, "fired"), "1");
        });
    }

    #[test]
    fn engine_info_names_quickjs_ng_without_a_jit() {
        let info = engine_info();
        assert_eq!((info.name, info.jit), ("quickjs-ng", false));
        assert_eq!(info.contract, CONTRACT_VERSION);
        let manifest = include_str!("../Cargo.toml");
        assert!(
            manifest.contains(r#"rquickjs = { version = "=0.15.0""#),
            "update QUICKJS_NG_VERSION with rquickjs"
        );
    }

    #[test]
    fn rejections_are_dispatched_reported_and_withdrawn_once_handled() {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let sink: ErrorSink = {
            let reports = Rc::clone(&reports);
            Rc::new(move |report: &ScriptErrorReport| reports.borrow_mut().push(report.clone()))
        };
        let engine = engine();
        engine.with(|realm| {
            let dispatcher = realm
                .ctx
                .eval::<Function, _>(
                    "globalThis.events = [];
                     (type, promise, reason, text) => {
                       events.push([type, text]);
                       return !(reason instanceof Error && reason.message === 'cancel');
                     }",
                )
                .unwrap();
            let mut realm = Realm::new(
                realm.ctx.clone(),
                realm.stop.clone(),
                realm.rejections.clone(),
                ScriptErrorRealm::Window,
            )
            .with_dispatcher(dispatcher)
            .with_sink(sink);
            json(
                &mut realm,
                "globalThis.late = Promise.reject(new TypeError('late'));
                 Promise.reject(new Error('cancel'));
                 Promise.reject(7);
                 Promise.reject(1).catch(() => {}); 0",
            );
            realm.checkpoint();
            assert_eq!(
                json(&mut realm, "events"),
                r#"[["unhandledrejection","Uncaught (in promise) TypeError: late"],["unhandledrejection","Uncaught (in promise) Error: cancel"],["unhandledrejection","Uncaught (in promise) 7"]]"#
            );
            json(&mut realm, "late.catch(() => {}); events.length = 0; 0");
            realm.checkpoint();
            assert_eq!(json(&mut realm, "events"), r#"[["rejectionhandled",""]]"#);
        });
        let reports = reports.borrow();
        let summary: Vec<_> = reports
            .iter()
            .map(|report| (report.message.as_str(), report.default_prevented))
            .collect();
        assert_eq!(
            summary,
            [
                ("Uncaught (in promise) TypeError: late", false),
                ("Uncaught (in promise) Error: cancel", true),
                ("Uncaught (in promise) 7", false),
            ]
        );
        assert_eq!(reports[0].kind, ScriptErrorKind::UnhandledRejection);
        assert_eq!(reports[0].filename, "<test>");
        assert_eq!(reports[0].line, 1);
        assert!(
            reports[0]
                .stack
                .as_deref()
                .is_some_and(|s| s.contains("<test>"))
        );
        assert_eq!((reports[2].line, reports[2].stack.as_deref()), (0, None));
    }

    #[test]
    fn a_checkpoint_stops_after_the_shared_number_of_rejection_rounds() {
        let engine = engine();
        engine.with(|realm| {
            let dispatcher = realm
                .ctx
                .eval::<Function, _>(
                    "globalThis.rounds = 0;
                     () => { rounds++; Promise.reject(rounds); return true; }",
                )
                .unwrap();
            let mut realm = Realm::new(
                realm.ctx.clone(),
                realm.stop.clone(),
                realm.rejections.clone(),
                ScriptErrorRealm::Window,
            )
            .with_dispatcher(dispatcher);
            json(&mut realm, "Promise.reject(0); 0");
            realm.checkpoint();
            assert_eq!(
                json(&mut realm, "rounds"),
                oxreact_types::realm::CHECKPOINT_ROUNDS.to_string()
            );
            realm.checkpoint();
            assert_eq!(
                json(&mut realm, "rounds"),
                (2 * oxreact_types::realm::CHECKPOINT_ROUNDS).to_string()
            );
        });
    }

    #[test]
    fn an_idle_collection_runs_the_finalizers_of_collected_cycles() {
        let engine = engine();
        engine.with(|realm| {
            json(
                realm,
                "globalThis.freed = [];
                 globalThis.registry = new FinalizationRegistry(held => freed.push(held));
                 (() => { const a = {}; a.self = { a }; registry.register(a, 'cycle'); })();
                 0",
            );
            realm.checkpoint();
            assert_eq!(json(realm, "freed"), "[]", "a cycle waits for a collection");
            assert_eq!(run_engine_tasks(realm, 8, || false), 1);
            assert_eq!(json(realm, "freed"), r#"["cycle"]"#);
            assert!(!realm.run_engine_task(), "one collection per realm handle");
        });
    }

    #[test]
    fn a_queued_callback_stays_rooted_until_its_queue_drops() {
        let engine = engine();
        let mut queue = TaskQueue::<Persistent<Function<'static>>>::default();
        engine.with(|realm| {
            let callback = realm
                .ctx
                .eval::<Function, _>(
                    "globalThis.weak = new WeakRef(globalThis.callback = () => 1); callback",
                )
                .unwrap();
            queue.post(0.0, Persistent::save(&realm.ctx, callback), None);
            json(realm, "delete globalThis.callback");
        });
        let alive = || {
            engine.with(|realm| {
                realm.checkpoint();
                realm.ctx.run_gc();
                json(realm, "weak.deref() !== undefined")
            })
        };
        assert_eq!(alive(), "true");
        drop(queue);
        assert_eq!(alive(), "false");
    }

    #[test]
    fn error_host_functions_locate_and_report_what_the_page_reports() {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let sink: ErrorSink = {
            let reports = Rc::clone(&reports);
            Rc::new(move |report: &ScriptErrorReport| reports.borrow_mut().push(report.clone()))
        };
        let engine = engine();
        engine.with(|realm| {
            let host = Object::new(realm.ctx.clone()).unwrap();
            install_error_reporting(&realm.ctx, &host, ScriptErrorRealm::Worker, sink).unwrap();
            realm.ctx.globals().set("host", host).unwrap();
            let located = json(
                realm,
                "globalThis.failure = (() => new TypeError('y'))(); host.locateError(failure)",
            );
            assert!(
                located.starts_with(r#"["<test>",1,"#)
                    && located.ends_with(r#","Uncaught TypeError: y"]"#),
                "{located}"
            );
            json(
                realm,
                "host.notifyScriptError(failure, 'app.js', 3, 4, 'Uncaught TypeError: y', true);
                 host.notifyScriptError('plain', '', 0, 0, 'Uncaught plain', false); 0",
            );
        });
        let reports = reports.borrow();
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].message, "Uncaught TypeError: y");
        assert_eq!(
            (
                reports[0].filename.as_str(),
                reports[0].line,
                reports[0].column
            ),
            ("app.js", 3, 4)
        );
        assert_eq!(reports[0].realm, ScriptErrorRealm::Worker);
        assert!(reports[0].default_prevented);
        // QuickJS-ng's stack lists frames only; V8's starts with the message.
        assert!(
            reports[0]
                .stack
                .as_deref()
                .is_some_and(|s| s.contains("<test>:1:"))
        );
        assert_eq!(reports[1].stack, None);
        assert!(!reports[1].default_prevented);
    }

    #[test]
    fn rejection_reasons_print_without_the_page_s_to_string() {
        let engine = engine();
        engine.with(|realm| {
            let print = |realm: &mut Realm<'_>, source: &str| {
                let value = realm.ctx.eval::<Value, _>(source).unwrap();
                describe(&value)
            };
            assert_eq!(print(realm, "new RangeError('r')"), "RangeError: r");
            assert_eq!(print(realm, "new Error()"), "Error");
            assert_eq!(
                print(realm, "({ toString() { throw 1; } })"),
                "[object Object]"
            );
            assert_eq!(print(realm, "[1, 2]"), "[object Array]");
            assert_eq!(print(realm, "Symbol('s')"), "Symbol(s)");
            assert_eq!(print(realm, "12n"), "12");
        });
    }
}
