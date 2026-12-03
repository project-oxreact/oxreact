// SPDX-License-Identifier: MIT

//! Window identity across successive same-origin V8 contexts.
//! fixtures/window-identity.mjs runs the matching navigation checks in Chromium.

const SAMPLE: &str = include_str!("fixtures/window-identity.js");

fn eval<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> v8::Local<'s, v8::Value> {
    let code = v8::String::new(scope, source).unwrap();
    v8::Script::compile(scope, code, None)
        .and_then(|script| script.run(scope))
        .unwrap_or_else(|| panic!("failed to evaluate {source}"))
}

fn check(scope: &mut v8::PinScope<'_, '_>, condition: &str) {
    assert!(eval(scope, condition).is_true(), "{condition}");
}

fn expose(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<v8::Object>,
    name: &str,
    value: v8::Local<v8::Value>,
) {
    let key = v8::String::new(scope, name).unwrap();
    assert_eq!(global.set(scope, key.into(), value), Some(true), "{name}");
}

#[test]
fn fresh_contexts_replace_the_script_receiver_even_with_a_forwarding_window() {
    v8::V8::initialize_platform(v8::new_default_platform(0, false).make_shared());
    v8::V8::initialize();
    let isolate = &mut v8::Isolate::new(Default::default());
    v8::scope!(let scope, isolate);
    let parent = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, parent);
    let parent_window = parent.global(scope);
    let origin = parent.get_security_token(scope);
    let facade = eval(scope, "new Proxy({}, {get: (_, key) => active[key]})");
    expose(scope, parent_window, "facade", facade);

    for generation in 0..3 {
        // V8 requires DetachGlobal before reusing a global in Context::New.
        // v8 152.2.0 exposes ContextOptions::global_object but lacks detach.
        let child = v8::Context::new(scope, Default::default());
        child.set_security_token(origin);
        let active = child.global(scope);
        expose(scope, parent_window, "active", active.into());
        {
            let scope = &mut v8::ContextScope::new(scope, child);
            expose(scope, active, "parent", parent_window.into());
            eval(
                scope,
                "this.window = this; this.document = {defaultView: window}",
            );
            if generation == 0 {
                // A same-origin first load can install a new Document in the
                // initial Window. Retained functions then see that Document.
                let blank = eval(scope, SAMPLE);
                expose(scope, active, "blank", blank);
                eval(scope, "this.document = {defaultView: window}");
                check(
                    scope,
                    "blank.document !== document && blank.readDocument() === document",
                );
                check(
                    scope,
                    "blank.array === Array && blank.scriptThis === window",
                );
            }
            let native = eval(scope, SAMPLE);
            expose(scope, active, "native", native);
            check(
                scope,
                "native.scriptThis === window && native.implicitThis === window",
            );
            check(
                scope,
                "native.globalThis === window && document.defaultView === window",
            );
            // Give a forwarding facade every explicit alias. Classic script
            // and implicit function receivers are still supplied by V8.
            eval(
                scope,
                "this.window = this.globalThis = document.defaultView = parent.facade",
            );
            let forwarded = eval(scope, SAMPLE);
            expose(scope, active, "forwarded", forwarded);
        }
        check(
            scope,
            "active.parent === this && active.native.array !== Array",
        );
        check(scope, "facade.forwarded.document === active.document");
        check(
            scope,
            "facade.forwarded.window === facade && facade.forwarded.globalThis === facade",
        );
        check(scope, "facade.forwarded.document.defaultView === facade");
        check(
            scope,
            "facade.forwarded.scriptThis === active && facade.forwarded.implicitThis === active",
        );
        check(
            scope,
            "facade.forwarded.scriptThis !== facade && facade.forwarded.implicitThis !== facade",
        );
        if generation == 0 {
            eval(scope, "const saved = active; const first = active.native");
        } else {
            check(scope, "active !== saved && active !== previousWindow");
            check(scope, "(0, previousSample.readThis)() === previousWindow");
            check(scope, "active.native.array !== previousSample.array");
            check(scope, "active.document !== previousSample.document");
            check(
                scope,
                "previousSample.readDocument() === previousSample.document",
            );
            check(scope, "first.readDocument() === first.document");
        }
        eval(
            scope,
            "this.previousWindow = active; this.previousSample = active.native",
        );
    }
    eval(scope, "this.active = null");
    check(
        scope,
        "first.readDocument() === first.document && saved === first.scriptThis",
    );
}
