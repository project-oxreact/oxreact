// SPDX-License-Identifier: MIT

//! The engine-neutral boundary between one JavaScript realm and the host.
//!
//! This module states what the document thread needs from a JavaScript
//! engine without naming one. It depends on `std` and `oxreact-types` only,
//! so a crate that embeds another engine can implement the same contract
//! without linking V8. `oxreact-js::v8_realm` implements it for V8, and the
//! document runner, task loop, journal bindings and shutdown signal call
//! through it. `docs/aot-engine.md` describes how a compact engine plugs in.
//!
//! # Rules
//!
//! - **Thread ownership.** A realm, and every callback handle it issues,
//!   belongs to the thread that created the realm. Only an [`Interrupt`]
//!   crosses threads.
//! - **Rooting and release.** A callback the host keeps between turns is a
//!   value of the engine's callback type, such as `TurnRealm::Callback`.
//!   Holding the value keeps the JavaScript function alive; dropping it
//!   releases that root. Handles never outlive their realm: the owner drops
//!   queued tasks and pending evaluations before it drops the realm, and the
//!   realm before the engine instance.
//! - **Exceptions.** When the host calls a task callback or runs one of the
//!   document's scripts, the engine reports an uncaught exception to the page
//!   itself (the `error` event, then the registered observers) before the call
//!   returns. The host learns only whether the call completed. Evaluation the
//!   host asks for on its own behalf, [`ScriptRealm::evaluate_json`], returns
//!   the exception as [`Abrupt::Threw`] and reports nothing.
//! - **Termination.** [`Interrupt::terminate`] stops the running script at
//!   the next safe point or, when none runs, the next script that starts.
//!   The stopped call returns early, evaluation yields
//!   [`Abrupt::Terminated`], and nothing is reported to the page.
//!   [`Interrupt::resume`] cancels a termination that has not taken effect.
//!   The owner makes no further calls into a realm it terminated until it
//!   resumes it; `DocumentShutdown` does this for documents and workers.
//!   Shutdown terminates first and then lets the trusted storage drains run
//!   after a resume, under a watchdog that terminates again.
//! - **Jobs.** Promise jobs run only at a checkpoint the host requests: after
//!   each task callback, after each script, and after host evaluation. A
//!   checkpoint drains the job queue and then fires `unhandledrejection` for
//!   promises still unhandled, as HTML's microtask checkpoint does.
//! - **Host calls.** Journal flushes and synchronous reads reach the host
//!   through [`DocumentHost`], one call per batch or read, never per DOM
//!   write. The engine lends the journal bytes for the duration of the call.
//!   The host never runs script during a host call and never keeps the borrow.
//! - **Lifecycle.** [`EngineInfo`] names the engine, which the process
//!   initializes once before any realm. Each thread that runs script owns
//!   one engine instance: the document thread, and one thread per worker. A
//!   realm is created for a document, a same-origin frame or a worker. Its
//!   host bindings are installed before any script runs, then the DOM
//!   bootstrap runs, then the pack's scripts run in order through
//!   [`ScriptRealm::execute`]. Teardown runs in reverse: [`Interrupt`] stops
//!   script, trusted drains run after a resume, roots and pending evaluations
//!   drop, then the realm, then the engine instance on its own thread.
//! - **Finalization.** `FinalizationRegistry` callbacks and other work the
//!   engine schedules for itself run only through [`EngineTasks`], between
//!   host tasks, each followed by a checkpoint. They never run inside a host
//!   call. A released DOM node therefore reaches the journal at the next
//!   flush after the callback ran.
//! - **Error propagation.** A failure the page did not handle becomes one
//!   [`ScriptErrorReport`] per sink after the page's own `error` or
//!   `unhandledrejection` listeners ran, in the realm and on the thread that
//!   owns it. [`Located`] carries the attribution, [`uncaught_message`] the
//!   text and [`clip_stack`] the bounded stack. A worker's unhandled failure
//!   also reaches its parent as [`WorkerReport::Error`].
//! - **Workers.** A worker's engine instance is created and dropped on the
//!   worker's thread. Only an [`Interrupt`], channels and engine-neutral data
//!   cross threads: [`WorkerReport`] towards the parent, in order, with
//!   [`WorkerReport::Closed`] last. A message is deserialized in the realm
//!   that receives it; one that does not deserialize is a `messageerror`.
//! - **Structured clone.** The wire bytes belong to the engine that wrote
//!   them and never cross to another engine. Persisted clones live where only
//!   the same engine reads them. A whole transfer list is checked with
//!   [`check_transfers`] before any buffer is detached, and a failure throws
//!   a [`CloneError::NAME`] exception.
//! - **Modules.** The engine owns module records, linking, evaluation and
//!   cycles. Resolution and source text come from a [`ModuleHost`], which
//!   reports a refusal as a [`ModuleError`] whose text is the `TypeError`
//!   message. Packs carry JavaScript modules only, so an import with
//!   attributes fails with [`ModuleError::Attributes`].

use std::{collections::VecDeque, fmt};

pub use super::native::{ScriptErrorKind, ScriptErrorRealm, ScriptErrorReport};
use super::{
    engine::{Query, QueryValue},
    pack::ScriptKind,
};

/// Bumped when a rule above or an operation's meaning changes.
///
/// Version 2 adds the lifecycle, finalization, error propagation, worker,
/// structured clone and module rules, and splits [`Jobs::checkpoint`] into
/// the two steps an engine provides.
pub const CONTRACT_VERSION: u32 = 2;

