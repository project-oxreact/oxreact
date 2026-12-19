// SPDX-License-Identifier: MIT

//! Promise rejections nobody handled, as HTML's "notify about rejected
//! promises" reports them: after a microtask checkpoint, each promise that
//! is still unhandled gets a cancelable `unhandledrejection` at its global;
//! one that gains a handler after that gets `rejectionhandled`.

use std::collections::VecDeque;

use v8::{Function, Global, Local, PinScope, Promise, Value};

use crate::context_slots::ContextSlots;
use crate::errors::{self, ErrorRealm, ScriptErrorKind};
use crate::realm::{Jobs, Located, uncaught_message};
use crate::v8_realm::V8Realm;

/// How many reported rejections stay tracked for a later `rejectionhandled`.
const REPORTED_LIMIT: usize = 1000;

struct Entry {
    promise: Global<Promise>,
    reason: Global<Value>,
    context: Global<v8::Context>,
    /// Where a reason that is not an Error was rejected: V8 locates it from
    /// the running frame, which is the page's only while it is rejecting.
    origin: Option<Global<v8::Message>>,
}

struct Reported {
    id: u64,
    entry: Entry,
}

#[derive(Default)]
struct Rejections {
    pending: Vec<Entry>,
    reported: VecDeque<Reported>,
    handled: Vec<Reported>,
}

/// The realm's JavaScript that fires the events: `(type, promise, reason,
/// text) => boolean`, true unless a listener canceled the event.
struct Dispatcher(Global<Function>);

pub(crate) fn install_isolate(isolate: &mut v8::Isolate) {
    isolate.set_slot(Rejections::default());
    isolate.set_promise_reject_callback(on_reject);
}

extern "C" fn on_reject(message: v8::PromiseRejectMessage) {
    let promise = message.get_promise();
    // SAFETY: V8 calls the callback on the isolate's thread.
    v8::callback_scope!(unsafe scope, promise);
    match message.get_event() {
        v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
            let (Some(reason), Some(context)) =
                (message.get_value(), promise.get_creation_context(scope))
            else {
                return;
            };
            let origin = (!reason.is_native_error()).then(|| {
                let message = v8::Exception::create_message(scope, reason);
                Global::new(scope, message)
            });
            let entry = Entry {
                promise: Global::new(scope, promise),
                reason: Global::new(scope, reason),
                context: Global::new(scope, context),
                origin,
            };
            if let Some(state) = scope.get_slot_mut::<Rejections>() {
                state.pending.push(entry);
            }
        }
        v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => {
            let Some(state) = scope.get_slot_mut::<Rejections>() else {
                return;
            };
            if let Some(index) = state.pending.iter().position(|e| e.promise == promise) {
                // In order: the others are still reported in the order they were rejected.
                state.pending.remove(index);
            } else if let Some(index) = state
                .reported
                .iter()
                .position(|r| r.entry.promise == promise)
            {
                let reported = state.reported.remove(index).expect("index is in range");
                state.handled.push(reported);
            }
        }
        _ => {}
    }
}

/// `host.setRejectionDispatcher(function)`: the calling realm's event firing.
pub(crate) fn set_dispatcher(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    if let Ok(function) = Local::<Function>::try_from(args.get(0)) {
        let function = Global::new(scope, function);
        scope.set_context_slot(Dispatcher(function));
    }
}

/// Runs the microtask queue, then reports the rejections it left unhandled,
/// until nothing new is rejected: the contract's [`Jobs::checkpoint`].
pub(crate) fn checkpoint(scope: &mut PinScope<'_, '_>) {
    V8Realm::new(scope).checkpoint();
}

