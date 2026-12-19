// SPDX-License-Identifier: MIT

//! V8's implementation of the engine-neutral boundary in [`crate::realm`].
//!
//! Everything V8-specific that the boundary's operations need lives here or
//! in the modules the inventory test lists. Callers outside those modules
//! use the traits in `crate::realm` and do not name V8 types.

use std::sync::Once;

use v8::{Global, Local, PinScope};

use crate::realm::{
    Abrupt, CONTRACT_VERSION, EngineInfo, EngineTasks, Evaluate, Exception, HostError, Interrupt,
    Jobs, Script, ScriptRealm, ThrowAs,
};

/// The engine this build of oxreact-js embeds.
pub fn engine_info() -> EngineInfo {
    EngineInfo {
        name: "v8",
        version: v8::V8::get_version().to_owned(),
        jit: true,
        contract: CONTRACT_VERSION,
    }
}

/// Initializes the engine for the process, once, before any document or
/// worker starts. `worker_threads` sizes the engine's background pool.
pub fn initialize_engine(worker_threads: u32) {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let platform = v8::new_default_platform(worker_threads, false);
        v8::V8::initialize_platform(platform.make_shared());
        crate::install_fatal_handler();
        v8::V8::initialize();
    });
}

#[derive(Debug)]
pub(crate) struct V8Interrupt(pub v8::IsolateHandle);

impl Interrupt for V8Interrupt {
    fn terminate(&self) {
        self.0.terminate_execution();
    }

    fn resume(&self) {
        self.0.cancel_terminate_execution();
    }
}

/// The realm of the context `scope` has entered.
pub(crate) struct V8Realm<'a, 's, 'i> {
    scope: &'a mut PinScope<'s, 'i>,
}

impl<'a, 's, 'i> V8Realm<'a, 's, 'i> {
    pub(crate) fn new(scope: &'a mut PinScope<'s, 'i>) -> Self {
        Self { scope }
    }
}

/// Whether the context `scope` has entered is still attached. V8 detaches a
/// removed frame's context from its microtask queue.
pub(crate) fn is_attached(scope: &PinScope<'_, '_>) -> bool {
    scope.get_current_context().get_microtask_queue().is_some()
}

/// Runs V8's microtask queue. False when execution is terminating.
pub(crate) fn run_jobs(scope: &mut PinScope<'_, '_>) -> bool {
    scope.perform_microtask_checkpoint();
    !scope.is_execution_terminating()
}

impl Jobs for V8Realm<'_, '_, '_> {
    fn run_jobs(&mut self) -> bool {
        run_jobs(self.scope)
    }

    fn notify_rejections(&mut self) -> bool {
        crate::rejections::notify(self.scope)
    }

    fn is_attached(&mut self) -> bool {
        is_attached(self.scope)
    }
}

impl EngineTasks for V8Realm<'_, '_, '_> {
    /// Runs one task V8 posted to its platform's queue for this isolate, such
    /// as `FinalizationRegistry` cleanup or a finished WebAssembly compile.
    fn run_engine_task(&mut self) -> bool {
        let platform = v8::V8::get_current_platform();
        v8::Platform::pump_message_loop(&platform, self.scope, false)
    }
}

impl Evaluate for V8Realm<'_, '_, '_> {
    fn evaluate_json(&mut self, url: &str, source: &str) -> Result<Option<String>, Abrupt> {
        v8::tc_scope!(let scope, self.scope);
        let completion = (|| {
            let source = v8::String::new(scope, source)?;
            let value = crate::loader::classic(scope, source, url)?;
            if value.is_undefined() {
                return Some(None);
            }
            // V8 prints a value `JSON.stringify` skips, such as a function,
            // as `undefined`, which no JSON text equals.
            let text = v8::json::stringify(scope, value)?.to_rust_string_lossy(scope);
            Some((text != "undefined").then_some(text))
        })();
        completion.ok_or_else(|| {
            // A terminated script leaves V8's null termination exception.
            let Some(value) = scope.exception().filter(|_| !scope.has_terminated()) else {
                return Abrupt::Terminated;
            };
            let mut exception = Exception {
                text: value.to_rust_string_lossy(scope),
                ..Exception::default()
            };
            if let Some(message) = scope.message() {
                exception.filename = message
                    .get_script_resource_name(scope)
                    .filter(|name| name.is_string())
                    .map(|name| name.to_rust_string_lossy(scope))
                    .unwrap_or_default();
                let line = message.get_line_number(scope).unwrap_or_default();
                exception.line = u32::try_from(line).unwrap_or(u32::MAX);
                if line != 0 {
                    exception.column =
                        u32::try_from(message.get_start_column() + 1).unwrap_or(u32::MAX);
                }
            }
            Abrupt::Threw(exception)
        })
    }
}