/// The engine that runs a realm, as reports and bytecode caches record it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineInfo {
    /// A short stable name, such as `v8` or `quickjs-ng`.
    pub name: &'static str,
    /// The engine's own version string.
    pub version: String,
    /// Whether the engine may generate machine code at run time.
    pub jit: bool,
    /// The [`CONTRACT_VERSION`] the engine was built against.
    pub contract: u32,
}

/// An exception that reached the host, converted to data at the boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exception {
    /// The thrown value as `String(value)` would print it, such as `Error: x`.
    pub text: String,
    /// Script URL, or empty when unknown.
    pub filename: String,
    /// 1-based, or 0 when unknown.
    pub line: u32,
    /// 1-based, or 0 when unknown.
    pub column: u32,
}

/// Why an operation the host asked for did not complete normally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Abrupt {
    /// Script threw.
    Threw(Exception),
    /// The host terminated execution.
    Terminated,
}

impl fmt::Display for Abrupt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Threw(exception) => formatter.write_str(&exception.text),
            Self::Terminated => formatter.write_str("execution stopped"),
        }
    }
}

impl std::error::Error for Abrupt {}

/// Stops and restarts script execution from any thread.
pub trait Interrupt: Send + Sync + fmt::Debug {
    /// Stops running script at the next safe point and keeps it stopped.
    fn terminate(&self);
    /// Allows script to run again after [`Interrupt::terminate`].
    fn resume(&self);
}

/// How many times one checkpoint runs jobs and notifies rejections while
/// rejection listeners keep rejecting promises. The rest waits for the next
/// checkpoint.
pub const CHECKPOINT_ROUNDS: usize = 64;

/// The job queue and liveness of a realm.
pub trait Jobs {
    /// Runs promise jobs until none is queued. An exception a job throws is
    /// reported to the page. Returns `false` when execution was terminated.
    fn run_jobs(&mut self) -> bool;

    /// Fires `rejectionhandled` for reported promises that gained a handler,
    /// then `unhandledrejection` for promises the jobs left rejected without
    /// one, reporting each that no listener canceled. Returns whether it
    /// fired anything.
    fn notify_rejections(&mut self) -> bool;

    /// Performs a checkpoint, as HTML's microtask checkpoint does: runs jobs,
    /// then notifies rejections, and repeats while there were rejections to
    /// notify, at most [`CHECKPOINT_ROUNDS`] times.
    fn checkpoint(&mut self) {
        for _ in 0..CHECKPOINT_ROUNDS {
            if !self.run_jobs() || !self.notify_rejections() {
                return;
            }
        }
    }

    /// Whether the realm can still take work. A realm whose frame was removed
    /// stops running tasks even while the host still holds it.
    fn is_attached(&mut self) -> bool;
}

/// Work the engine schedules for itself, such as `FinalizationRegistry`
/// cleanup or a finished background compile.
pub trait EngineTasks: Jobs {
    /// Runs one task the engine has ready, or makes ready the work it has
    /// deferred, such as collecting garbage whose finalizers are due.
    /// Returns `false` when there was nothing to run.
    fn run_engine_task(&mut self) -> bool;
}

/// Runs engine tasks, each followed by a checkpoint, until none is ready,
/// `max_tasks` ran or `expired` says the time is up. Returns how many ran.
pub fn run_engine_tasks<R: EngineTasks + ?Sized>(
    realm: &mut R,
    max_tasks: usize,
    mut expired: impl FnMut() -> bool,
) -> usize {
    let mut ran = 0;
    while ran < max_tasks && realm.run_engine_task() {
        ran += 1;
        realm.checkpoint();
        if expired() {
            break;
        }
    }
    ran
}

/// One of the document's own scripts, as the pack lists it.
#[derive(Clone, Copy, Debug)]
pub struct Script<'a> {
    pub kind: ScriptKind,
    /// The raw id of the `<script>` element.
    pub node: u32,
    /// UTF-16 source text, or a URL for an external script.
    pub source: &'a [u16],
    /// The base URL that resolves the script's imports.
    pub base: &'a str,
}

/// Evaluation the host asks for on its own behalf, such as test control.
pub trait Evaluate: Jobs {
    /// Evaluates a classic script for the host, named `url` in stack traces.
    /// Returns `JSON.stringify` of the completion value, or `None` when the
    /// value is `undefined`. Reports nothing to the page. Runs no jobs: the
    /// caller checkpoints when it wants them to run.
    fn evaluate_json(&mut self, url: &str, source: &str) -> Result<Option<String>, Abrupt>;
}

/// Running the document's own scripts in one realm.
pub trait ScriptRealm: Evaluate {
    /// A rooted handle to a module evaluation that has not settled yet.
    type Pending;

    /// Runs one of the document's scripts. An exception is reported to the
    /// page. A module whose evaluation is still pending, such as one with
    /// top-level `await`, returns a handle the host keeps until it settles.
    fn execute(&mut self, script: &Script<'_>) -> Option<Self::Pending>;
}

/// A task taken from a [`TaskQueue`].
#[derive(Debug, PartialEq, Eq)]
pub enum Task<C> {
    /// The realm's timer is due; its dispatcher picks the timers to run.
    Timer,
    /// A callback posted with [`TaskQueue::post`].
    Posted {
        callback: C,
        /// Runs after the callback's checkpoint, if the callback completed.
        after_jobs: Option<C>,
    },
}

/// What [`TurnRealm::invoke`] calls.
#[derive(Debug, PartialEq, Eq)]
pub enum Invocation<C> {
    /// The realm's timer dispatcher.
    FireTimer,
    /// A posted callback.
    Callback(C),
}

#[derive(Debug)]
struct Posted<C> {
    ready_at: f64,
    order: u64,
    callback: C,
    after_jobs: Option<C>,
}

/// A realm's task source: one timer deadline, which oxreact-dom multiplexes
/// over all its timers, and callbacks posted in order. A due timer runs
/// before posted tasks only when it was armed before they were posted.
#[derive(Debug)]
pub struct TaskQueue<C> {
    next_order: u64,
    timer: Option<(f64, u64)>,
    posted: VecDeque<Posted<C>>,
}

impl<C> Default for TaskQueue<C> {
    fn default() -> Self {
        Self {
            next_order: 0,
            timer: None,
            posted: VecDeque::new(),
        }
    }
}

impl<C> TaskQueue<C> {
    fn order(&mut self) -> u64 {
        let order = self.next_order;
        self.next_order += 1;
        order
    }

