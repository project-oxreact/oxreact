// SPDX-License-Identifier: MIT

//! The one place a script failure is classified as reportable.
//!
//! Every uncaught exception in a document, a frame or a worker ends here: a
//! task callback that threw, `reportError`, a listener that threw, a script's
//! top level, or an exception that reached the top of a V8 call with no
//! handler (a `queueMicrotask` callback). The page's `error` listeners run
//! first. Then each registered [`ScriptErrorObserver`] sees the failure once,
//! with the original value, while it is still in the context it came from.
//!
//! This follows Blink: a failure that an `error` listener cancels is not
//! logged to the console or sent to the inspector, so observers receive
//! `default_prevented` and decide for themselves.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use v8::{Function, Global, Local, Message, Object, PinScope, Value};

use crate::bindings::{get, string};

/// What kind of failure was reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptErrorKind {
    /// An exception nothing caught.
    Uncaught,
    /// A promise rejected with no handler.
    UnhandledRejection,
}

/// Where the failure happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorRealm {
    /// A window's isolate, including its same-origin frames.
    Window,
    /// A dedicated worker.
    Worker,
}

/// One reported failure.
#[derive(Debug)]
pub struct ScriptError<'a, 's> {
    /// Identifies the report, so a later revocation can name it.
    pub id: u64,
    pub kind: ScriptErrorKind,
    pub realm: ErrorRealm,
    /// The thrown value, or the rejection reason.
    pub value: Local<'s, Value>,
    /// V8's message for the failure, when it has one.
    pub message: Option<Local<'s, Message>>,
    /// Script URL, or empty when unknown.
    pub filename: &'a str,
    /// 1-based, or 0 when unknown.
    pub line: u32,
    /// 1-based, or 0 when unknown.
    pub column: u32,
    /// The text of `ErrorEvent.message`, such as `Uncaught Error: x`.
    pub text: &'a str,
    /// Whether an `error` listener called `preventDefault()`.
    pub default_prevented: bool,
}

/// Receives every reported script failure of the isolates it is registered with.
pub trait ScriptErrorObserver: Send + Sync {
    /// Called once per failure, on the thread that owns the isolate.
    fn reported<'s>(&self, scope: &mut PinScope<'s, '_>, error: &ScriptError<'_, 's>);

    /// A promise reported as an unhandled rejection later got a handler.
    fn rejection_handled(&self, _scope: &mut PinScope<'_, '_>, _id: u64) {}

    /// A reported rejection aged out of the set the runtime keeps for
    /// `rejection_handled`, so it will never be announced as handled. Drop
    /// whatever was kept for `id`. Called in the realm that reported it.
    fn rejection_forgotten(&self, _scope: &mut PinScope<'_, '_>, _id: u64) {}
}

/// The observers shared by a document, its frames and its workers.
#[derive(Clone, Default)]
pub struct ScriptErrorObservers(Arc<RwLock<Vec<Arc<dyn ScriptErrorObserver>>>>);

impl ScriptErrorObservers {
    pub fn add(&self, observer: Arc<dyn ScriptErrorObserver>) {
        self.0.write().unwrap().push(observer);
    }

    pub(crate) fn snapshot(&self) -> Vec<Arc<dyn ScriptErrorObserver>> {
        self.0.read().unwrap().clone()
    }
}

impl std::fmt::Debug for ScriptErrorObservers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptErrorObservers")
            .finish_non_exhaustive()
    }
}

/// Where a failure is attributed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Location {
    pub filename: String,
    pub line: u32,
    pub column: u32,
    pub text: String,
}

/// Chromium locates an Error where it was created, and any other thrown value
/// where it was thrown.
pub(crate) fn locate<'s>(
    scope: &mut PinScope<'s, '_>,
    exception: Local<'s, Value>,
    message: Option<Local<'s, Message>>,
) -> (Location, Local<'s, Message>) {
    let message = match message {
        Some(message) if !exception.is_native_error() => message,
        _ => v8::Exception::create_message(scope, exception),
    };
    let filename = message
        .get_script_resource_name(scope)
        .filter(|name| name.is_string())
        .map(|name| name.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let line = message.get_line_number(scope).unwrap_or_default();
    let column = if line == 0 {
        0
    } else {
        message.get_start_column() + 1
    };
    let text = message.get(scope).to_rust_string_lossy(scope);
    let location = Location {
        filename,
        line: u32::try_from(line).unwrap_or(u32::MAX),
        column: u32::try_from(column).unwrap_or(u32::MAX),
        text,
    };
    (location, message)
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Tells the observers of this isolate about a failure.
pub(crate) fn notify<'s>(
    scope: &mut PinScope<'s, '_>,
    kind: ScriptErrorKind,
    realm: ErrorRealm,
    value: Local<'s, Value>,
    message: Option<Local<'s, Message>>,
    location: &Location,
    default_prevented: bool,
) -> u64 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let observers = observers(scope);
    if observers.is_empty() {
        return id;
    }
    let error = ScriptError {
        id,
        kind,
        realm,
        value,
        message,
        filename: &location.filename,
        line: location.line,
        column: location.column,
        text: &location.text,
        default_prevented,
    };
    for observer in observers {
        observer.reported(scope, &error);
    }
    id
}

