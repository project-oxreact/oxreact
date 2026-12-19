// SPDX-License-Identifier: MIT

//! Document-thread task turns for V8. The clock and frame deadlines are host inputs.
//!
//! The queue and the turn itself are engine-neutral ([`crate::realm`]); this
//! module binds them to oxreact-dom's timing module in a V8 context.

use std::fmt;

use v8::{Function, Global, Local, Object, PinScope, Value};

use crate::{
    context_slots::ContextSlots,
    realm::{Invocation, Jobs, TaskQueue, TurnRealm},
    v8_realm::V8Realm,
};

#[derive(Debug)]
pub enum TaskError {
    Setup(&'static str),
    JavaScript(String),
}

impl fmt::Display for TaskError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(message) => formatter.write_str(message),
            Self::JavaScript(message) => write!(formatter, "JavaScript task failed: {message}"),
        }
    }
}

impl std::error::Error for TaskError {}

struct Queue {
    clock: Box<dyn Fn() -> f64>,
    tasks: TaskQueue<Global<Function>>,
}

/// Returns the private host object used by oxreact-dom's timing module. Its
/// clock uses monotonic milliseconds from the realm origin.
pub fn install_task_host<'s>(
    scope: &mut PinScope<'s, '_>,
    clock: impl Fn() -> f64 + 'static,
) -> Result<Local<'s, Object>, TaskError> {
    if scope.context_slot::<Queue>().is_some() {
        return Err(TaskError::Setup("timing host already installed"));
    }
    scope.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
    let host = Object::new(scope);
    let bindings = [
        ("now", Function::new(scope, now)),
        ("armTimer", Function::new(scope, arm_timer)),
        ("queueMicrotask", Function::new(scope, queue_microtask)),
        ("postTask", Function::new(scope, post_task)),
        (
            "cloneMessage",
            Function::new(scope, crate::clone_value::clone_message),
        ),
    ];
    for (name, callback) in bindings {
        let key = v8::String::new(scope, name).ok_or(TaskError::Setup("timing binding name"))?;
        let callback = callback.ok_or(TaskError::Setup("timing binding callback"))?;
        if host.set(scope, key.into(), callback.into()) != Some(true) {
            return Err(TaskError::Setup("could not install timing binding"));
        }
    }
    scope.set_context_slot(Queue {
        clock: Box::new(clock),
        tasks: TaskQueue::default(),
    });
    Ok(host)
}

fn now(
    scope: &mut PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let value = (scope.context_slot::<Queue>().unwrap().clock)();
    result.set_double(value);
}

fn arm_timer(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let value = args.get(0);
    let deadline = if value.is_null() {
        None
    } else if let Ok(deadline) = Local::<v8::Number>::try_from(value)
        && deadline.value().is_finite()
        && deadline.value() >= 0.0
    {
        Some(deadline.value())
    } else {
        throw_type_error(
            scope,
            "Timer deadline must be a finite nonnegative number or null",
        );
        return;
    };
    let queue = scope.context_slot_mut::<Queue>().unwrap();
    queue.tasks.arm_timer(deadline);
}

fn queue_microtask(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    if let Ok(callback) = Local::<Function>::try_from(args.get(0)) {
        scope.enqueue_microtask(callback);
    } else {
        throw_type_error(scope, "queueMicrotask requires a function");
    }
}

fn post_task(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let Ok(callback) = Local::<Function>::try_from(args.get(0)) else {
        throw_type_error(scope, "postTask requires a function");
        return;
    };
    let callback = Global::new(scope, callback);
    let after_microtasks = Local::<Function>::try_from(args.get(1))
        .ok()
        .map(|function| Global::new(scope, function));
    enqueue_posted(scope, callback, after_microtasks);
}

pub(crate) fn enqueue_posted(
    scope: &mut PinScope,
    callback: Global<Function>,
    after_microtasks: Option<Global<Function>>,
) {
    let queue = scope.context_slot_mut::<Queue>().unwrap();
    let ready_at = (queue.clock)();
    queue.tasks.post(ready_at, callback, after_microtasks);
}

