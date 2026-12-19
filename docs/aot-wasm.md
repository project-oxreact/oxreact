<!-- SPDX-License-Identifier: MIT -->
# WebAssembly on QuickJS-ng

**Keep this experiment isolated.** A Rust interpreter can run a useful
subset of the WebAssembly JavaScript API in QuickJS-ng. The measured
increment was 1.22 MiB. The subset excludes public memory objects and
several common calling conventions. Advertising it in an application
could cause a library to choose an incompatible code path.

The [probe](../tests/aot/wasm/Cargo.toml) has its own workspace and
lockfile, is unpublished and has no default features. Only the probe's
`interpreter` feature installs the global. The shipping runtimes, app
packs and V8 default are unchanged.

## Reproduce

From the repository root, run the comparison against Node's V8.

```sh
timeout 540s node tests/aot/wasm/run.mjs
```

For the additional Oxreact comparison, use a trusted V8 reference with
test control enabled and the same empty shell pack as the engine probes.

```sh
timeout 540s node tests/aot/wasm/run.mjs \
  --reference target/aot/final2/bound/reference \
  --pack target/aot/fixtures/A/shell.oxpak
```

The [runner](../tests/aot/wasm/run.mjs) builds both variants with
`--locked --release -j2` under `target/aot/gates/wasm/target`, copies each
binary before rebuilding, and writes the hashes, results and individual
timings to `target/aot/gates/wasm/report.json`. It records a null Oxreact
reference when only Node was tested. Each run replaces these local outputs.

## Linux x86-64 measurement

The host used an Intel Core Ultra 7 265KF, rustc 1.98.1, Node 26.13.1
and rquickjs 0.15.0. Both executables used thin LTO, one codegen unit,
no debug info and stripped symbols, matching the root dist settings.
Both included the same clock, native addition function and JS runner.

| Executable | Bytes | SHA-256 prefix |
| --- | ---: | --- |
| QuickJS-ng control | 1,756,632 | `131dce49996d` |
| QuickJS-ng with wasmi and bridge | 3,036,248 | `60e1f8ef80ce` |
| Increment | 1,279,616 | |

The increment includes the validator, interpreter, JS API and Rust
bindings. Link-time sharing with the full compact host is unmeasured.
These sizes describe standalone executables only.

[The timing loop](../tests/aot/wasm/bench.js) checks the same integer
sum on each path. It warms each path twice and reverses the test order
on alternating passes. Each measured block performs 20,000 calls.
Compilation and instantiation occur outside the timed blocks.

| Path | Median ns/call | Range of 10 block averages, ns/call |
| --- | ---: | ---: |
| Control JS addition | 24.43 | 24.29–36.92 |
| Control JS to Rust addition | 46.25 | 46.10–48.34 |
| Enabled JS addition | 23.23 | 22.97–25.09 |
| Enabled JS to Rust addition | 51.78 | 46.78–56.79 |
| JS to exported Wasm addition | 347.72 | 328.45–499.27 |
| Same operation with an imported JS identity callback | 381.48 | 373.22–661.98 |

The exported function includes argument conversion, the store borrow,
fuel reset and interpretation. The imported callback adds a return trip
through Rust to JS. Its median was about 34 ns higher in this run. The
ranges overlap. These are repeated blocks within one process per variant.
They cannot establish an independent-run confidence interval or predict
application performance.

## Compatibility and failure handling

The [same test body](../tests/aot/wasm/cases.js) matched **27 of 27**
observations against both Node V8 and headless Oxreact V8 (reference
`09da7d705e38`, pack `bce1eeb0b885`). This includes the promise chain from
`asynchronous_wasm_instantiation_is_serviced_without_frames`, both
instantiation overloads, typed-array offsets and snapshotting, integer
coercion and overflow, private memory shared among exports and isolated
across instances, callbacks, thrown JS object identity and recovery from
traps. Negative cases compare exception classes. The control exposes no
WebAssembly global. The coverage count is specific to these fixtures.

The [bridge](../tests/aot/wasm/src/bridge.rs) validates and translates
actual binary modules with wasmi. A realm-local weak map associates each
JS module with its Rust factory. Export closures share a store per
instance. JS owns callback references between invocations. Rust borrows
those references for the start function or an export call and clears
them on success and failure. A callback that reenters the same store
gets a runtime error. Each process runs one realm on one thread.

The [policy tests](../tests/aot/wasm/limits.js) passed 10 checks including
oversized input, initial allocation, growth, infinite start and export
loops, reentry, recovery and quotas. The runner also checks the script
size limit, an unresolved promise and the QuickJS interrupt.

| Resource | Probe limit |
| --- | --- |
| Script and QuickJS | 256 KiB source, 32 MiB JS heap, 512 KiB JS stack |
| Compilation | 64 KiB per module, strict wasmi limits, 32 compilation attempts after input checks per realm |
| Instantiation | 32 attempts after import resolution per realm, one store per instance |
| Store | One linear memory up to 1 MiB and one table up to 1,024 elements |
| Wasm execution | 100,000 fuel per start or export, 64 calls deep, 64 KiB value stack |
| Time | QuickJS interrupt after five seconds and eight-second child timeout |

Fuel accounts for interpreted instructions. It does not meter translation
or JS callback work. The outer process timeout covers the whole child.
The allocation limits do not bound total process RSS. Use trusted test
scripts only.

## Remaining work and dependency decision

Exports can receive i32 values and return zero or one i32. Imports are
unary i32 functions. Compiling a valid module outside that interface can
raise a probe-specific compile error. The [JS layer](../tests/aot/wasm/src/api.js)
returns promises but performs translation and instantiation synchronously.
Background compilation, browser scheduling, streaming, module reflection,
public memory/table/global objects, i64 and floating-point boundaries,
multi-value exports, SIMD, shared memory, workers and cross-realm transfer
remain outside this experiment. There is no WASI or filesystem import.

The locked wasmi 2.0.6 family declares MIT/Apache-2.0. The added normal
dependencies are wasmi, wasmi_core, wasmi_ir, wasmi_collections, wasmparser,
bitflags, spin and libm. Each offers an MIT option in its Cargo metadata.
The experiment selects that option. Keep the lockfile and review upstream
validator and interpreter changes together when updating it. The build
uses stable Rust and portable dispatch with validation enabled. Only
Linux x86-64 was exercised. macOS and Windows still need local builds,
the same differential tests and size measurements. Shipping would also
require dependency and notice review, resource accounting in the host,
and application evidence for the supported API surface.