impl ScriptRealm for V8Realm<'_, '_, '_> {
    type Pending = Global<v8::Promise>;

    fn execute(&mut self, script: &Script<'_>) -> Option<Global<v8::Promise>> {
        let (pending, error) = {
            v8::tc_scope!(let scope, self.scope);
            let evaluation =
                crate::loader::execute(scope, script.kind, script.node, script.source, script.base);
            match evaluation {
                Some(value) => (
                    value.map(|promise| {
                        promise.mark_as_handled();
                        Global::new(scope, promise)
                    }),
                    None,
                ),
                None => (
                    None,
                    scope.exception().map(|error| (error, scope.message())),
                ),
            }
        };
        if let Some((error, message)) = error {
            crate::errors::report_caught(self.scope, error, message);
        }
        pending
    }
}

/// Lends the bytes of an ordinary `ArrayBuffer` to `read`, as the boundary's
/// host-call rule allows. `None` for a detached, shared or short buffer.
pub(crate) fn with_array_buffer<R>(
    buffer: Local<'_, v8::Value>,
    length: Option<u32>,
    read: impl FnOnce(&[u8]) -> R,
) -> Option<R> {
    let buffer = Local::<v8::ArrayBuffer>::try_from(buffer).ok()?;
    let length = length? as usize;
    let store = buffer.get_backing_store();
    if buffer.was_detached() || store.is_shared() || length > store.byte_length() {
        return None;
    }
    let data = store.data()?;
    // SAFETY: The ordinary ArrayBuffer cannot be shared with another isolate.
    // Its backing store is held for this borrow and length is bounded by it.
    // Host calls do not execute JS or retain the slice, so script cannot
    // detach or resize the buffer while `read` runs.
    let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), length) };
    Some(read(bytes))
}

