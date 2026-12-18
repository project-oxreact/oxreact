// SPDX-License-Identifier: MIT

//! A paired benchmark of the realm boundary's hot paths on the real engine
//! and layout: host evaluation, journal flushes with synchronous geometry,
//! and task turns with their job checkpoints. It uses only public API that
//! predates the engine-neutral boundary, so the same source measures a build
//! before and after it. docs/aot-engine.md records the method and results.

use std::collections::BTreeMap;

use serde_json::json;

use super::domparser_tests::{open_basic_pack, real_engine_runner};
use super::*;

const SETUP: &str = r#"
globalThis.__bench = (() => {
  const box = document.createElement("div");
  box.style.position = "absolute";
  box.style.height = "10px";
  document.body.appendChild(box);
  const channel = new MessageChannel();
  const state = { received: 0, settled: 0 };
  channel.port1.onmessage = () => {
    state.received++;
    Promise.resolve().then(() => { state.settled++; });
  };
  return {
    geometry(count) {
      let total = 0;
      for (let i = 0; i < count; i++) {
        box.style.width = `${10 + (i % 50)}px`;
        total += box.getBoundingClientRect().width;
      }
      return total;
    },
    post(count) {
      state.received = 0;
      state.settled = 0;
      for (let i = 0; i < count; i++) channel.port2.postMessage(i);
    },
    state() { return state; },
  };
})();
"#;

const EVALS: usize = 2_000;
const GEOMETRY_READS: usize = 2_000;
const TASKS: usize = 5_000;

fn rounds() -> usize {
    std::env::var("OXREACT_REALM_BENCH_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(5)
}

/// Nanoseconds per operation for each workload, in a fixed order.
fn measure(runner: &mut DocumentRunner<'_>) -> [(&'static str, f64); 3] {
    let start = Instant::now();
    for _ in 0..EVALS {
        assert_eq!(runner.eval("1").unwrap(), "1");
    }
    let eval = start.elapsed().as_nanos() as f64 / EVALS as f64;

    // Every read flushes the width write and lays out again.
    let expected: usize = (0..GEOMETRY_READS).map(|i| 10 + i % 50).sum();
    let start = Instant::now();
    let total = runner
        .eval(&format!("__bench.geometry({GEOMETRY_READS})"))
        .unwrap();
    let geometry = start.elapsed().as_nanos() as f64 / GEOMETRY_READS as f64;
    assert_eq!(total, expected.to_string());

    runner.eval(&format!("__bench.post({TASKS})")).unwrap();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(60);
    loop {
        runner.run_ready().unwrap();
        let state: serde_json::Value =
            serde_json::from_str(&runner.eval("__bench.state()").unwrap()).unwrap();
        if state["settled"] == TASKS {
            assert_eq!(state["received"], TASKS);
            break;
        }
        assert!(Instant::now() < deadline, "tasks did not drain: {state}");
    }
    let turns = start.elapsed().as_nanos() as f64 / TASKS as f64;
    [
        ("eval_round_trip", eval),
        ("flush_and_geometry_read", geometry),
        ("task_turn_with_checkpoint", turns),
    ]
}

#[test]
#[ignore = "benchmark: cargo test -p oxreact-js --test document realm_overhead -- --ignored --nocapture"]
fn realm_overhead() {
    let pack = open_basic_pack();
    let (mut runner, _mailbox, _updates, _origin) = real_engine_runner(&pack, "");
    runner.eval(SETUP).unwrap();
    measure(&mut runner);
    let mut samples: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for _ in 0..rounds() {
        for (name, value) in measure(&mut runner) {
            samples.entry(name).or_default().push(value);
        }
    }
    let report: serde_json::Map<_, _> = samples
        .into_iter()
        .map(|(name, mut values)| {
            values.sort_by(f64::total_cmp);
            let median = values[values.len() / 2];
            (
                name.to_owned(),
                json!({ "median_ns": median, "samples_ns": values }),
            )
        })
        .collect();
    println!("REALM_OVERHEAD {}", serde_json::Value::Object(report));
}
