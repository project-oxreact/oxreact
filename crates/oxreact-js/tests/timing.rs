// SPDX-License-Identifier: MIT

#![allow(unsafe_code)]

mod support;

use std::cell::Cell;
use std::rc::Rc;

use oxreact_js::task_loop::{TaskLoop, install_task_host};
use support::{export, initialize_v8, load_dom_fixture};

fn read_fixture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fixture: v8::Local<'s, v8::Object>,
    name: &str,
) -> String {
    let callback = export(scope, fixture, name);
    let receiver = v8::undefined(scope);
    callback
        .call(scope, receiver.into(), &[])
        .unwrap()
        .to_rust_string_lossy(scope)
}

#[test]
fn fake_clock_drives_task_turns_microtasks_and_frames() {
    initialize_v8();
    let isolate = &mut v8::Isolate::new(Default::default());
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let time = Rc::new(Cell::new(0.0));
    let host = install_task_host(scope, {
        let time = time.clone();
        move || time.get()
    })
    .unwrap();

    let fixture = load_dom_fixture(scope, "timing.mjs", include_str!("fixtures/timing.mjs"));
    let receiver = v8::undefined(scope);
    let installed = export(scope, fixture, "install")
        .call(scope, receiver.into(), &[host.into()])
        .unwrap();
    let installed = v8::Local::<v8::Object>::try_from(installed).unwrap();
    let runtime = TaskLoop::new(scope, installed).unwrap();
    read_fixture(scope, fixture, "seed");
    assert_eq!(read_fixture(scope, fixture, "drain"), "");
    runtime.checkpoint_after_startup(scope);
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "startup promise|startup microtask"
    );
    assert_eq!(runtime.next_timer_deadline(scope), Some(5.0));
    assert!(runtime.has_posted_tasks(scope));
    assert_eq!(runtime.run_ready(scope, 0.0, 10).unwrap(), 0);
    assert_eq!(runtime.run_ready(scope, 1.0, 1).unwrap(), 1);
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "first|first microtask"
    );
    assert!(runtime.has_posted_tasks(scope));

    time.set(5.0);
    runtime.run_frame(scope, 4.5, 6.0, 10).unwrap();
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "second|second microtask|timer one|timer microtask|timer two|frame one 4.5|frame microtask|frame two 4.5"
    );
    assert!(!runtime.has_posted_tasks(scope));
    assert_eq!(runtime.next_timer_deadline(scope), None);
    time.set(15.0);
    runtime.run_frame(scope, 15.0, 16.0, 10).unwrap();
    assert_eq!(read_fixture(scope, fixture, "drain"), "next frame 15");

    read_fixture(scope, fixture, "seedNesting");
    assert_eq!(runtime.run_ready(scope, 16.0, 10).unwrap(), 6);
    assert_eq!(read_fixture(scope, fixture, "drain"), "1|2|3|4|5|6");
    assert_eq!(runtime.next_timer_deadline(scope), Some(16.0));
    time.set(16.0);
    assert_eq!(runtime.run_ready(scope, 17.0, 10).unwrap(), 1);
    assert_eq!(read_fixture(scope, fixture, "drain"), "interval");
    assert_eq!(runtime.next_timer_deadline(scope), Some(19.0));
    time.set(19.0);
    assert_eq!(runtime.run_ready(scope, 20.0, 10).unwrap(), 1);
    assert_eq!(read_fixture(scope, fixture, "drain"), "7");
    assert_eq!(runtime.next_timer_deadline(scope), None);

    read_fixture(scope, fixture, "seedFailures");
    // A callback that throws is reported where it ran and does not stop the
    // turn: the callbacks after it, and the frame's, still run.
    runtime.run_frame(scope, 19.0, 20.0, 10).unwrap();
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "throwing task microtask|timer after error|frame after error"
    );
}

#[test]
fn idle_periods_wait_for_ready_tasks_and_end_at_timers_budgets_and_timeouts() {
    initialize_v8();
    let isolate = &mut v8::Isolate::new(Default::default());
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let time = Rc::new(Cell::new(10.0));
    let host = install_task_host(scope, {
        let time = time.clone();
        move || time.get()
    })
    .unwrap();
    let fixture = load_dom_fixture(scope, "timing.mjs", include_str!("fixtures/timing.mjs"));
    let receiver = v8::undefined(scope);
    let installed = export(scope, fixture, "install")
        .call(scope, receiver.into(), &[host.into()])
        .unwrap();
    let installed = v8::Local::<v8::Object>::try_from(installed).unwrap();
    let runtime = TaskLoop::new(scope, installed).unwrap();

    assert_eq!(runtime.idle_wakeup(scope), None);
    read_fixture(scope, fixture, "seedIdle");
    assert_eq!(runtime.idle_wakeup(scope), Some(0.0));
    runtime.run_idle(scope, 50.0).unwrap();
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "first 50 false|first microtask|second 50 false|second microtask",
        "callbacks run in order with the period's deadline, each followed by its microtasks"
    );
    assert_eq!(
        runtime.idle_wakeup(scope),
        Some(60.0),
        "a callback requested during a period waits for its deadline"
    );
    time.set(30.0);
    runtime.run_idle(scope, 50.0).unwrap();
    assert_eq!(read_fixture(scope, fixture, "drain"), "");
    time.set(60.0);
    read_fixture(scope, fixture, "seedIdleTimeout");
    assert_eq!(runtime.next_timer_deadline(scope), Some(64.0));
    runtime.run_idle(scope, 2.0).unwrap();
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "next period 2 false|next period microtask|timed out 2 false|timed out microtask",
        "the budget bounds the period and a timeout timer is cancelled by the run"
    );
    assert_eq!(runtime.next_timer_deadline(scope), Some(64.0));

    read_fixture(scope, fixture, "seedIdleTimeout");
    time.set(64.0);
    runtime.run_idle(scope, 50.0).unwrap();
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "",
        "a ready timer means the loop is not idle"
    );
    assert_eq!(runtime.run_ready(scope, 65.0, 10).unwrap(), 2);
    assert_eq!(read_fixture(scope, fixture, "drain"), "timer|timer");
    time.set(70.0);
    assert_eq!(runtime.next_timer_deadline(scope), Some(70.0));
    assert_eq!(runtime.run_ready(scope, 71.0, 10).unwrap(), 1);
    assert_eq!(
        read_fixture(scope, fixture, "drain"),
        "timed out 0 true|timed out microtask",
        "an expired timeout runs the callback as a task with didTimeout"
    );
    assert_eq!(runtime.idle_wakeup(scope), None);
}

#[test]
fn borrowed_timing_bindings_read_their_own_context_clock() {
    initialize_v8();
    let isolate = &mut v8::Isolate::new(Default::default());
    v8::scope!(let scope, isolate);
    let first = v8::Context::new(scope, Default::default());
    let second = v8::Context::new(scope, Default::default());
    let foreign_now = {
        let scope = &mut v8::ContextScope::new(scope, first);
        let host = install_task_host(scope, || 10.0).unwrap();
        export(scope, host, "now")
    };
    let scope = &mut v8::ContextScope::new(scope, second);
    let host = install_task_host(scope, || 20.0).unwrap();
    let own_now = export(scope, host, "now");
    for (now, expected) in [(own_now, 20.0), (foreign_now, 10.0)] {
        let value = now.call(scope, host.into(), &[]).unwrap();
        assert_eq!(value.number_value(scope), Some(expected));
    }
}
