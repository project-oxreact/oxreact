// SPDX-License-Identifier: MIT

use super::*;

#[test]
fn idle_callbacks_run_once_the_document_task_turn_has_nothing_ready() {
    support::initialize_v8();
    let origin = Instant::now();
    let clock = Rc::new(Cell::new(origin));
    let now = clock.clone();
    let trace = Trace::default();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace)),
        move || now.get(),
    )
    .unwrap();
    clock.set(origin + Duration::from_millis(16));
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval(
            r#"globalThis.idle = [];
            requestIdleCallback(deadline => {
              idle.push(["idle", deadline.didTimeout, deadline.timeRemaining() <= 50]);
              requestIdleCallback(() => idle.push(["next period"]));
            });
            setTimeout(() => idle.push(["timer"]), 0);"#,
        )
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(
        runner.eval("idle").unwrap(),
        r#"[["timer"],["idle",false,true]]"#,
        "the ready timer runs first and the idle period follows it"
    );
    clock.set(clock.get() + Duration::from_millis(50));
    runner.run_ready().unwrap();
    assert_eq!(
        runner.eval("idle.slice(2)").unwrap(),
        r#"[["next period"]]"#
    );
}
