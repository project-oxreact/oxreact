# Engine boundary for the compact runtime

This work is experimental and covers roadmap milestone M1 ([implementation notes](compact-aot.md)). V8 stays the reference engine and the only engine linked into `oxreact-js`. Nothing on this page changes what `oxreact build` produces.

This page describes the engine-neutral, per-realm contract in `crates/oxreact-types/src/realm.rs`. It covers:

- the contract's operations and rules;
- how the V8 path in `oxreact-js` runs behind it;
- how the QuickJS-ng counterpart in `crates/oxreact-compact/src/contract.rs` implements it;
- the shared conformance cases both engines run;
- the measured cost of the wrapper;
- the V8 dependencies that remain.

## M1 status

| M1 item | State |
| --- | --- |
| Inventory the V8 types used by bindings, module loading, task queues, workers, storage, native calls, WebAssembly, error handling and inspection | Done, and reproducible: [V8 dependency inventory](#v8-dependency-inventory). |
| Move engine-specific values behind per-realm handles, with rooting, release, exception, thread-ownership and teardown rules | The rules are in the contract, and tests check rooting on both engines. Callbacks the task queue roots are the engine's own handle type. The 27 `Global<Function>` entry points that each V8 document realm holds are not yet behind the contract. |
| Specify realm creation, module evaluation, promises and job checkpoints, typed-array borrowing, callbacks, structured clone and finalization | All specified in contract version 2. Each operation has a V8 implementation on the real path. Realm creation is specified as ordering rules, not as an operation: see [Open questions](#open-questions). |
| Keep batched journal delivery and synchronous reads, with no engine crossing per DOM write | Kept. `DocumentHost` takes one call per journal batch and one per read. |
| Run the current V8 implementation behind the new interface and check behavior and overhead | Done: [Compatibility](#compatibility) and [Overhead](#overhead). |
| Evaluate QuickJS-ng against the same contract | `realm::conformance` runs the same cases on both engines. QuickJS-ng passes all but one, which its test pins: [Conformance](#conformance). The compact document and workers use the counterpart for termination, rejections and error reports. |

## The contract

`crates/oxreact-types/src/realm.rs` depends on `std` and `oxreact-types` only. A test enforces that, so another engine crate can implement it without linking V8. `CONTRACT_VERSION` is 2.

| Item | Meaning |
| --- | --- |
| `EngineInfo` | Engine name, version, whether it generates machine code at run time, and the contract version. V8 reports `v8`, the rusty_v8 version and `jit: true`. QuickJS-ng reports `quickjs-ng`, `0.18.0` and `jit: false`. |
| `Interrupt` | `terminate()` and `resume()`, callable from any thread. |
| `Jobs` | `run_jobs()` drains promise jobs. `notify_rejections()` fires `rejectionhandled` and `unhandledrejection`. The provided `checkpoint()` alternates the two while listeners reject more promises, at most `CHECKPOINT_ROUNDS` (64) times. `is_attached()` reports whether a removed frame's realm still takes work. |
| `EngineTasks` and `run_engine_tasks` | Work the engine schedules for itself, such as `FinalizationRegistry` cleanup. It runs between host tasks, with a checkpoint after each. |
| `Evaluate` | `evaluate_json(url, source)`: host evaluation. It returns `JSON.stringify` of the completion value, `None` when there is no JSON value, or the exception as data. |
| `ScriptRealm` | `execute(script)` runs one of the document's scripts, reports an exception to the page, and returns a rooted handle to a pending module evaluation. |
| `TaskQueue<C>`, `TurnRealm` and `run_ready` | One timer deadline and the posted callbacks, generic over the engine's rooted callback type, and the event-loop turn over them. |
| `DocumentHost` | `flush(&[u8])` for one journal batch and `query(Query)` for one synchronous read. |
| `ModuleHost` and `ModuleError` | Resolution and source text for static imports, dynamic imports and worker entries. Each refusal is a `ModuleError`, whose text is the message of the `TypeError` the import rejects with. |
| `Transfer`, `check_transfers` and `CloneError` | The structured-clone transfer list, checked whole and in order before anything is detached. A failure throws a `DataCloneError`. |
| `Located`, `uncaught_message`, `clip_stack` | Error propagation: the attribution, the `ErrorEvent.message` text and the bounded stack of a `ScriptErrorReport`. `ScriptErrorKind`, `ScriptErrorRealm` and `ScriptErrorReport` are re-exported from `oxreact_types::native`. |
| `WorkerReport<M>` | What a worker thread tells its parent: `Message`, `Error(Located)` and `Failed` in any order, then always `Closed`. `kind()` names the packet oxreact-dom's `Worker` dispatches on. |
| `Abrupt` | `Threw(Exception)` with text, file, line and column, or `Terminated`. |
| `conformance` | Executable cases every implementation must pass: evaluation, job ordering, termination and module resolution. |

### Rules

The module documentation in `realm.rs` is normative. In short:

- **Thread ownership.** A realm and every handle it issues belong to the thread that created the realm. Only an `Interrupt`, channels and engine-neutral data cross threads.
- **Lifecycle.** The process initializes the engine once. Each thread that runs script owns one engine instance: the document thread and one thread per worker. A realm's host bindings are installed before any script runs. The DOM bootstrap runs next, then the pack's scripts in order. Teardown runs in reverse: terminate, run the trusted drains after a resume, drop roots and pending evaluations, then the realm, then the engine instance on its own thread.
- **Rooting and release.** Holding a callback value keeps its function alive. Dropping it releases the root.
- **Exceptions.** For task callbacks and document scripts, the engine reports an uncaught exception to the page itself. Host evaluation returns the exception and reports nothing.
- **Termination.** `terminate()` stops the running script or, when none runs, the next one that starts. `resume()` cancels a termination that has not taken effect. The owner makes no further calls into a realm it terminated until it resumes it. `DocumentShutdown` does this for V8 documents and workers.
- **Jobs.** Promise jobs run only at a checkpoint the host requests.
- **Finalization.** Finalizers run only as engine tasks between host tasks, never inside a host call. A released DOM node reaches the journal at the next flush.
- **Error propagation.** A failure the page did not handle becomes one `ScriptErrorReport` per sink, after the page's own listeners ran. A worker's unhandled failure also reaches its parent as `WorkerReport::Error`.
- **Structured clone.** Wire bytes belong to the engine that wrote them and never cross to another engine. Persisted clones live where only the same engine reads them. V8 and the compact runtime already use separate storage directories.
- **Modules.** The engine owns module records, linking, evaluation and cycles. The `ModuleHost` owns resolution and source text. Packs carry JavaScript modules only.

## V8 path

| Existing path | Through the contract |
| --- | --- |
| `DocumentRunner::eval` (test control) | `Evaluate::evaluate_json`, then `Jobs::checkpoint` |
| Document scripts during startup | `ScriptRealm::execute` |
| Every microtask checkpoint: startup, idle and animation callbacks, input and worker turns (`rejections::checkpoint`) | `Jobs::checkpoint` over `V8Realm::run_jobs` and `rejections::notify` |
| Task turns of windows, frames and dedicated workers | `realm::run_ready` over `TaskQueue<Global<Function>>` |
| The document's idle pump (`pump_v8`) and the first step of each worker turn | `realm::run_engine_tasks` over `V8Realm::run_engine_task`, which pumps V8's platform queue |
| Static imports, dynamic imports, document scripts and development imports | `ModuleHost for Loader`. `resolve_url`, `pack_path` and `source_text` return `ModuleError`, whose texts are the messages the loader threw before. |
| Transfer lists of `postMessage`, `structuredClone` and `BroadcastChannel` | `check_transfers` and `CloneError` |
| Uncaught errors, unhandled rejections and their native forwarding | `Located`, `uncaught_message` for the rejection text, and `Located::report` with `clip_stack` for `NativeForwarder`. `oxreact_js::ScriptErrorKind` and `oxreact_js::ErrorRealm` are now the contract's types, with the same names and variants. |
| Worker-to-document reports | `WorkerReport<ClonedMessage>`, with `kind()` and `WORKER_MESSAGE_ERROR` naming the packets |
| `__oxreact.flush` and `__oxreact.query` | `DocumentHost`, implemented by the document `Bridge` |
| Shutdown, window and worker attach, IndexedDB drain watchdog | `Interrupt` |
| Process start in `oxreact-host` | `oxreact_js::initialize_engine`. `oxreact-host` does not depend on the `v8` crate. |

Contract version 2 changed one behavior on V8. Host evaluation of a value that `JSON.stringify` skips, such as a function, used to return the text `undefined`, because V8's `JSON::Stringify` prints that result as `undefined`, which is not JSON. It now returns `None`, and `DocumentRunner::eval` reports `null`, as it does for `undefined`. The shared `function` conformance case found this.

## Compact counterpart

`crates/oxreact-compact/src/contract.rs` implements the contract on QuickJS-ng through rquickjs. It names `rquickjs`, `oxreact-types` and `std` only.

| Contract | QuickJS-ng implementation | Used by the compact runtime |
| --- | --- | --- |
| `Interrupt` | `Stop`, an `Arc<AtomicBool>` that the interrupt handler checks next to the owner's watchdog. Unlike V8's termination, a stop holds until `resume`. | Yes. `CompactDocument` installs it with its 30-second watchdog and returns it from `interrupt()`, so another thread can stop the document. |
| `Jobs` | `Realm::run_jobs` drains jobs and reports a job's exception through `reportScriptError`. `Realm::notify_rejections` reads `Rejections`, a tracker that keeps roots only while the owner holds it. It fires with the reference's text, keeps 1000 reported promises for `rejectionhandled`, and reports to the error sink. | Yes for rejections. The document routes each event to the frame that created the promise, and workers fire through their own hook. Both still drain jobs with their own `drain`. |
| Error propagation | `install_error_reporting` provides oxreact-dom's `locateError` and `notifyScriptError` host functions, which build `ScriptErrorReport`s with the contract's text and stack limit. | Yes. The bridge's error sink forwards each report to the native dispatcher and logs the reports nobody prevented. Before this change, compact delivered no script errors to native modules. |
| `Evaluate` | `Realm::evaluate_json`: `JSON.stringify` of the completion, `Abrupt::Threw` with the location from QuickJS-ng's frames, and `Terminated` while stopped | Not yet. `CompactDocument::eval` still returns `String(value)`. |
| `EngineTasks` | One cycle collection per realm handle. QuickJS-ng frees acyclic garbage at once and runs its finalizers as jobs. Cycles, such as DOM nodes linked to their parents, wait for a collection. | Not yet. Calling it when idle needs a policy for how often a full collection is worth its cost. |
| `TaskQueue` | A test roots callbacks as `Persistent<Function>` in the shared queue. | Not yet. The compact queue lives in JavaScript. |
| `WorkerReport` | Compact retains byte reservations for messages and error text until the document receives the packet. | Yes. Delivery converts the reserved payload to `WorkerReport` before calling the DOM.  |
| `ModuleHost` | `PackResolver` resolves import names and fetches worker sources. `PackLoader` retains the verified byte snapshots. | Yes |

## Conformance

`realm::conformance` holds the cases. Each engine's tests run them against a real realm:

- **V8:** `crates/oxreact-js/src/v8_realm.rs` and `crates/oxreact-js/src/loader.rs`.
- **QuickJS-ng:** `crates/oxreact-compact/src/contract.rs`.

| Group | Cases | V8 | QuickJS-ng |
| --- | --- | --- | --- |
| Evaluation | Object, number, lone surrogate, `undefined`, function, thrown Error with its line, thrown string with its line, syntax error, cyclic value | 9 of 9, after the `function` fix above | 8 of 9. A thrown primitive has no location in QuickJS-ng, while V8 reports where it was thrown. The test pins this difference and fails when it starts to pass. |
| Jobs | Promise jobs run only at a checkpoint, in order, including jobs that jobs queue | Pass | Pass |
| Termination | Stop a running loop from another thread, stop the next script after an idle termination even when it has no loop or call, then resume | Pass | Pass, because `evaluate_json` checks `Stop` before it runs anything |
| Module resolution | 13 cases: relative, absolute-path, query-only, same-origin and runtime URLs; bare specifiers; other origins; credentials; runtime URLs from pack modules and the reverse; a host on a runtime URL | 13 of 13 through `ModuleHost for Loader` | 13 of 13 through `ModuleHost for PackResolver`. |

Engine-specific tests on both sides cover the rest of the contract:

- A queued callback stays rooted until its queue drops, observed through `WeakRef` after a full collection.
- Engine tasks run `FinalizationRegistry` callbacks for a collected cycle.
- Rejection events are dispatched, reported, canceled and withdrawn.
- A checkpoint stops after `CHECKPOINT_ROUNDS` rounds of rejecting listeners (compact).
- The error host functions locate and report errors (compact).

The tests found two more differences:

- A QuickJS-ng `stack` lists only frames, while V8's starts with the message line, so `ScriptErrorReport.stack` differs in format.
- QuickJS-ng columns point at the `new` expression, and V8's at the `throw`. Lines agree.

## V8 dependency inventory

`crates/oxreact-js/tests/engine_inventory.rs` reads source only. Each source file belongs to one subsystem. A new file fails the test until someone classifies it. `uses` counts `v8::` paths outside comments. `scopes` counts mentions of `PinScope`, the V8 scope that every engine-coupled function takes, which roughly counts the functions that need porting. Test modules under `src/` are included.

```sh
cargo test -p oxreact-js --test engine_inventory -- --nocapture
OXREACT_V8_INVENTORY=target/aot/v8-inventory.json \
  cargo test -p oxreact-js --test engine_inventory v8_inventory -- --nocapture
# Another revision, for comparison:
git archive d7b2ae4 crates/oxreact-js/src | tar -x -C /tmp/head-js
OXREACT_V8_INVENTORY_ROOT=/tmp/head-js/crates/oxreact-js \
  cargo test -p oxreact-js --test engine_inventory v8_inventory -- --nocapture
```

| Subsystem | Files | Uses at `d7b2ae4` | Uses, contract 1 | Uses, contract 2 | Scopes now | Most used V8 items |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| DOM bindings | 11 | 270 | 269 | 269 | 130 | `String`, `Array`, `FunctionCallbackArguments`, `ReturnValue` |
| Module loading | 3 | 133 | 133 | 137 | 33 | `String`, `Global`, `Module`, `Promise` |
| Realms and frames | 16 | 130 | 126 | 124 | 86 | `String`, `Integer`, `ContextScope`, `PromiseState` |
| Workers | 2 | 67 | 67 | 65 | 44 | `String`, `Integer`, `ContextScope` |
| Native calls | 5 | 44 | 44 | 44 | 26 | `String`, `Function` |
| Tasks and jobs | 2 | 36 | 36 | 36 | 32 | callback arguments, `tc_scope` |
| Network | 1 | 33 | 33 | 33 | 31 | `String`, `Array`, `ArrayBuffer` |
| Structured clone | 1 | 32 | 32 | 32 | 20 | `ValueSerializer`, `Private`, `Global` |
| Inspection | 8 | 31 | 31 | 31 | 17 | inspector client, `Isolate`, `UniquePtr` |
| Errors | 1 | 25 | 25 | 25 | 15 | `Message`, `tc_scope` |
| Process and isolate | 2 | 22 | 22 | 22 | 0 | `CreateParams`, fatal and OOM handlers |
| Storage | 4 | 10 | 10 | 10 | 18 | `String` |
| Shutdown | 1 | 2 | 0 | 0 | 0 | (was `IsolateHandle`) |
| WebAssembly | 1 | 1 | 1 | 1 | 4 | V8's own WebAssembly |
| V8 adapter | 1 | (new) | 23 | 27 | 8 | |
| **Total** | 59 | 836 | 852 | 856 | 464 | |

`Files` counts the current tree, where the XML parser has left `oxreact-js`; it named no V8 type. The totals barely move, and they were not expected to. The four new uses in module loading and the adapter are new tests under `src/`. Production code lost four uses: the worker's and the document's platform pumps, which now go through `run_engine_tasks`.

What changed is what the code around those calls means. These parts are now contract types and functions that the compact runtime shares or can share:

- module resolution, fetching and their errors;
- rejection text and the checkpoint loop;
- error attribution and native reports;
- worker reports and packet names;
- transfer-list checks.

### What remains V8-specific

- **Realm state.** `Realm` in `document.rs` holds 27 `Global<Function>` entry points into oxreact-dom. Context slots key on V8 contexts.
- **Bindings.** The DOM bindings mention a V8 scope about 130 times, and each binding decodes its own `FunctionCallbackArguments`. The `Bridge`, `DocumentEngine` and `FramePainter` take no V8 types.
- **Module records.** Compiling, linking, `import.meta`, the dynamic-import callback and the on-disk code cache (`module_cache.rs` stores V8 code-cache bytes). Resolution and source text are behind `ModuleHost`.
- **Workers.** Each worker owns a V8 isolate on its own thread. Its turns go through `run_ready` and `run_engine_tasks`, and its reports are `WorkerReport`s. The worker's classic-script loader (`importScripts` and classic entries) still fetches on its own.
- **Structured clone** uses V8's `ValueSerializer` and `ValueDeserializer`. Only the transfer-list check is shared.
- **Errors** are located with V8 `Message` objects. The promise-rejection tracker is an isolate callback. `ScriptErrorObserver` hands observers V8 values, which the inspector needs.
- **Inspection** is the V8 inspector protocol. M2 removes it from the candidate's dependency graph.
- **Process hooks.** V8 fatal-error and OOM handlers, isolate heap limits, heap statistics and memory-pressure notifications.
- **Host-visible names.** The host's memory report labels the heap `"v8"`, and test drivers read `memory.v8`.
- **WebAssembly** is V8's implementation. A compact engine needs its own or must report it missing.

## Overhead

`crates/oxreact-js/tests/document/realm_overhead.rs` runs on the real `StaticDocument` engine through public API only, so the same source builds against every revision. It measures three things:

- Host evaluation round trips: `DocumentRunner::eval("1")`, which includes a checkpoint.
- Style writes, each followed by `getBoundingClientRect()`, which forces a journal flush and a layout.
- `MessageChannel` messages. Each message is one host task followed by a promise job and a checkpoint.

```sh
OXREACT_REALM_BENCH_ROUNDS=5 cargo test -p oxreact-js --test document \
  realm_overhead -- --ignored --nocapture
```

**Contract 2 against contract 1.** The baseline is the `document` test binary built at `8e838ce`, before this step, and the candidate is the working tree. Both are debug builds. Twelve process pairs ran, alternating which variant ran first. Each process runs one warm-up and five rounds and reports per-round medians. The machine has 20 CPUs, and other agents' builds were running (load average 6.0 to 11.4).

| Workload | Baseline median | Candidate median | Paired delta, median (IQR) | Candidate slower |
| --- | ---: | ---: | --- | ---: |
| Task turn with checkpoint | 2.28 µs | 2.33 µs | +1.7 % (−0.6 to +3.7 %) | 8 of 12 |
| Journal flush plus geometry read | 721 µs | 728 µs | 0.0 % (−2.9 to +2.7 %) | 6 of 12 |
| Host evaluation round trip | 1.93 µs | 1.96 µs | +1.7 % (+0.6 to +2.5 %) | 11 of 12 |

- **Host evaluation** costs about 26 ns more per call, consistently. The V8 work per checkpoint is unchanged: one `perform_microtask_checkpoint`, one `is_execution_terminating` and one rejection-slot lookup. The likely cause is the extra non-inlined trait calls of a debug build. This is unverified, and host evaluation serves test control only.
- **Task turns** move by less than their spread. They share the checkpoint, so they may carry the same few tens of nanoseconds.
- **Flush plus geometry** shows no difference.

**Contract 1 against `d7b2ae4`**, from the first step, measured the same way:

- Task turns: −0.2 %.
- Flush plus geometry: +1.9 %, within noise.
- Host evaluation: +4.7 %, about 90 ns per call in a debug build.

The first contract 1 adapter was 15.9 % slower on task turns because it looked up the realm's context slot twice per task. The contract now reads the clock and the queue in one call (`now_and_tasks`).

### Optimized host comparison

Two interleaved runs compared the V8 host at `d7b2ae4` with the V8 host
on the experimental branch at `21d37cd`. Both used `cargo test --profile dist`,
the same current DOM bundle, the same basic pack and identical benchmark
source. To build the original test executable, copy
`tests/document/realm_overhead.rs` and its module declaration in
`tests/document.rs` into the original `oxreact-js` checkout. Set
`OXREACT_REALM_BENCH_ROUNDS=7`, run each executable with
`realm_overhead --ignored --nocapture` and alternate which runs first.
Each run below contains 20 process pairs pinned to CPU 6 on Linux.
The comparison includes other host changes on this branch.

| Per-operation time | First baseline | First candidate | First paired median delta | Repeat paired median delta |
| --- | ---: | ---: | ---: | ---: |
| Task and checkpoint | 735 ns | 749 ns | +1.27% | +1.16% |
| Flush and geometry read | 46.81 µs | 47.56 µs | +1.85% | +1.003% |
| Host eval round trip | 439 ns | 435 ns | −0.93% | −0.18% |

The proposed 1% budget for task turns and flushes was exceeded in both
runs. Task timing varied widely, with interquartile ranges of −2.41% to
+4.15% and −2.39% to +4.94%. The flush slowed down in 19 of 20 pairs
in the first run and 18 of 20 in the repeat. This deserves investigation
before adopting the new interface as the production baseline.

## Compatibility

| Check on the candidate | Result |
| --- | --- |
| `oxreact-types` contract tests (`cargo test -p oxreact-types --lib realm`) | 15 passed |
| `oxreact-js` unit tests | 51 passed: the baseline's 49, less the two XML tests that left with the XML parser, plus V8 conformance, finalization, rooting and the module host |
| `document` suite (shutdown, workers, frames, errors, input, network and more) | 183 passed, 2 ignored, the same as the baseline binary |
| `bootstrap`, `timing`, `v8_embedding`, `window_identity`, `engine_inventory` | 2, 3, 1, 1 and 4 passed |
| React's own react-dom cases (`node tests/react-dom/runtime/run.mjs --react <v>`) | 19.3.1: 42 of 42. 18.3.1: 35 of 36, failing the same Temporal-like text case as the committed results. `results.json` records `engine: { engine: "v8", version, contract: 2 }`. |
| QuickJS-ng counterpart | 10 passed, in a standalone build of `contract.rs` against rquickjs 0.15.0. In the crate they run as `cargo test -p oxreact-compact --lib contract`. |
| `cargo clippy -p oxreact-js -p oxreact-types --tests`, `rustfmt --check` on changed files | No warnings in the changed files. The one `oxreact-types` warning is in `uiir.rs`, which this step does not change. |

## Open questions

- An agreed overhead budget and the cause of the small layout-read regression.
- Whether `CompactDocument::eval` adopts `Evaluate` and returns JSON. Until it does, a trace that compares `eval` output across engines must stringify in script.
- How often a compact realm should pay for an idle cycle collection. Without one, finalizers of collected cycles, including released DOM nodes, wait for the allocator's threshold.
- Whether realm creation becomes an operation. The V8 bootstrap installs oxreact-dom through about 30 named entry points, while compact boots through `compact.js`. A shared table of entry points would let both engines check the same bootstrap.
- Whether `ScriptErrorReport.stack` should be normalized across engines, since V8's includes the message line and QuickJS-ng's does not.