fn throw_type_error(scope: &mut PinScope<'_, '_>, message: &str) {
    if let Some(message) = v8::String::new(scope, message) {
        let error = v8::Exception::type_error(scope, message);
        scope.throw_exception(error);
    }
}

/// The longest idle period, as the requestIdleCallback standard bounds it.
pub const MAX_IDLE_PERIOD_MS: f64 = 50.0;

/// The JS functions that select a timer, the next callback in a frame's rAF
/// snapshot, or the next callback of an idle period.
#[derive(Debug)]
pub struct TaskLoop {
    fire_timer: Global<Function>,
    begin_frame: Global<Function>,
    has_animation: Global<Function>,
    next_animation: Global<Function>,
    idle_wakeup: Global<Function>,
    begin_idle: Global<Function>,
    next_idle: Global<Function>,
}

impl TaskLoop {
    /// Uses the callbacks returned by oxreact-dom's installTiming in the document realm.
    pub fn new(scope: &mut PinScope<'_, '_>, timing: Local<'_, Object>) -> Result<Self, TaskError> {
        if scope.context_slot::<Queue>().is_none() {
            return Err(TaskError::Setup("install the timing host first"));
        }
        Ok(Self {
            fire_timer: binding(scope, timing, "fireTimer")?,
            begin_frame: binding(scope, timing, "beginFrame")?,
            has_animation: binding(scope, timing, "hasAnimationCallbacks")?,
            next_animation: binding(scope, timing, "nextAnimation")?,
            idle_wakeup: binding(scope, timing, "idleWakeup")?,
            begin_idle: binding(scope, timing, "beginIdle")?,
            next_idle: binding(scope, timing, "nextIdle")?,
        })
    }

    pub fn checkpoint_after_startup(&self, scope: &mut PinScope<'_, '_>) {
        V8Realm::new(scope).checkpoint();
    }

    /// The next wakeup for hosts with no immediate posted work.
    pub fn next_timer_deadline(&self, scope: &mut PinScope<'_, '_>) -> Option<f64> {
        scope
            .context_slot::<Queue>()
            .unwrap()
            .tasks
            .timer_deadline()
    }

    pub fn has_posted_tasks(&self, scope: &mut PinScope<'_, '_>) -> bool {
        scope.context_slot::<Queue>().unwrap().tasks.has_posted()
    }

    /// When the next idle period may start, while idle callbacks wait for one.
    pub fn idle_wakeup(&self, scope: &mut PinScope<'_, '_>) -> Option<f64> {
        let wakeup = Local::new(scope, &self.idle_wakeup);
        let value = call(scope, wakeup, &[]).ok()?;
        value
            .is_number()
            .then(|| value.number_value(scope))
            .flatten()
    }

    /// Runs an idle period if one is due and no task is ready. The period ends
    /// at the next timer, after `budget_ms`, or after MAX_IDLE_PERIOD_MS.
    /// Each callback and its microtask checkpoint complete before the deadline
    /// is checked again, as for timers.
    pub fn run_idle(&self, scope: &mut PinScope<'_, '_>, budget_ms: f64) -> Result<(), TaskError> {
        let Some(start) = self.idle_wakeup(scope) else {
            return Ok(());
        };
        let queue = scope.context_slot::<Queue>().unwrap();
        let now = (queue.clock)();
        let timer = queue.tasks.timer_deadline();
        if start > now || queue.tasks.has_posted() || timer.is_some_and(|deadline| deadline <= now)
        {
            return Ok(());
        }
        let period = now + budget_ms.min(MAX_IDLE_PERIOD_MS);
        let deadline = timer.map_or(period, |timer| timer.min(period));
        let begin = Local::new(scope, &self.begin_idle);
        let deadline = v8::Number::new(scope, deadline);
        call(scope, begin, &[deadline.into()])?;
        let next = Local::new(scope, &self.next_idle);
        while crate::v8_realm::is_attached(scope)
            && let Ok(callback) = Local::<Function>::try_from(call(scope, next, &[])?)
        {
            crate::errors::call_reporting(scope, callback, &[]);
            V8Realm::new(scope).checkpoint();
        }
        Ok(())
    }