    /// Sets or clears the timer deadline, in realm milliseconds. Rearming
    /// the same deadline keeps its place relative to posted tasks.
    pub fn arm_timer(&mut self, deadline: Option<f64>) {
        if self.timer.map(|timer| timer.0) != deadline {
            self.timer = deadline.map(|deadline| (deadline, self.order()));
        }
    }

    /// Queues a callback that became ready at `ready_at`.
    pub fn post(&mut self, ready_at: f64, callback: C, after_jobs: Option<C>) {
        let order = self.order();
        self.posted.push_back(Posted {
            ready_at,
            order,
            callback,
            after_jobs,
        });
    }

    /// Takes the next task at `now`.
    pub fn next(&mut self, now: f64) -> Option<Task<C>> {
        if let Some(timer) = self.timer
            && timer.0 <= now
            && self
                .posted
                .front()
                .is_none_or(|posted| timer <= (posted.ready_at, posted.order))
        {
            self.timer = None;
            return Some(Task::Timer);
        }
        self.posted.pop_front().map(|posted| Task::Posted {
            callback: posted.callback,
            after_jobs: posted.after_jobs,
        })
    }

    pub fn timer_deadline(&self) -> Option<f64> {
        self.timer.map(|timer| timer.0)
    }

    pub fn has_posted(&self) -> bool {
        !self.posted.is_empty()
    }
}

/// The engine's half of an event-loop task turn.
pub trait TurnRealm: Jobs {
    /// A rooted callback; see the rooting rule.
    type Callback;

    /// The time in milliseconds since the realm's time origin, read with
    /// the realm's task queue so an engine looks its state up once per task.
    fn now_and_tasks(&mut self) -> (f64, &mut TaskQueue<Self::Callback>);

    /// Calls the timer dispatcher or a callback with no arguments, reporting
    /// an exception as the exception rule says. Returns whether it completed.
    fn invoke(&mut self, invocation: Invocation<Self::Callback>) -> bool;
}

/// Runs ready tasks until `deadline_ms`, `max_tasks`, an empty queue or a
/// detached realm. Each task's checkpoint completes before the deadline is
/// checked again. Returns how many tasks ran.
pub fn run_ready<R: TurnRealm + ?Sized>(
    realm: &mut R,
    deadline_ms: f64,
    max_tasks: usize,
) -> usize {
    let mut count = 0;
    while count < max_tasks && realm.is_attached() {
        let (now, tasks) = realm.now_and_tasks();
        if now >= deadline_ms {
            break;
        }
        let (invocation, after_jobs) = match tasks.next(now) {
            Some(Task::Timer) => (Invocation::FireTimer, None),
            Some(Task::Posted {
                callback,
                after_jobs,
            }) => (Invocation::Callback(callback), after_jobs),
            None => break,
        };
        let completed = realm.invoke(invocation);
        realm.checkpoint();
        if completed
            && realm.is_attached()
            && let Some(after) = after_jobs
        {
            realm.invoke(Invocation::Callback(after));
        }
        count += 1;
    }
    count
}

/// How a failed host call surfaces in the calling script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThrowAs {
    TypeError,
    /// For an invalid selector, as `querySelector` throws.
    SyntaxError,
}

/// A host call the host refused. The engine throws it unless terminating.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostError {
    pub throw_as: ThrowAs,
    pub message: String,
}

impl HostError {
    pub fn type_error(message: impl fmt::Display) -> Self {
        Self {
            throw_as: ThrowAs::TypeError,
            message: message.to_string(),
        }
    }
}

/// The result of applying one journal batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flushed {
    /// Records the document engine applied: every record in the batch.
    pub applied: u32,
    /// Change in native memory the batch made reachable from script, such as
    /// canvas bitmaps. The engine accounts for it once the borrow has ended,
    /// so its collector can weigh it.
    pub external_bytes: i64,
}

/// The document side of `__oxreact.flush` and `__oxreact.query`.
pub trait DocumentHost {
    /// Applies one journal batch, already encoded by oxreact-dom.
    fn flush(&mut self, journal: &[u8]) -> Result<Flushed, HostError>;

    /// Answers one synchronous read: geometry, computed style, selectors or
    /// hit testing. Script flushes its journal before it asks.
    fn query(&mut self, query: Query<'_>) -> Result<QueryValue, HostError>;
}

/// Where a reported failure is attributed, and what its `ErrorEvent.message`
/// says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Located {
    /// Such as `Uncaught TypeError: x is not a function`.
    pub message: String,
    /// Script URL, or empty when unknown.
    pub filename: String,
    /// 1-based, or 0 when unknown.
    pub line: u32,
    /// 1-based, or 0 when unknown.
    pub column: u32,
}