/// Fires the rejection events the last jobs left due, as
/// [`Jobs::notify_rejections`] describes. Returns whether it fired any.
pub(crate) fn notify(scope: &mut PinScope<'_, '_>) -> bool {
    let Some(state) = scope.get_slot_mut::<Rejections>() else {
        return false;
    };
    let pending = std::mem::take(&mut state.pending);
    let handled = std::mem::take(&mut state.handled);
    if pending.is_empty() && handled.is_empty() {
        return false;
    }
    for reported in handled {
        let context = Local::new(scope, &reported.entry.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let Some(function) = dispatcher(scope) else {
            continue;
        };
        fire(scope, function, "rejectionhandled", &reported.entry, "");
        for observer in errors::observers(scope) {
            observer.rejection_handled(scope, reported.id);
        }
    }
    for entry in pending {
        // An earlier event's listener may have added a handler to this promise.
        // That arrived while the list was out of the isolate state, so ask the
        // promise itself.
        if Local::new(scope, &entry.promise).has_handler() {
            continue;
        }
        let context = Local::new(scope, &entry.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let Some(function) = dispatcher(scope) else {
            continue;
        };
        let reason = Local::new(scope, &entry.reason);
        let (location, message) = if reason.is_native_error() {
            let (location, message) = errors::locate(scope, reason, None);
            (location, Some(message))
        } else if let Some(origin) = &entry.origin {
            let message = Local::new(scope, origin);
            let (location, message) = errors::locate(scope, reason, Some(message));
            (location, Some(message))
        } else {
            (Located::default(), None)
        };
        let text = uncaught_message(
            ScriptErrorKind::UnhandledRejection,
            &describe(scope, reason),
        );
        let proceed = fire(scope, function, "unhandledrejection", &entry, &text);
        let realm = if crate::worker::in_worker(scope) {
            ErrorRealm::Worker
        } else {
            ErrorRealm::Window
        };
        let location = Located {
            message: text,
            ..location
        };
        let id = errors::notify(
            scope,
            ScriptErrorKind::UnhandledRejection,
            realm,
            reason,
            message,
            &location,
            !proceed,
        );
        let mut evicted = None;
        if let Some(state) = scope.get_slot_mut::<Rejections>() {
            state.reported.push_back(Reported { id, entry });
            if state.reported.len() > REPORTED_LIMIT {
                evicted = state.reported.pop_front();
            }
        }
        // The oldest report will never be announced as handled: let the
        // observers drop what they keep for it.
        if let Some(evicted) = evicted {
            let context = Local::new(scope, &evicted.entry.context);
            let scope = &mut v8::ContextScope::new(scope, context);
            for observer in errors::observers(scope) {
                observer.rejection_forgotten(scope, evicted.id);
            }
        }
    }
    true
}

fn dispatcher(scope: &PinScope<'_, '_>) -> Option<Global<Function>> {
    scope.context_slot::<Dispatcher>().map(|d| d.0.clone())
}

/// Fires the event in the current realm; true unless a listener canceled it.
fn fire(
    scope: &mut PinScope<'_, '_>,
    function: Global<Function>,
    kind: &str,
    entry: &Entry,
    text: &str,
) -> bool {
    let function = Local::new(scope, &function);
    let promise = Local::new(scope, &entry.promise);
    let reason = Local::new(scope, &entry.reason);
    let (Some(kind), Some(text)) = (v8::String::new(scope, kind), v8::String::new(scope, text))
    else {
        return true;
    };
    let receiver = scope.get_current_context().global(scope);
    v8::tc_scope!(let scope, scope);
    function
        .call(
            scope,
            receiver.into(),
            &[kind.into(), promise.into(), reason, text.into()],
        )
        .is_none_or(|proceed| proceed.is_true())
}

/// The reason as V8 prints it without running the page's code: `String(reason)`
/// for a primitive, `Error: message` for an Error and `[object Object]` for
/// an object, whatever `toString` the page gave it.
fn describe(scope: &mut PinScope<'_, '_>, reason: Local<'_, Value>) -> String {
    v8::tc_scope!(let scope, scope);
    reason.to_detail_string(scope).map_or_else(
        || "[object]".into(),
        |text| text.to_rust_string_lossy(scope),
    )
}
