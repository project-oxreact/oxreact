// SPDX-License-Identifier: MIT

//! The engine-neutral boundary between one JavaScript realm and the host.
//!
//! This module states what the document thread needs from a JavaScript
//! engine without naming one. It depends on `std` and `oxreact-types` only,
//! so a crate that embeds another engine can implement the same contract
//! without linking V8. [`crate::v8_realm`] implements it for V8, and the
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
//! - **Termination.** [`Interrupt::terminate`] stops running script at the
//!   next safe point. Until [`Interrupt::resume`], every call returns early,
//!   evaluation yields [`Abrupt::Terminated`], and nothing is reported to the
//!   page. Shutdown terminates first and then lets the trusted storage drains
//!   run after a resume, under a watchdog that terminates again.
//! - **Jobs.** Promise jobs run only at a checkpoint the host requests: after
//!   each task callback, after each script, and after host evaluation. A
//!   checkpoint drains the job queue and then fires `unhandledrejection` for
//!   promises still unhandled, as HTML's microtask checkpoint does.
//! - **Host calls.** Journal flushes and synchronous reads reach the host
//!   through [`DocumentHost`], one call per batch or read, never per DOM
//!   write. The engine lends the journal bytes for the duration of the call.
//!   The host never runs script during a host call and never keeps the borrow.

use std::{collections::VecDeque, fmt};

use oxreact_types::{
    engine::{Query, QueryValue},
    pack::ScriptKind,
};

/// Bumped when a rule above or an operation's meaning changes.
pub const CONTRACT_VERSION: u32 = 1;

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

/// The job queue and liveness of a realm.
pub trait Jobs {
    /// Performs a checkpoint: runs promise jobs until none is queued, then
    /// fires `unhandledrejection` for promises still unhandled, repeating a
    /// bounded number of times while those listeners reject more promises.
    fn checkpoint(&mut self);

    /// Whether the realm can still take work. A realm whose frame was removed
    /// stops running tasks even while the host still holds it.
    fn is_attached(&mut self) -> bool;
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

/// Script evaluation in one realm.
pub trait ScriptRealm: Jobs {
    /// A rooted handle to a module evaluation that has not settled yet.
    type Pending;

    /// Evaluates a classic script for the host, named `url` in stack traces.
    /// Returns `JSON.stringify` of the completion value, or `None` when the
    /// value is `undefined`. Reports nothing to the page.
    fn evaluate_json(&mut self, url: &str, source: &str) -> Result<Option<String>, Abrupt>;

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
        fn checkpoint(&mut self) {
            self.log.push("checkpoint".into());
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
}