impl Located {
    /// The report a sink receives once the page's listeners ran.
    pub fn report(
        &self,
        kind: ScriptErrorKind,
        realm: ScriptErrorRealm,
        stack: Option<&str>,
        default_prevented: bool,
    ) -> ScriptErrorReport {
        ScriptErrorReport {
            kind,
            realm,
            message: self.message.clone(),
            filename: self.filename.clone(),
            line: self.line,
            column: self.column,
            stack: stack.map(|stack| clip_stack(stack).to_owned()),
            default_prevented,
        }
    }
}

/// The `ErrorEvent.message` of a failure whose thrown value prints as
/// `detail`, as Chromium words it.
pub fn uncaught_message(kind: ScriptErrorKind, detail: &str) -> String {
    match kind {
        ScriptErrorKind::Uncaught => format!("Uncaught {detail}"),
        ScriptErrorKind::UnhandledRejection => format!("Uncaught (in promise) {detail}"),
    }
}

/// `stack` cut to [`ScriptErrorReport::MAX_STACK`] bytes on a character
/// boundary.
pub fn clip_stack(stack: &str) -> &str {
    let mut end = stack.len().min(ScriptErrorReport::MAX_STACK);
    while !stack.is_char_boundary(end) {
        end -= 1;
    }
    &stack[..end]
}

/// The packet kind oxreact-dom's `Worker` fires for a message the receiving
/// realm could not deserialize.
pub const WORKER_MESSAGE_ERROR: &str = "messageerror";

/// What a worker thread tells the realm that started it, in order.
#[derive(Debug, PartialEq, Eq)]
pub enum WorkerReport<M> {
    /// A message the worker posted, in the engine's clone format.
    Message(M),
    /// An uncaught exception the worker's own `error` listeners did not
    /// cancel. The parent fires `error` at the `Worker` object.
    Error(Located),
    /// The script did not load, or a module did not parse or link.
    Failed,
    /// The worker's thread is ending. Always the last report.
    Closed,
}

impl<M> WorkerReport<M> {
    /// The packet kind oxreact-dom's `Worker` dispatches on.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Message(_) => "message",
            Self::Error(_) => "error",
            Self::Failed => "failed",
            Self::Closed => "closed",
        }
    }
}

/// Why a structured clone failed. Script sees a [`CloneError::NAME`]
/// exception with this text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneError {
    /// The transfer list held something other than an `ArrayBuffer`.
    NotTransferable,
    /// A buffer in the transfer list was detached, cannot be detached or was
    /// listed twice.
    InvalidTransfer,
    /// The engine's serializer refused a value, with its own message.
    Uncloneable(String),
}

impl CloneError {
    /// The `name` of the exception script sees.
    pub const NAME: &'static str = "DataCloneError";
}

impl fmt::Display for CloneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotTransferable => formatter.write_str("Only ArrayBuffers can be transferred"),
            Self::InvalidTransfer => formatter.write_str("Invalid or duplicate transferable"),
            Self::Uncloneable(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for CloneError {}

/// One entry of a `transfer` list, as the engine sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer<B> {
    Buffer {
        buffer: B,
        detached: bool,
        detachable: bool,
    },
    /// Anything that is not an `ArrayBuffer`, or an entry that could not be
    /// read.
    Other,
}

/// Checks a transfer list in order and returns its buffers. Nothing may be
/// detached until the whole list, and the value itself, serialized.
pub fn check_transfers<B: PartialEq>(
    list: impl IntoIterator<Item = Transfer<B>>,
) -> Result<Vec<B>, CloneError> {
    let mut buffers = Vec::new();
    for entry in list {
        let Transfer::Buffer {
            buffer,
            detached,
            detachable,
        } = entry
        else {
            return Err(CloneError::NotTransferable);
        };
        if detached || !detachable || buffers.contains(&buffer) {
            return Err(CloneError::InvalidTransfer);
        }
        buffers.push(buffer);
    }
    Ok(buffers)
}

/// Why the host refused to resolve or provide a module or worker script.
/// The text is the message of the `TypeError` the import rejects with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleError {
    /// A bare specifier. There is no import map to resolve it.
    Bare(String),
    /// An import with attributes. Packs carry JavaScript modules only.
    Attributes,
    /// The specifier does not form a URL against its base.
    InvalidUrl { specifier: String, reason: String },
    /// The URL leaves its pack: another origin or scheme, a host on a
    /// runtime URL, or credentials.
    Outside(String),
    /// A pack URL whose path has an encoded `/` or `\`.
    EncodedSeparator(String),
    /// A pack URL whose path is not UTF-8 once decoded.
    InvalidEncoding(String),
    /// A pack path that is not normalized.
    InvalidPath(String),
    /// No packed script at this URL.
    Missing(String),
    /// No blob in the registry at this `blob:` URL.
    MissingBlob(String),
    /// No module of the DOM runtime at this path.
    MissingRuntime(String),
    /// A `data:` URL that does not decode.
    InvalidData(String),
    /// A packed asset at this path whose MIME type is not JavaScript.
    NotJavaScript { path: String, mime: String },
    /// The pack could not be read at this path.
    Unreadable { path: String, reason: String },
    /// The importing realm's frame was removed.
    Detached,
}

