<!-- SPDX-License-Identifier: MIT -->
# Experimental QuickJS-ng document host

`CompactDocument` runs one application pack on its creating thread. The host
passes a shared immutable pack and a CSS viewport to `open`. Use
`open_configured` to attach services such as a synchronous canvas reader
before the first app script. Each document owns its VM, callback roots,
module registry, timers and pending promise rejection records. Dropping the
document releases the roots before the context. Call `shutdown` explicitly
to deliver close events, drain IndexedDB and flush local storage.

* `eval` runs a classic script, converts the completion value to a string,
  drains jobs and flushes DOM changes. Use `JSON.stringify` for structured
  observations. Exceptions include the operation and available JS frames.
* `pump` handles a bounded slice of due tasks with job checkpoints between
  callbacks. A posted task's optional continuation runs after its jobs.
  `frame` also runs the animation snapshot and idle work. Use `next_wake`
  and the bridge waker for scheduling. Unsettled module evaluation stays
  rooted across turns.
* The build script compiles the shared DOM TypeScript in Cargo's output
  directory. The loader keeps embedded runtime modules private and resolves
  app scripts against the pack origin. Query and fragment identify modules
  independently of the asset path. Cycles and live bindings use the VM's
  module registry.
* A source pack runs on QuickJS-ng directly. A compact manifest selects
  verified module bytecode and embedded DOM bytecode on native builds.
  Verification recompiles locally, and the parser and source remain
  available for classic, inline and dynamic code. Invalid artifacts fail
  startup. There is no strict AOT or size claim.

## Headless checks

Run after installing the repository's npm dependencies.

```sh
CARGO_BUILD_JOBS=2 timeout 300s cargo test --locked -p oxreact-compact --lib -- --test-threads=1 --nocapture
CARGO_BUILD_JOBS=2 timeout 300s cargo test --locked -p oxreact-compact --test indexed_db --test workers -- --test-threads=1
```

The tests build unchanged Counter and the conditional React fixture into
temporary directories, construct real packs and send pointer input using
layout hit testing. At 800 × 600, the V8 reference and the two QuickJS modes
produced count 2, history `+1 → 1` and `+1 → 2`, focus on the increment
button and an immediate card width change from 360 to 407 CSS pixels.
The conditional fixture mounted at 2, batched two increments to 4, measured
40 to 120 pixels, then cleaned up on reset and unmount. The compact test also
checks the focused AccessKit button's role and accessible name.

The integration tests cover persistent IndexedDB across document restarts
and worker messaging, errors and teardown in source and bytecode modes.
Separate Linux desktop traces using software Vulkan also drew and selected
an Excalidraw rectangle in both modes. With workers enabled, both Workbench
packs opened the Monaco diff editor on “Compare with saved” and shut down
cleanly. These are individual interaction checks.

## Compatibility observations

`tests/semantics.js` is a single expression for the reference host and
`CompactDocument::eval`. On Linux the V8 reference passed 12 of 12 checks.
The default candidate passed 9 of 12, including BigInt, numeric coercion,
dynamic evaluation, proxies, Unicode sets, named regular-expression groups
with lookbehind, WeakRef and presence of FinalizationRegistry. The probe
does not verify finalizer timing.

| Check | QuickJS-ng observation |
| --- | --- |
| Intl | ICU4X-backed decimal NumberFormat and numeric toLocaleString support a limited locale and option set. DateTimeFormat is absent. |
| Worker | Dedicated workers require explicit `OXREACT_COMPACT_WORKERS=1`. |
| WebAssembly | Absent. |
| Error stack | The stack includes the error heading and available JS frames. |

QuickJS-ng also parsed a nested `new new Proxy(...)()` differently from
V8 during custom-element registration. The shared DOM creates the proxy
first and constructs it separately. The compact realm supplies legacy
RegExp captures from successful matches. Structured cloning covers a
subset of browser values and transfers. Cross-realm behavior, full browser
compatibility, binary attribution and three-platform packaging remain
open gates in [the implementation notes](../../docs/compact-aot.md). Keep this candidate experimental and the
V8 reference separate.