/// The observers of the realm the scope is in.
pub(crate) fn observers(scope: &PinScope<'_, '_>) -> Vec<Arc<dyn ScriptErrorObserver>> {
    crate::loader::error_observers(scope).snapshot()
}

/// Reports an exception a native caller caught from a task: the document's JS
/// fires `error` at the window and then calls back into [`notify_script_error`].
pub(crate) fn report_caught<'s>(
    scope: &mut PinScope<'s, '_>,
    exception: Local<'s, Value>,
    message: Option<Local<'s, Message>>,
) {
    if scope.is_execution_terminating() {
        return;
    }
    if crate::worker::in_worker(scope) {
        crate::worker::report_exception(scope, exception, message);
        return;
    }
    let (location, message) = locate(scope, exception, message);
    let global = scope.get_current_context().global(scope);
    let report = get(scope, global, "__oxreact")
        .and_then(|host| Local::<Object>::try_from(host).ok())
        .and_then(|host| get(scope, host, "reportScriptError"))
        .and_then(|report| Local::<Function>::try_from(report).ok());
    let Some(report) = report else {
        notify(
            scope,
            ScriptErrorKind::Uncaught,
            ErrorRealm::Window,
            exception,
            Some(message),
            &location,
            false,
        );
        return;
    };
    let (Some(filename), Some(text)) = (
        v8::String::new(scope, &location.filename),
        v8::String::new(scope, &location.text),
    ) else {
        return;
    };
    let line = v8::Integer::new_from_unsigned(scope, location.line);
    let column = v8::Integer::new_from_unsigned(scope, location.column);
    let receiver = global.into();
    // The page's `report` hands the failure back through `notifyScriptError`;
    // keep the V8 message here for it, newest last, so a nested report works.
    let held = (Global::new(scope, exception), Global::new(scope, message));
    if let Some(held_messages) = scope.get_slot_mut::<HeldMessages>() {
        held_messages.0.push(held);
    } else {
        scope.set_slot(HeldMessages(vec![held]));
    }
    {
        v8::tc_scope!(let scope, scope);
        let _ = report.call(
            scope,
            receiver,
            &[
                exception,
                filename.into(),
                line.into(),
                column.into(),
                text.into(),
            ],
        );
    }
    if let Some(held_messages) = scope.get_slot_mut::<HeldMessages>() {
        held_messages.0.pop();
    }
}

/// V8 messages of failures whose page `report` is running, newest last.
struct HeldMessages(Vec<(Global<Value>, Global<Message>)>);

/// Calls `function`; an exception it throws is reported, not returned.
pub(crate) fn call_reporting<'s>(
    scope: &mut PinScope<'s, '_>,
    function: Local<'s, Function>,
    args: &[Local<'s, Value>],
) -> Option<Local<'s, Value>> {
    let receiver = scope.get_current_context().global(scope);
    let failure = {
        v8::tc_scope!(let scope, scope);
        match function.call(scope, receiver.into(), args) {
            Some(value) => return Some(value),
            None => (scope.exception(), scope.message()),
        }
    };
    if let (Some(exception), message) = failure {
        report_caught(scope, exception, message);
    }
    None
}

/// `host.callListener(function, receiver, event)`: calls an event listener and
/// reports what it throws from here. A JavaScript `catch` runs after the frame
/// that threw is gone, so a thrown primitive would be located at the dispatch;
/// V8's message, taken at the throw, names the `throw` itself.
pub(crate) fn call_listener<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_>,
) {
    let Ok(function) = Local::<Function>::try_from(args.get(0)) else {
        return;
    };
    let failure = {
        v8::tc_scope!(let scope, scope);
        if function.call(scope, args.get(1), &[args.get(2)]).is_some() {
            return;
        }
        (scope.exception(), scope.message())
    };
    if let (Some(exception), message) = failure {
        report_caught(scope, exception, message);
    }
}