impl fmt::Display for ModuleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bare(specifier) => write!(formatter, "unresolved bare specifier {specifier:?}"),
            Self::Attributes => {
                formatter.write_str("packed JavaScript modules do not accept import attributes")
            }
            Self::InvalidUrl { specifier, reason } => {
                write!(formatter, "invalid module URL {specifier:?}: {reason}")
            }
            Self::Outside(url) => write!(formatter, "module URL is outside its pack: {url}"),
            Self::EncodedSeparator(url) => {
                write!(formatter, "encoded separator in script URL {url}")
            }
            Self::InvalidEncoding(url) => write!(formatter, "invalid UTF-8 in script URL {url}"),
            Self::InvalidPath(path) => write!(formatter, "invalid script path {path}"),
            Self::Missing(url) => write!(formatter, "missing packed script {url}"),
            Self::MissingBlob(url) => write!(formatter, "missing blob script {url}"),
            Self::MissingRuntime(path) => {
                write!(formatter, "missing oxreact-dom runtime module {path}")
            }
            Self::InvalidData(url) => write!(formatter, "invalid data script {url}"),
            Self::NotJavaScript { path, mime } => {
                write!(formatter, "packed script {path} has MIME {mime}")
            }
            Self::Unreadable { path, reason } => {
                write!(formatter, "packed script {path}: {reason}")
            }
            Self::Detached => formatter.write_str("document has been removed"),
        }
    }
}

impl std::error::Error for ModuleError {}

/// The host's half of module loading: which URL a specifier names and what
/// source text is there. The engine calls it for static imports, dynamic
/// imports and worker entries, and compiles, links and evaluates the result
/// itself.
pub trait ModuleHost {
    /// The URL type the host resolves to, such as `url::Url`.
    type Url;

    /// Resolves `specifier` against `base`: the importing module's URL, or
    /// the document's base URL for a script.
    fn resolve(&self, base: &Self::Url, specifier: &str) -> Result<Self::Url, ModuleError>;

    /// The source text at a resolved URL.
    fn fetch(&self, url: &Self::Url) -> Result<String, ModuleError>;
}

/// Checks that every engine's implementation of this contract must pass.
/// Each engine's own tests run them against a real realm, so a difference
/// between engines shows up as a failing case rather than in an app.
pub mod conformance {
    use super::{Abrupt, Evaluate, Interrupt, ModuleError, ModuleHost};
    use std::{sync::Arc, thread, time::Duration};

