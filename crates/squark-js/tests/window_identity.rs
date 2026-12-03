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
fn navigation_preserves_the_window_proxy_and_replaces_the_document_realm() {
    v8::V8::initialize_platform(v8::new_default_platform(0, false).make_shared());
    v8::V8::initialize();
    let isolate = &mut v8::Isolate::new(Default::default());
    v8::scope!(let scope, isolate);
    let parent = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, parent);
    let parent_window = parent.global(scope);
    let origin = parent.get_security_token(scope);
    let mut child = v8::Context::new(scope, Default::default());
    let saved = child.global(scope);
    expose(scope, parent_window, "saved", saved.into());

    for navigation in 0..3 {
        if navigation > 0 {
            child.detach_global();
            child = v8::Context::new(
                scope,
                v8::ContextOptions {
                    global_object: Some(saved.into()),
                    ..Default::default()
                },
            );
        }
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
            if navigation == 0 {
                // A pending same-origin first load reuses the initial blank
                // Window. Only its Document changes.
                let blank = eval(scope, SAMPLE);
                expose(scope, active, "blank", blank);
                eval(
                    scope,
                    "this.blankMarker = 1; this.document = {defaultView: window}",
                );
                check(
                    scope,
                    "blank.document !== document && blank.readDocument() === document",
                );
                check(
                    scope,
                    "blank.array === Array && blank.scriptThis === window",
                );
            }
            let sample = eval(scope, SAMPLE);
            expose(scope, active, "sample", sample);
        }
        check(
            scope,
            "active === saved && active.parent === this && active.Array !== Array",
        );
        check(
            scope,
            "saved.sample.scriptThis === saved && saved.sample.implicitThis === saved",
        );
        check(
            scope,
            "saved.sample.window === saved && saved.sample.globalThis === saved",
        );
        check(
            scope,
            "saved.sample.document === active.document && active.document.defaultView === saved",
        );
        if navigation == 0 {
            check(scope, "saved.blankMarker === 1");
            eval(scope, "const first = saved.sample");
        } else {
            check(
                scope,
                "saved.blankMarker === undefined && previous.array !== active.Array",
            );
            check(
                scope,
                "previous.document !== active.document && previous.readDocument() === previous.document",
            );
            check(
                scope,
                "first.readDocument() === first.document && (0, previous.readThis)() === saved",
            );
        }
        eval(scope, "this.previous = saved.sample");
    }
    child.detach_global();
    eval(scope, "this.active = null");
    check(
        scope,
        "first.readDocument() === first.document && saved === first.scriptThis",
    );
}