/// `host.locateError(error)`: `[filename, line, column, text]` for an error
/// the page reports itself, as `reportError` does.
pub(crate) fn locate_error<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut result: v8::ReturnValue<'_>,
) {
    let (mut location, _) = locate(scope, args.get(0), None);
    if !args.get(0).is_native_error()
        && let Some((filename, line, column)) = page_caller(scope)
    {
        // A value that is not an Error is located where `reportError` was
        // called, not inside the runtime's own wrapper.
        location = Location {
            filename,
            line,
            column,
            ..location
        };
    }
    let (Some(filename), Some(text)) = (
        v8::String::new(scope, &location.filename),
        v8::String::new(scope, &location.text),
    ) else {
        return;
    };
    let line = v8::Integer::new_from_unsigned(scope, location.line);
    let column = v8::Integer::new_from_unsigned(scope, location.column);
    let values = v8::Array::new_with_elements(
        scope,
        &[filename.into(), line.into(), column.into(), text.into()],
    );
    result.set(values.into());
}

/// The innermost frame of the running JavaScript that is not the runtime's.
fn page_caller(scope: &mut PinScope<'_, '_>) -> Option<(String, u32, u32)> {
    let trace = v8::StackTrace::current_stack_trace(scope, 32)?;
    (0..trace.get_frame_count()).find_map(|index| {
        let frame = trace.get_frame(scope, index)?;
        let name = frame.get_script_name(scope)?.to_rust_string_lossy(scope);
        if name.starts_with("oxreact-runtime:") {
            return None;
        }
        let line = u32::try_from(frame.get_line_number()).ok()?;
        let column = u32::try_from(frame.get_column()).ok()?;
        Some((name, line, column))
    })
}

/// `host.notifyScriptError(error, filename, line, column, text, defaultPrevented)`,
/// called by the document's `report` after `error` listeners ran.
pub(crate) fn notify_script_error<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_>,
) {
    let location = Location {
        filename: string(scope, args.get(1)).unwrap_or_default(),
        line: args.get(2).uint32_value(scope).unwrap_or_default(),
        column: args.get(3).uint32_value(scope).unwrap_or_default(),
        text: string(scope, args.get(4)).unwrap_or_default(),
    };
    // The V8 message of the failure being reported, if it is this value: a
    // thrown non-Error keeps where it was thrown, and observers keep its stack.
    let message = scope
        .get_slot::<HeldMessages>()
        .and_then(|held| held.0.last())
        .filter(|(value, _)| *value == args.get(0))
        .map(|(_, message)| message.clone())
        .map(|message| Local::new(scope, message));
    notify(
        scope,
        ScriptErrorKind::Uncaught,
        ErrorRealm::Window,
        args.get(0),
        message,
        &location,
        args.get(5).is_true(),
    );
}

/// Installs the listener for exceptions that reach the top of a V8 call.
pub(crate) fn install_isolate(isolate: &mut v8::Isolate) {
    isolate.add_message_listener_with_error_level(on_message, v8::MessageErrorLevel::ERROR);
    crate::rejections::install_isolate(isolate);
}

unsafe extern "C" fn on_message(message: Local<Message>, exception: Local<Value>) {
    // SAFETY: V8 calls the listener on the isolate's thread with its message.
    v8::callback_scope!(unsafe scope, message);
    if scope.is_execution_terminating() {
        return;
    }
    report_caught(scope, exception, Some(message));
}

/// Hands every failure of a document to its window's native dispatcher.
pub(crate) struct NativeForwarder(pub(crate) Arc<dyn oxreact_types::native::NativeDispatcher>);

impl ScriptErrorObserver for NativeForwarder {
    fn reported<'s>(&self, scope: &mut PinScope<'s, '_>, error: &ScriptError<'_, 's>) {
        use oxreact_types::native;
        let report = native::ScriptErrorReport {
            kind: match error.kind {
                ScriptErrorKind::Uncaught => native::ScriptErrorKind::Uncaught,
                ScriptErrorKind::UnhandledRejection => native::ScriptErrorKind::UnhandledRejection,
            },
            realm: match error.realm {
                ErrorRealm::Window => native::ScriptErrorRealm::Window,
                ErrorRealm::Worker => native::ScriptErrorRealm::Worker,
            },
            message: error.text.to_owned(),
            filename: error.filename.to_owned(),
            line: error.line,
            column: error.column,
            stack: stack_of(scope, error.value),
            default_prevented: error.default_prevented,
        };
        self.0.script_error(&report);
    }
}

/// `value.stack` when the thrown value has a string one, cut to the report's limit.
fn stack_of(scope: &mut PinScope<'_, '_>, value: Local<'_, Value>) -> Option<String> {
    let object = Local::<Object>::try_from(value).ok()?;
    v8::tc_scope!(let scope, scope);
    let stack = get(scope, object, "stack")?;
    if !stack.is_string() {
        return None;
    }
    let mut stack = stack.to_rust_string_lossy(scope);
    let limit = oxreact_types::native::ScriptErrorReport::MAX_STACK;
    if stack.len() > limit {
        let mut end = limit;
        while !stack.is_char_boundary(end) {
            end -= 1;
        }
        stack.truncate(end);
    }
    Some(stack)
}