    pub(crate) fn has_animation_callbacks(&self, scope: &mut PinScope<'_, '_>) -> bool {
        let has_animation = Local::new(scope, &self.has_animation);
        call(scope, has_animation, &[]).is_ok_and(|value| value.is_true())
    }

    /// Runs a bounded turn, including when no frame tick is pending.
    /// A callback and its checkpoint complete before checking the budget again.
    pub fn run_ready(
        &self,
        scope: &mut PinScope<'_, '_>,
        deadline_ms: f64,
        max_tasks: usize,
    ) -> Result<usize, TaskError> {
        Ok(self.run_ready_with(scope, deadline_ms, max_tasks, &mut report_failures()))
    }

    /// Like `run_ready`, but `invoke` calls each callback and reports its
    /// exception, returning whether it completed. A worker reports uncaught
    /// exceptions as ErrorEvents with their script location.
    pub(crate) fn run_ready_with(
        &self,
        scope: &mut PinScope<'_, '_>,
        deadline_ms: f64,
        max_tasks: usize,
        invoke: &mut Invoke<'_>,
    ) -> usize {
        crate::realm::run_ready(
            &mut V8Turn {
                scope,
                fire_timer: &self.fire_timer,
                invoke,
                attached: None,
            },
            deadline_ms,
            max_tasks,
        )
    }

    /// Runs the frame's task turn and then the rAF snapshot at the tick timestamp.
    pub fn run_frame(
        &self,
        scope: &mut PinScope<'_, '_>,
        vsync_ms: f64,
        deadline_ms: f64,
        max_tasks: usize,
    ) -> Result<(), TaskError> {
        let task_result = self.run_ready(scope, deadline_ms, max_tasks);
        let animation_result = self.run_animation(scope, vsync_ms);
        task_result.and(animation_result)
    }

    pub(crate) fn run_animation(
        &self,
        scope: &mut PinScope<'_, '_>,
        vsync_ms: f64,
    ) -> Result<(), TaskError> {
        self.run_animation_with(scope, vsync_ms, &mut report_failures())
    }

    /// Runs the rAF snapshot, calling each callback through `invoke`.
    pub(crate) fn run_animation_with(
        &self,
        scope: &mut PinScope<'_, '_>,
        vsync_ms: f64,
        invoke: &mut Invoke<'_>,
    ) -> Result<(), TaskError> {
        let begin = Local::new(scope, &self.begin_frame);
        call(scope, begin, &[])?;
        let timestamp = v8::Number::new(scope, vsync_ms);
        let next = Local::new(scope, &self.next_animation);
        while crate::v8_realm::is_attached(scope)
            && let Ok(callback) = Local::<Function>::try_from(call(scope, next, &[])?)
        {
            invoke(scope, callback, &[timestamp.into()]);
            V8Realm::new(scope).checkpoint();
        }
        Ok(())
    }
}

/// A task turn in the context `scope` has entered, as [`crate::realm::run_ready`] drives it.
struct V8Turn<'a, 's, 'i, 'f> {
    scope: &'a mut PinScope<'s, 'i>,
    fire_timer: &'a Global<Function>,
    invoke: &'a mut Invoke<'f>,
    /// Whether the context was attached when last asked. Only script detaches
    /// a context, and a turn runs script only through `invoke` and its
    /// checkpoint, which forget the answer. The turn asks after every task;
    /// this saves the second V8 read before the next one.
    attached: Option<bool>,
}

impl Jobs for V8Turn<'_, '_, '_, '_> {
    fn run_jobs(&mut self) -> bool {
        self.attached = None;
        crate::v8_realm::run_jobs(self.scope)
    }

