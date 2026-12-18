# Engine boundary for the compact runtime

**Status:** experimental, roadmap milestone M1 ([implementation notes](compact-aot.md)). V8 stays the reference engine and the only engine linked into `oxreact-js`. Nothing on this page changes what `oxreact build` produces.

This page describes the engine-neutral, per-realm boundary in `crates/oxreact-js`. It covers the operations and rules of that boundary, the parts of the existing V8 path that now call through it, the V8 dependencies that remain, the measured cost of the wrapper and how the standalone QuickJS-ng runtime in `crates/oxreact-compact` relates to it.

## What M1 asks for and what exists

| M1 item | State |
| --- | --- |
| Inventory the V8 types used by bindings, module loading, task queues, workers, storage, native calls, WebAssembly, error handling and inspection | Done, and reproducible: [V8 dependency inventory](#v8-dependency-inventory). |
| Move engine-specific values behind per-realm handles, with rooting, release, exception, thread-ownership and teardown rules | The rules are written in `src/realm.rs`. Callbacks the task queue roots are the engine's own handle type. The 27 `Global<Function>` entry points that each document realm holds are not yet behind the boundary. |
| Specify realm creation, module evaluation, promises and job checkpoints, typed-array borrowing, callbacks, structured clone and finalization | Specified and used: script evaluation, document scripts, job checkpoints, task turns, typed-array lending for the journal, termination. Not yet specified: realm creation, module loading, structured clone and finalization. |
| Keep batched journal delivery and synchronous reads, with no engine crossing per DOM write | Kept. `DocumentHost` takes one call per journal batch and one per read. |
| Run the current V8 implementation behind the new interface and check behavior and overhead | Done for the operations above: [Compatibility](#compatibility) and [Overhead](#overhead). |
| Evaluate QuickJS-ng against the same contract | Not done in this crate. `oxreact-compact` implements the same operations separately; [Compact runtime](#compact-runtime) maps them and lists the differences. |

## The contract

`crates/oxreact-js/src/realm.rs` depends on `std` and `oxreact-types` only. A test enforces that, so another engine crate can implement it without linking V8. `src/v8_realm.rs` implements it for V8.

| Item | Meaning |
| --- | --- |
| `EngineInfo` | Engine name, version, whether it generates machine code at run time, and `CONTRACT_VERSION`. `oxreact_js::engine_info()` returns `v8`, the rusty_v8 version and `jit: true`. Reports and bytecode caches can record it. |
| `Interrupt` | `terminate()` and `resume()`, callable from any thread. `DocumentShutdown` holds a `Box<dyn Interrupt>` and no V8 type. |
| `Jobs` | `checkpoint()`: drain promise jobs, then fire `unhandledrejection`, repeating a bounded number of times. `is_attached()`: whether a removed frame's realm still takes work. |
| `ScriptRealm` | `evaluate_json(url, source)`: host evaluation, returning `JSON.stringify` of the completion value or the exception as data. `execute(script)`: run one of the document's scripts, report an exception to the page, and return a rooted handle to a pending module evaluation. |
| `TaskQueue<C>` | One timer deadline and the posted callbacks, generic over the engine's rooted callback type. A due timer runs before a posted task only if it became ready first. |
| `TurnRealm` and `run_ready` | The event-loop turn: take a task, invoke it, checkpoint, run its follow-up if it completed, and stop at the deadline, the task budget or detachment. |
| `DocumentHost` | `flush(&[u8])` for one journal batch and `query(Query)` for one synchronous read. Errors carry how they surface in script (`TypeError` or `SyntaxError`). |
| `Abrupt` | `Threw(Exception)` with text, file, line and column, or `Terminated`. |

### Rules

- **Thread ownership.** A realm and every handle it issues belong to the thread that created the realm. Only an `Interrupt` crosses threads.
- **Rooting and release.** Holding a callback value keeps its function alive. Dropping it releases the root. Queued tasks and pending evaluations drop before their realm, and the realm drops before the engine instance. `DocumentRunner` already orders its fields this way.
- **Exceptions.** For task callbacks and document scripts, the engine reports an uncaught exception to the page itself (the `error` event, then `ScriptErrorObserver`s) and the host learns only whether the call completed. Host evaluation returns the exception and reports nothing.
- **Termination.** After `terminate()`, calls return early, evaluation returns `Abrupt::Terminated`, and nothing is reported to the page until `resume()`. Shutdown terminates, then resumes only for the trusted storage drains under a watchdog that terminates again.
- **Jobs.** Promise jobs run only at a checkpoint the host requests: after each task callback, after each script and after host evaluation.
- **Host calls.** The engine lends the journal bytes for the duration of `flush`. The host never runs script during a host call and never keeps the borrow.

## What calls through it

| Existing path | Through the boundary |
| --- | --- |
| `DocumentRunner::eval` (test control) | `ScriptRealm::evaluate_json`, then `Jobs::checkpoint` |
| Document scripts during startup | `ScriptRealm::execute` |
| All 27 `checkpoint_after_startup` call sites, idle and animation callbacks | `Jobs::checkpoint` |
| Task turns of windows, frames and dedicated workers (`TaskLoop::run_ready_with`) | `realm::run_ready` over `TaskQueue<Global<Function>>` |
| `__oxreact.flush` and `__oxreact.query`, plus the error mapping of every other host read | `DocumentHost` implemented by the document `Bridge`. Typed-array lending and throwing live in the adapter. |
| `DocumentShutdown::close`, window and worker attach, IndexedDB drain watchdog | `Interrupt` |
| Process start in `oxreact-host` | `oxreact_js::initialize_engine(worker_threads)`. `oxreact-host` no longer depends on the `v8` crate, which `the_host_reaches_v8_only_through_oxreact_js` checks. |

One behavior changed. When host evaluation was terminated, the old path produced `JavaScript("null")`, the text of V8's termination exception. It now returns `Abrupt::Terminated`, shown as `execution stopped`. Callers could not observe the difference because `DocumentRunner` reports `Closed` after a terminated call.

## V8 dependency inventory

`crates/oxreact-js/tests/engine_inventory.rs` reads source only. Each source file belongs to one subsystem. A new file fails the test until someone classifies it. `uses` counts `v8::` paths outside comments. `scopes` counts mentions of `PinScope`, the V8 scope that every engine-coupled function takes, which is a rough count of the functions that need porting. Test modules under `src/` are included.

```sh
cargo test -p oxreact-js --test engine_inventory -- --nocapture
OXREACT_V8_INVENTORY=target/aot/v8-inventory.json \
  cargo test -p oxreact-js --test engine_inventory v8_inventory -- --nocapture
# Another revision, for comparison:
git archive d7b2ae4 crates/oxreact-js/src | tar -x -C /tmp/head-js
OXREACT_V8_INVENTORY_ROOT=/tmp/head-js/crates/oxreact-js \
  cargo test -p oxreact-js --test engine_inventory v8_inventory -- --nocapture
```

| Subsystem | Files | Uses at `d7b2ae4` | Uses now | Scopes now | Most used V8 items |
| --- | ---: | ---: | ---: | ---: | --- |
| DOM bindings | 12 | 270 | 269 | 130 | `String`, `Array`, `FunctionCallbackArguments`, `ReturnValue` |
| Module loading | 3 | 133 | 133 | 33 | `String`, `Global`, `Module`, `Promise` |
| Realms and frames | 16 | 130 | 126 | 86 | `String`, `Integer`, `ContextScope`, `PromiseState` |
| Workers | 2 | 67 | 67 | 44 | `String`, `Integer`, `ContextScope` |
| Native calls | 5 | 44 | 44 | 26 | `String`, `Function` |
| Tasks and jobs | 2 | 36 | 36 | 32 | callback arguments, `tc_scope` |
| Network | 1 | 33 | 33 | 31 | `String`, `Array`, `ArrayBuffer` |
| Structured clone | 1 | 32 | 32 | 20 | `ValueSerializer`, `Private`, `Global` |
| Inspection | 8 | 31 | 31 | 17 | inspector client, `Isolate`, `UniquePtr` |
| Errors | 1 | 25 | 25 | 15 | `Message`, `tc_scope` |
| Process and isolate | 2 | 22 | 22 | 0 | `CreateParams`, fatal and OOM handlers |
| Storage | 4 | 10 | 10 | 18 | `String` |
| Shutdown | 1 | 2 | **0** | **0** | (was `IsolateHandle`) |
| WebAssembly | 1 | 1 | 1 | 4 | V8's own WebAssembly; the binding counts pending compiles |
| V8 adapter | 1 | (new) | 23 | 7 | |
| Contract | 1 | (new) | **0** | **0** | |
| **Total** | 61 | 836 | 852 | 463 | |

Total V8 use does not shrink at this step. The adapter is new V8 code. What changed is where V8 appears: shutdown, the task queue and the turn logic are engine-neutral, and the host has no direct V8 dependency.

### What remains V8-specific

- **Realm state.** `Realm` in `document.rs` holds 27 `Global<Function>` entry points into oxreact-dom. Context slots key on V8 contexts.
- **Bindings.** The DOM bindings mention a V8 scope about 130 times, and each binding decodes its own `FunctionCallbackArguments`. The DOM side does not depend on the engine: the `Bridge`, `DocumentEngine` and `FramePainter` take no V8 types.
- **Module loading.** `loader.rs` uses V8 module records, import attributes, dynamic import callbacks and the on-disk code cache (`module_cache.rs` stores V8 code-cache bytes).
- **Workers.** Each worker owns a V8 isolate on its own thread. Its turns already go through `run_ready`.
- **Structured clone** uses V8's `ValueSerializer` and `ValueDeserializer`.
- **Errors** locate exceptions with V8 `Message` objects. The promise-rejection tracker is an isolate callback.
- **Inspection** is the V8 inspector protocol. M2 removes it from the candidate's dependency graph.
- **Process hooks.** V8 fatal-error and OOM handlers, isolate heap limits, heap statistics and memory-pressure notifications.
- **Host-visible names.** The host's memory report labels the heap `"v8"`, and test drivers read `memory.v8`.
- **WebAssembly** is V8's implementation. A compact engine needs its own or must report it missing.

## Overhead

`crates/oxreact-js/tests/document/realm_overhead.rs` runs on the real `StaticDocument` engine. It uses only public API that existed before the boundary, so the same source builds against both revisions. It measures three things:

- Host evaluation round trips: `DocumentRunner::eval("1")`.
- Style writes, each followed by `getBoundingClientRect()`, which forces a journal flush and a layout.
- `MessageChannel` messages. Each message is one host task followed by a promise job.

```sh
OXREACT_REALM_BENCH_ROUNDS=5 cargo test -p oxreact-js --test document \
  realm_overhead -- --ignored --nocapture
```

**Method.** The baseline is `d7b2ae4` plus this benchmark file, and the candidate is the working tree. Both are debug test builds on the same tree of shared crates. Each process runs one warm-up and five rounds and reports per-round medians. Twelve baseline and candidate process pairs ran, with alternating order. The machine had 20 CPUs and other agents' builds were running (load average 3.9 to 28.2), so treat small deltas as noise.

| Workload | Baseline median | Candidate median | Paired delta, median (IQR) | Candidate slower |
| --- | ---: | ---: | --- | ---: |
| Task turn with checkpoint | 2.30 µs | 2.32 µs | −0.2 % (−2.1 to +6.9 %) | 6 of 12 |
| Journal flush plus geometry read | 712 µs | 722 µs | +1.9 % (−7.7 to +6.6 %) | 7 of 12 |
| Host evaluation round trip | 1.88 µs | 1.97 µs | +4.7 % (+3.3 to +6.7 %) | 12 of 12 |

- **Task turns** show no measurable difference. The first version of the adapter was 15.9 % slower, slower in 12 of 12 pairs, because it looked up the realm's context slot twice per task. Each lookup costs a context handle and four hash-map lookups. The contract now reads the clock and the queue in one call (`now_and_tasks`), and an engine should look its state up once per task.
- **Flush plus geometry** is dominated by debug-build layout (about 0.7 ms per read), so this run cannot resolve a wrapper cost below a few percent.
- **Host evaluation** costs about 90 ns more per call in an unoptimized build, consistently. It serves test control only. The checkpoint it shares with task turns shows no cost there, so the likely cause is the extra non-inlined call frames in a debug build. That remains unverified.

**Open.** No overhead budget has been agreed. This page proposes at most 1 % on task turns and flushes in the `dist` profile. Optimized numbers need release builds of both revisions, which were not run for this change.

## Compatibility

| Check on the candidate | Result |
| --- | --- |
| `oxreact-js` unit tests | 58 passed. The 44 existing tests pass unchanged. 14 are new: 8 for the contract (queue ordering, turn budget, follow-ups, detachment) and 6 for the V8 adapter (JSON results, exception location, job checkpoints, termination and resume, buffer lending). |
| `document` suite (shutdown, workers, frames, errors, input, network and more) | 183 passed, 2 ignored, the same as the baseline |
| `bootstrap`, `timing`, `v8_embedding`, `window_identity` | 2, 3, 1 and 1 passed, the same as the baseline |
| `engine_inventory` | 4 passed |
| React's own react-dom cases (`node tests/react-dom/runtime/run.mjs --react <v>`) | 19.3.1: 42 of 42. 18.3.1: 35 of 36. Both match the committed results files. The lane's `results.json` now records `engine: { engine: "v8", version, contract }`, the field the compact lane writes. |
| `cargo clippy -p oxreact-js --tests`, `cargo clippy -p oxreact-host`, `rustfmt --check` on changed files | Clean |

## Compact runtime

`crates/oxreact-compact` embeds QuickJS-ng through `rquickjs` and does not depend on `oxreact-js`, which would link V8. It implements the same operations separately today:

| Contract | `oxreact-compact` today | Difference to resolve |
| --- | --- | --- |
| `Interrupt` | An interrupt handler compares `Instant::now()` with a deadline in `Rc<Cell<Instant>>` that is reset to 30 s on each entry | Not `Send`, so a host thread cannot stop a running script. Keep the watchdog and also check an `Arc<AtomicBool>` set by `terminate()`. |
| `Jobs::checkpoint` | `drain` (`execute_pending_job` until empty), then advance startup scripts, then report rejections tracked by `set_host_promise_rejection_tracker`, then drain again | Rejection events fire once per checkpoint, not repeatedly while listeners reject more. The contract bounds the repetition at 64. |
| `ScriptRealm::evaluate_json` | `CompactDocument::eval` returns `String(value)` | The V8 runner returns `JSON.stringify(value)`, with `null` for `undefined`. A trace that compares `eval` output across engines must stringify in script until the two agree. |
| `ScriptRealm::execute` | `startup.rs` keeps `Persistent<Promise>` for pending module evaluations | Same rule; `Persistent<T>` is the rooted handle. |
| `TaskQueue` and `run_ready` | The queue lives in JavaScript. The host calls a `task` hook up to 128 times or for 8 ms, and computes the next wakeup through a `wake` hook. | V8 keeps the queue in Rust, takes up to 64 tasks per 4 ms and reads the next deadline without entering script. Use `TaskQueue<Persistent<Function>>` to get the same ordering and to plan wakeups without running script. |
| `DocumentHost` | `bridge` binds `__oxreact.flush` and `query` itself | Implementing `DocumentHost` for the compact `Bridge` makes the error mapping (`SyntaxError` for invalid selectors) the same by construction. |
| `EngineInfo` | The react-dom lane checks `engine.engine == "quickjs-ng"` | Same shape as the V8 lane's new field. |

**Sharing the contract.** Three options, none adopted:

1. Move `src/realm.rs` unchanged into `oxreact-types` as a `script` module, a seam with the dom area on both sides. Both runtimes already depend on `oxreact-types`. This is recommended because it adds no new crate, and the file already passes the dependency test.
2. Create a small `oxreact-script` crate.
3. Include the file by `#[path]` from `oxreact-compact`. This is quick, but it splits the file's ownership.

Until maintainers choose, `oxreact-compact` should follow the rules above. A difference from the V8 reference should be a test failure and should not be absorbed silently.

## Decisions needed

- Where the contract lives: see the three options above.
- An overhead budget, and a release-build A/B to check it.
- Whether host evaluation is defined as JSON (the V8 runner today) or as `String(value)` (compact today).
- The next operations to put behind the boundary: realm creation and the realm's entry points, module loading with bytecode loading, and structured clone. These are the largest remaining V8 users after the bindings.