/// Throws a refused host call into the calling script.
pub(crate) fn throw_host(scope: &mut PinScope<'_, '_>, error: &HostError) {
    crate::bindings::throw(
        scope,
        &error.message,
        error.throw_as == ThrowAs::SyntaxError,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_realm(run: impl FnOnce(&mut PinScope<'_, '_>)) {
        crate::initialize_test_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        crate::errors::install_isolate(&mut isolate);
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        run(scope);
    }

    #[test]
    fn engine_info_names_v8_and_the_contract() {
        let info = engine_info();
        assert_eq!(info.name, "v8");
        assert!(info.jit);
        assert_eq!(info.contract, CONTRACT_VERSION);
        assert!(info.version.split('.').count() >= 3, "{}", info.version);
    }

    #[test]
    fn evaluation_returns_json_and_none_for_undefined() {
        with_realm(|scope| {
            let mut realm = V8Realm::new(scope);
            assert_eq!(
                realm.evaluate_json("<test>", "({ a: [1, 'x'] })"),
                Ok(Some(r#"{"a":[1,"x"]}"#.into()))
            );
            assert_eq!(realm.evaluate_json("<test>", "void 0"), Ok(None));
            assert!(realm.is_attached());
        });
    }

    #[test]
    fn a_thrown_exception_is_data_with_its_location() {
        with_realm(|scope| {
            let mut realm = V8Realm::new(scope);
            let Err(Abrupt::Threw(exception)) =
                realm.evaluate_json("app://test.js", "\n  throw new RangeError('far')")
            else {
                panic!("expected an exception");
            };
            assert_eq!(exception.text, "RangeError: far");
            assert_eq!(exception.filename, "app://test.js");
            assert_eq!((exception.line, exception.column), (2, 3));
            let Err(Abrupt::Threw(cyclic)) =
                realm.evaluate_json("<test>", "const a = {}; a.a = a; a")
            else {
                panic!("JSON.stringify of a cycle throws");
            };
            assert!(cyclic.text.starts_with("TypeError"), "{}", cyclic.text);
        });
    }

    #[test]
    fn jobs_run_only_at_a_checkpoint() {
        with_realm(|scope| {
            let mut realm = V8Realm::new(scope);
            realm
                .evaluate_json(
                    "<test>",
                    "globalThis.log = []; Promise.resolve().then(() => log.push('job'))",
                )
                .unwrap();
            assert_eq!(realm.evaluate_json("<test>", "log"), Ok(Some("[]".into())));
            realm.checkpoint();
            assert_eq!(
                realm.evaluate_json("<test>", "log"),
                Ok(Some(r#"["job"]"#.into()))
            );
        });
    }

    fn stop(scope: &mut PinScope<'_, '_>, _: v8::FunctionCallbackArguments, _: v8::ReturnValue) {
        scope.terminate_execution();
    }

    #[test]
    fn a_terminated_realm_yields_terminated_until_resumed() {
        with_realm(|scope| {
            let handle = V8Interrupt(scope.thread_safe_handle());
            let interrupt: &dyn Interrupt = &handle;
            let mut realm = V8Realm::new(scope);
            // The script terminates itself from inside, as a watchdog would.
            let terminate = v8::Function::new(realm.scope, stop).unwrap();
            let global = realm.scope.get_current_context().global(realm.scope);
            crate::bindings::set(realm.scope, global, "stop", terminate.into()).unwrap();
            assert_eq!(
                realm.evaluate_json("<test>", "stop(); 1"),
                Err(Abrupt::Terminated)
            );
            interrupt.resume();
            assert_eq!(realm.evaluate_json("<test>", "2"), Ok(Some("2".into())));
            interrupt.terminate();
            assert_eq!(realm.evaluate_json("<test>", "3"), Err(Abrupt::Terminated));
            interrupt.resume();
            assert_eq!(realm.evaluate_json("<test>", "4"), Ok(Some("4".into())));
        });
    }

    #[test]
    fn array_buffers_lend_bounded_bytes_and_refuse_short_lengths() {
        with_realm(|scope| {
            let buffer = V8Realm::new(scope)
                .evaluate_json(
                    "<test>",
                    "globalThis.b = new Uint8Array([1, 2, 3]).buffer; 0",
                )
                .unwrap();
            assert_eq!(buffer, Some("0".into()));
            let global = scope.get_current_context().global(scope);
            let value = crate::bindings::get(scope, global, "b").unwrap();
            assert_eq!(
                with_array_buffer(value, Some(2), <[u8]>::to_vec),
                Some(vec![1, 2])
            );
            assert_eq!(with_array_buffer(value, Some(4), <[u8]>::to_vec), None);
            assert_eq!(with_array_buffer(value, None, <[u8]>::to_vec), None);
            let number = v8::Number::new(scope, 1.0);
            assert_eq!(
                with_array_buffer(number.into(), Some(0), <[u8]>::to_vec),
                None
            );
        });
    }

    #[test]
    fn v8_passes_the_shared_evaluation_job_and_termination_cases() {
        with_realm(|scope| {
            let interrupt: std::sync::Arc<dyn Interrupt> =
                std::sync::Arc::new(V8Interrupt(scope.thread_safe_handle()));
            let mut realm = V8Realm::new(scope);
            let mut failures =
                crate::realm::conformance::evaluation(&mut realm, "app://conformance.js");
            failures.extend(crate::realm::conformance::jobs(&mut realm));
            failures.extend(crate::realm::conformance::termination(
                &mut realm, interrupt,
            ));
            assert!(failures.is_empty(), "{failures:#?}");
        });
    }

    #[test]
    fn engine_tasks_run_finalizers_once_the_collector_found_the_target() {
        with_realm(|scope| {
            let mut realm = V8Realm::new(scope);
            let setup = "globalThis.freed = [];
                globalThis.registry = new FinalizationRegistry(held => freed.push(held));
                (() => { const a = {}; a.self = { a }; registry.register(a, 'cycle'); })();";
            realm.evaluate_json("<test>", setup).unwrap();
            realm.checkpoint();
            assert!(
                !realm.run_engine_task(),
                "nothing is due before a collection"
            );
            realm.scope.low_memory_notification();
            let ran = crate::realm::run_engine_tasks(&mut realm, 64, || false);
            assert!(ran > 0);
            assert_eq!(
                realm.evaluate_json("<test>", "freed"),
                Ok(Some(r#"["cycle"]"#.into()))
            );
        });
    }

    #[test]
    fn a_queued_callback_stays_rooted_until_its_queue_drops() {
        with_realm(|scope| {
            let mut realm = V8Realm::new(scope);
            realm
                .evaluate_json(
                    "<test>",
                    "globalThis.weak = new WeakRef(globalThis.callback = () => 1);",
                )
                .unwrap();
            let mut queue = crate::realm::TaskQueue::default();
            {
                // Locals would root the function for the outer scope's life.
                v8::scope!(let scope, realm.scope);
                let global = scope.get_current_context().global(scope);
                let callback = crate::bindings::get(scope, global, "callback").unwrap();
                let callback = Local::<v8::Function>::try_from(callback).unwrap();
                queue.post(0.0, Global::new(scope, callback), None);
            }
            realm
                .evaluate_json("<test>", "delete globalThis.callback;")
                .unwrap();
            let alive = |realm: &mut V8Realm<'_, '_, '_>| {
                // A checkpoint ends the job that kept `deref` targets alive.
                realm.checkpoint();
                realm.scope.low_memory_notification();
                realm.evaluate_json("<test>", "weak.deref() !== undefined")
            };
            assert_eq!(alive(&mut realm), Ok(Some("true".into())));
            drop(queue);
            assert_eq!(alive(&mut realm), Ok(Some("false".into())));
        });
    }
}