    fn notify_rejections(&mut self) -> bool {
        self.attached = None;
        crate::rejections::notify(self.scope)
    }

    fn is_attached(&mut self) -> bool {
        *self
            .attached
            .get_or_insert_with(|| crate::v8_realm::is_attached(self.scope))
    }
}

impl TurnRealm for V8Turn<'_, '_, '_, '_> {
    type Callback = Global<Function>;

    fn now_and_tasks(&mut self) -> (f64, &mut TaskQueue<Global<Function>>) {
        let queue = self.scope.context_slot_mut::<Queue>().unwrap();
        ((queue.clock)(), &mut queue.tasks)
    }

    fn invoke(&mut self, invocation: Invocation<Global<Function>>) -> bool {
        self.attached = None;
        let callback = match invocation {
            Invocation::FireTimer => Local::new(self.scope, self.fire_timer),
            Invocation::Callback(callback) => Local::new(self.scope, callback),
        };
        (self.invoke)(self.scope, callback, &[])
    }
}

/// Calls a task callback with its arguments and returns whether it completed.
pub(crate) type Invoke<'a> =
    dyn for<'s> FnMut(&mut PinScope<'s, '_>, Local<'s, Function>, &[Local<'s, Value>]) -> bool + 'a;

/// Calls a task callback and reports each exception it throws, so a batch
/// reports every failure and not only the first.
fn report_failures()
-> impl for<'s> FnMut(&mut PinScope<'s, '_>, Local<'s, Function>, &[Local<'s, Value>]) -> bool {
    |scope, callback, args| crate::errors::call_reporting(scope, callback, args).is_some()
}

fn binding(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    name: &'static str,
) -> Result<Global<Function>, TaskError> {
    let key = v8::String::new(scope, name).ok_or(TaskError::Setup(name))?;
    let value = object
        .get(scope, key.into())
        .ok_or(TaskError::Setup(name))?;
    let function = Local::<Function>::try_from(value).map_err(|_| TaskError::Setup(name))?;
    Ok(Global::new(scope, function))
}

pub(crate) fn call<'s>(
    scope: &mut PinScope<'s, '_>,
    function: Local<'s, Function>,
    args: &[Local<'s, Value>],
) -> Result<Local<'s, Value>, TaskError> {
    let receiver = scope.get_current_context().global(scope);
    v8::tc_scope!(let scope, scope);
    function.call(scope, receiver.into(), args).ok_or_else(|| {
        TaskError::JavaScript(scope.exception().map_or_else(
            || "execution stopped".into(),
            |exception| exception.to_rust_string_lossy(scope),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop(
        _: &mut PinScope<'_, '_>,
        _: v8::FunctionCallbackArguments<'_>,
        _: v8::ReturnValue<'_>,
    ) {
    }

    #[test]
    fn a_turn_reads_attachment_again_after_each_call_into_script() {
        crate::initialize_test_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let fire_timer = Function::new(scope, noop).unwrap();
        let fire_timer = Global::new(scope, fire_timer);
        let mut calls = 0;
        let mut invoke =
            |_: &mut PinScope<'_, '_>, _: Local<'_, Function>, _: &[Local<'_, Value>]| {
                calls += 1;
                true
            };
        let mut turn = V8Turn {
            scope,
            fire_timer: &fire_timer,
            invoke: &mut invoke,
            attached: None,
        };
        assert!(turn.is_attached());
        // Detached while the turn runs no script, which a real turn never
        // sees: the answer it read stands until script runs.
        context.detach_global();
        assert!(turn.is_attached());
        assert!(turn.invoke(Invocation::FireTimer));
        assert!(!turn.is_attached());
        turn.attached = Some(true);
        assert!(turn.run_jobs());
        assert!(!turn.is_attached());
        turn.attached = Some(true);
        // No rejection state is installed, so there is nothing to notify.
        assert!(!turn.notify_rejections());
        assert!(!turn.is_attached());
        assert_eq!(calls, 1);
    }
}