    /// What [`Evaluate::evaluate_json`] must return for a case.
    #[derive(Clone, Copy, Debug)]
    pub enum Expect {
        /// The completion value's `JSON.stringify`.
        Json(&'static str),
        /// No value: `undefined`, or a value `JSON.stringify` skips.
        Undefined,
        /// An exception whose text starts with `prefix`, on `line` when it is
        /// not 0.
        Threw { prefix: &'static str, line: u32 },
    }

    /// One evaluation case.
    #[derive(Clone, Copy, Debug)]
    pub struct Case {
        pub name: &'static str,
        pub source: &'static str,
        pub expect: Expect,
    }

    pub const EVALUATION: &[Case] = &[
        Case {
            name: "object",
            source: "({ a: [1, 'x'], b: null, c: undefined })",
            expect: Expect::Json(r#"{"a":[1,"x"],"b":null}"#),
        },
        Case {
            name: "number",
            source: "40 + 2",
            expect: Expect::Json("42"),
        },
        Case {
            name: "lone surrogate",
            source: "'\\ud800'",
            expect: Expect::Json(r#""\ud800""#),
        },
        Case {
            name: "undefined",
            source: "void 0",
            expect: Expect::Undefined,
        },
        Case {
            name: "function",
            source: "(function f() {})",
            expect: Expect::Undefined,
        },
        Case {
            name: "error object",
            source: "\n  throw new RangeError('far')",
            expect: Expect::Threw {
                prefix: "RangeError: far",
                line: 2,
            },
        },
        Case {
            name: "thrown string",
            source: "\n\nthrow 'plain'",
            expect: Expect::Threw {
                prefix: "plain",
                line: 3,
            },
        },
        Case {
            name: "syntax error",
            source: "let = ;",
            expect: Expect::Threw {
                prefix: "SyntaxError",
                line: 0,
            },
        },
        Case {
            name: "cyclic value",
            source: "const a = {}; a.a = a; a",
            expect: Expect::Threw {
                prefix: "TypeError",
                line: 0,
            },
        },
    ];

    fn check(case: &Case, result: &Result<Option<String>, Abrupt>) -> Result<(), String> {
        let matches = match (case.expect, result) {
            (Expect::Json(json), Ok(Some(value))) => value == json,
            (Expect::Undefined, Ok(None)) => true,
            (Expect::Threw { prefix, line }, Err(Abrupt::Threw(exception))) => {
                exception.text.starts_with(prefix) && (line == 0 || exception.line == line)
            }
            _ => false,
        };
        if matches {
            Ok(())
        } else {
            Err(format!(
                "{}: expected {:?}, got {result:?}",
                case.name, case.expect
            ))
        }
    }

    /// Runs [`EVALUATION`], with `url` as the script name. Returns the
    /// failures.
    pub fn evaluation<R: Evaluate + ?Sized>(realm: &mut R, url: &str) -> Vec<String> {
        EVALUATION
            .iter()
            .filter_map(|case| check(case, &realm.evaluate_json(url, case.source)).err())
            .collect()
    }

    /// Promise jobs, including the ones jobs queue, run at a checkpoint and
    /// never during evaluation. Returns the failures.
    pub fn jobs<R: Evaluate + ?Sized>(realm: &mut R) -> Vec<String> {
        let mut failures = Vec::new();
        let mut expect =
            |realm: &mut R, source: &str, json: &str| match realm.evaluate_json("<jobs>", source) {
                Ok(Some(value)) if value == json => {}
                other => failures.push(format!("{source}: expected {json}, got {other:?}")),
            };
        expect(
            realm,
            "globalThis.order = []; \
             Promise.resolve().then(() => order.push(1)).then(() => order.push(3)); \
             Promise.resolve().then(() => order.push(2)); \
             order",
            "[]",
        );
        expect(realm, "order", "[]");
        realm.checkpoint();
        expect(realm, "order", "[1,2,3]");
        failures
    }

    /// `Interrupt::terminate` from another thread stops a running script, a
    /// termination requested while idle stops the next script, even one with
    /// no loop or call, and the realm works again after `resume`. Returns the
    /// failures.
    pub fn termination<R: Evaluate + ?Sized>(
        realm: &mut R,
        interrupt: Arc<dyn Interrupt>,
    ) -> Vec<String> {
        let mut failures = Vec::new();
        let mut expect = |realm: &mut R, source: &str, expected: Result<Option<String>, Abrupt>| {
            let result = realm.evaluate_json("<termination>", source);
            if result != expected {
                failures.push(format!("{source}: expected {expected:?}, got {result:?}"));
            }
        };
        let stopper = Arc::clone(&interrupt);
        let watchdog = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            stopper.terminate();
        });
        expect(realm, "for (;;) {}", Err(Abrupt::Terminated));
        watchdog.join().unwrap();
        interrupt.resume();
        expect(realm, "2", Ok(Some("2".into())));
        interrupt.terminate();
        expect(realm, "3", Err(Abrupt::Terminated));
        interrupt.resume();
        expect(realm, "4", Ok(Some("4".into())));
        failures
    }

    /// How a specifier must resolve.
    #[derive(Clone, Copy, Debug)]
    pub enum Resolves {
        /// To this URL.
        To(&'static str),
        /// To [`ModuleError::Bare`] naming the specifier.
        Bare,
        /// To [`ModuleError::Outside`] naming the URL, which in these cases
        /// is the specifier itself.
        Outside,
    }

    /// `(base, specifier, expected)` cases every [`ModuleHost`] for a pack
    /// must agree on.
    pub const RESOLUTION: &[(&str, &str, Resolves)] = &[
        (
            "http://oxreact.invalid/src/main.js",
            "./a.js",
            Resolves::To("http://oxreact.invalid/src/a.js"),
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "../lib/b.js",
            Resolves::To("http://oxreact.invalid/lib/b.js"),
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "/c.js?v=1#top",
            Resolves::To("http://oxreact.invalid/c.js?v=1#top"),
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "?q",
            Resolves::To("http://oxreact.invalid/src/main.js?q"),
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "http://oxreact.invalid/d.js",
            Resolves::To("http://oxreact.invalid/d.js"),
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "react",
            Resolves::Bare,
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "src/a.js",
            Resolves::Bare,
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "https://cdn.example/x.js",
            Resolves::Outside,
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "http://user:secret@oxreact.invalid/x.js",
            Resolves::Outside,
        ),
        (
            "http://oxreact.invalid/src/main.js",
            "oxreact-runtime:///dom.js",
            Resolves::Outside,
        ),
        (
            "oxreact-runtime:///index.js",
            "./events.js",
            Resolves::To("oxreact-runtime:///events.js"),
        ),
        (
            "oxreact-runtime:///index.js",
            "http://oxreact.invalid/a.js",
            Resolves::Outside,
        ),
        (
            "oxreact-runtime:///index.js",
            "oxreact-runtime://host/a.js",
            Resolves::Outside,
        ),
    ];

    /// Runs [`RESOLUTION`] against `host`, which parses a base with `parse`
    /// and prints a URL with `print`. Returns the failures.
    pub fn resolution<H: ModuleHost>(
        host: &H,
        parse: impl Fn(&str) -> H::Url,
        print: impl Fn(&H::Url) -> String,
    ) -> Vec<String> {
        let mut failures = Vec::new();
        for &(base, specifier, expected) in RESOLUTION {
            let result = host.resolve(&parse(base), specifier).map(|url| print(&url));
            let matches = match (expected, &result) {
                (Resolves::To(url), Ok(resolved)) => resolved == url,
                (Resolves::Bare, Err(error)) => *error == ModuleError::Bare(specifier.into()),
                (Resolves::Outside, Err(error)) => *error == ModuleError::Outside(specifier.into()),
                _ => false,
            };
            if !matches {
                failures.push(format!(
                    "{specifier} from {base}: expected {expected:?}, got {result:?}"
                ));
            }
        }
        failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A realm that records the turn and treats each callback as a label.
    #[derive(Default)]
    struct Recorder {
        now: f64,
        tasks: TaskQueue<&'static str>,
        log: Vec<String>,
        failing: Vec<&'static str>,
        detach_after: Option<&'static str>,
        attached: bool,
    }

    impl Jobs for Recorder {
        fn run_jobs(&mut self) -> bool {
            self.log.push("checkpoint".into());
            true
        }

        fn notify_rejections(&mut self) -> bool {
            false
        }

        fn is_attached(&mut self) -> bool {
            self.attached
        }
    }

    impl TurnRealm for Recorder {
        type Callback = &'static str;

        fn now_and_tasks(&mut self) -> (f64, &mut TaskQueue<&'static str>) {
            (self.now, &mut self.tasks)
        }

        fn invoke(&mut self, invocation: Invocation<&'static str>) -> bool {
            let name = match invocation {
                Invocation::FireTimer => "timer",
                Invocation::Callback(name) => name,
            };
            self.log.push(name.into());
            if self.detach_after == Some(name) {
                self.attached = false;
            }
            !self.failing.contains(&name)
        }
    }

    fn recorder() -> Recorder {
        Recorder {
            attached: true,
            ..Recorder::default()
        }
    }

    #[test]
    fn timer_armed_before_a_post_runs_first_and_rearming_keeps_its_place() {
        let mut queue = TaskQueue::default();
        queue.arm_timer(Some(5.0));
        queue.post(5.0, "a", None);
        queue.arm_timer(Some(5.0));
        assert_eq!(
            queue.next(4.0),
            Some(Task::Posted {
                callback: "a",
                after_jobs: None
            })
        );
        queue.post(5.0, "b", None);
        assert_eq!(queue.next(5.0), Some(Task::Timer));
        assert_eq!(
            queue.next(5.0),
            Some(Task::Posted {
                callback: "b",
                after_jobs: None
            })
        );
        assert_eq!(queue.next(5.0), None);
    }

    #[test]
    fn a_post_ready_before_the_timer_deadline_runs_first() {
        let mut queue = TaskQueue::default();
        queue.arm_timer(Some(5.0));
        queue.post(4.0, "a", None);
        assert_eq!(
            queue.next(5.0),
            Some(Task::Posted {
                callback: "a",
                after_jobs: None
            })
        );
        assert_eq!(queue.next(5.0), Some(Task::Timer));
    }

    #[test]
    fn timer_armed_after_a_post_waits_behind_it() {
        let mut queue = TaskQueue::default();
        queue.post(0.0, "a", None);
        queue.arm_timer(Some(0.0));
        assert_eq!(queue.timer_deadline(), Some(0.0));
        assert_eq!(
            queue.next(1.0),
            Some(Task::Posted {
                callback: "a",
                after_jobs: None
            })
        );
        assert_eq!(queue.next(1.0), Some(Task::Timer));
        assert_eq!(queue.timer_deadline(), None);
    }

    #[test]
    fn a_new_deadline_takes_a_new_place() {
        let mut queue = TaskQueue::default();
        queue.arm_timer(Some(1.0));
        queue.post(0.0, "a", None);
        queue.arm_timer(Some(0.5));
        assert_eq!(
            queue.next(2.0),
            Some(Task::Posted {
                callback: "a",
                after_jobs: None
            })
        );
        queue.arm_timer(None);
        assert_eq!(queue.next(2.0), None);
        assert!(!queue.has_posted());
    }

    #[test]
    fn each_task_gets_its_checkpoint_and_follow_up_only_after_completing() {
        let mut realm = recorder();
        realm.failing.push("b");
        realm.tasks.post(0.0, "a", Some("after a"));
        realm.tasks.post(0.0, "b", Some("after b"));
        realm.tasks.arm_timer(Some(0.0));
        assert_eq!(run_ready(&mut realm, 1.0, 10), 3);
        assert_eq!(
            realm.log,
            [
                "a",
                "checkpoint",
                "after a",
                "b",
                "checkpoint",
                "timer",
                "checkpoint"
            ]
        );
    }

    #[test]
    fn the_turn_stops_at_the_budget_the_deadline_and_detachment() {
        let mut realm = recorder();
        for name in ["a", "b", "c"] {
            realm.tasks.post(0.0, name, None);
        }
        assert_eq!(run_ready(&mut realm, 1.0, 1), 1);
        realm.now = 1.0;
        assert_eq!(run_ready(&mut realm, 1.0, 10), 0);
        realm.now = 0.0;
        realm.detach_after = Some("b");
        realm.tasks.post(0.0, "d", Some("never"));
        assert_eq!(run_ready(&mut realm, 1.0, 10), 1);
        assert_eq!(realm.log, ["a", "checkpoint", "b", "checkpoint"]);
        assert!(realm.tasks.has_posted());
    }

    #[test]
    fn a_detached_realm_skips_the_follow_up() {
        let mut realm = recorder();
        realm.detach_after = Some("a");
        realm.tasks.post(0.0, "a", Some("after"));
        assert_eq!(run_ready(&mut realm, 1.0, 10), 1);
        assert_eq!(realm.log, ["a", "checkpoint"]);
    }

    #[test]
    fn abrupt_completions_print_as_the_runner_reported_them() {
        let threw = Abrupt::Threw(Exception {
            text: "Error: boom".into(),
            ..Exception::default()
        });
        assert_eq!(threw.to_string(), "Error: boom");
        assert_eq!(Abrupt::Terminated.to_string(), "execution stopped");
    }

    /// Jobs whose rejection listeners reject `rejecting` more times, and
    /// whose engine has `ready` tasks.
    #[derive(Default)]
    struct Rounds {
        rejecting: usize,
        terminated_after: Option<usize>,
        ready: usize,
        log: Vec<&'static str>,
    }

    impl Jobs for Rounds {
        fn run_jobs(&mut self) -> bool {
            self.log.push("jobs");
            let runs = self.log.iter().filter(|entry| **entry == "jobs").count();
            self.terminated_after.is_none_or(|limit| runs <= limit)
        }

        fn notify_rejections(&mut self) -> bool {
            self.log.push("notify");
            self.rejecting.checked_sub(1).is_some_and(|left| {
                self.rejecting = left;
                true
            })
        }

        fn is_attached(&mut self) -> bool {
            true
        }
    }

    impl EngineTasks for Rounds {
        fn run_engine_task(&mut self) -> bool {
            self.ready.checked_sub(1).is_some_and(|left| {
                self.ready = left;
                self.log.push("task");
                true
            })
        }
    }

    fn count(log: &[&str], entry: &str) -> usize {
        log.iter().filter(|logged| **logged == entry).count()
    }

    #[test]
    fn a_checkpoint_repeats_while_listeners_reject_and_stops_at_the_bound() {
        let mut quiet = Rounds::default();
        quiet.checkpoint();
        assert_eq!(quiet.log, ["jobs", "notify"]);

        let mut twice = Rounds {
            rejecting: 2,
            ..Rounds::default()
        };
        twice.checkpoint();
        assert_eq!(
            twice.log,
            ["jobs", "notify", "jobs", "notify", "jobs", "notify"]
        );

        let mut endless = Rounds {
            rejecting: usize::MAX,
            ..Rounds::default()
        };
        endless.checkpoint();
        assert_eq!(count(&endless.log, "jobs"), CHECKPOINT_ROUNDS);
        assert_eq!(count(&endless.log, "notify"), CHECKPOINT_ROUNDS);
    }

    #[test]
    fn a_terminated_job_run_ends_the_checkpoint_before_notifying() {
        let mut stopped = Rounds {
            rejecting: usize::MAX,
            terminated_after: Some(1),
            ..Rounds::default()
        };
        stopped.checkpoint();
        assert_eq!(stopped.log, ["jobs", "notify", "jobs"]);
    }

    #[test]
    fn engine_tasks_each_get_a_checkpoint_and_stop_at_the_budget_or_the_deadline() {
        let mut idle = Rounds::default();
        assert_eq!(run_engine_tasks(&mut idle, 8, || false), 0);
        assert!(idle.log.is_empty());

        let mut ready = Rounds {
            ready: 5,
            ..Rounds::default()
        };
        assert_eq!(run_engine_tasks(&mut ready, 3, || false), 3);
        assert_eq!(
            ready.log,
            [
                "task", "jobs", "notify", "task", "jobs", "notify", "task", "jobs", "notify"
            ]
        );

        let mut late = Rounds {
            ready: 5,
            ..Rounds::default()
        };
        assert_eq!(run_engine_tasks(&mut late, 8, || true), 1);
        assert_eq!(late.log, ["task", "jobs", "notify"]);
    }

    #[test]
    fn transfer_lists_are_checked_whole_and_in_order() {
        let buffer = |id, detached, detachable| Transfer::Buffer {
            buffer: id,
            detached,
            detachable,
        };
        assert_eq!(check_transfers::<u8>([]), Ok(vec![]));
        assert_eq!(
            check_transfers([buffer(1, false, true), buffer(2, false, true)]),
            Ok(vec![1, 2])
        );
        assert_eq!(
            check_transfers([
                buffer(1, false, true),
                Transfer::Other,
                buffer(1, false, true)
            ]),
            Err(CloneError::NotTransferable)
        );
        for list in [
            vec![buffer(1, true, true)],
            vec![buffer(1, false, false)],
            vec![buffer(1, false, true), buffer(1, false, true)],
        ] {
            assert_eq!(check_transfers(list), Err(CloneError::InvalidTransfer));
        }
        assert_eq!(
            CloneError::NotTransferable.to_string(),
            "Only ArrayBuffers can be transferred"
        );
        assert_eq!(
            CloneError::InvalidTransfer.to_string(),
            "Invalid or duplicate transferable"
        );
        assert_eq!(CloneError::NAME, "DataCloneError");
    }

    #[test]
    fn reports_carry_the_location_and_a_stack_cut_on_a_character() {
        assert_eq!(
            uncaught_message(ScriptErrorKind::Uncaught, "Error: x"),
            "Uncaught Error: x"
        );
        assert_eq!(
            uncaught_message(ScriptErrorKind::UnhandledRejection, "1"),
            "Uncaught (in promise) 1"
        );
        let limit = ScriptErrorReport::MAX_STACK;
        let long = format!("{}é", "a".repeat(limit - 1));
        assert_eq!(clip_stack(&long).len(), limit - 1);
        assert_eq!(clip_stack("short"), "short");
        let located = Located {
            message: "Uncaught Error: x".into(),
            filename: "http://oxreact.invalid/a.js".into(),
            line: 3,
            column: 7,
        };
        let report = located.report(
            ScriptErrorKind::Uncaught,
            ScriptErrorRealm::Worker,
            Some(&long),
            true,
        );
        assert_eq!(report.message, located.message);
        assert_eq!(report.filename, located.filename);
        assert_eq!((report.line, report.column), (3, 7));
        assert_eq!(report.realm, ScriptErrorRealm::Worker);
        assert_eq!(report.stack.as_deref().map(str::len), Some(limit - 1));
        assert!(report.default_prevented);
    }

    #[test]
    fn worker_reports_name_the_packets_oxreact_dom_dispatches() {
        let reports: [WorkerReport<()>; 4] = [
            WorkerReport::Message(()),
            WorkerReport::Error(Located::default()),
            WorkerReport::Failed,
            WorkerReport::Closed,
        ];
        let kinds = reports.map(|report| report.kind());
        assert_eq!(kinds, ["message", "error", "failed", "closed"]);
        assert_eq!(WORKER_MESSAGE_ERROR, "messageerror");
    }

    #[test]
    fn module_errors_print_the_messages_imports_reject_with() {
        let cases = [
            (
                ModuleError::Bare("react".into()),
                r#"unresolved bare specifier "react""#,
            ),
            (
                ModuleError::Attributes,
                "packed JavaScript modules do not accept import attributes",
            ),
            (
                ModuleError::Outside("https://cdn.example/x.js".into()),
                "module URL is outside its pack: https://cdn.example/x.js",
            ),
            (
                ModuleError::NotJavaScript {
                    path: "/a.css".into(),
                    mime: "text/css".into(),
                },
                "packed script /a.css has MIME text/css",
            ),
            (ModuleError::Detached, "document has been removed"),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }
}
