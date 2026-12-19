# Strict stack frames and compact precalculation

A strict function with a single visible call can still receive a different
argument on QuickJS-ng 0.18.0. The [regression test](../tests/aot/precalculate/stack-policy.test.mjs)
runs one source pack on the V8 reference runtime and the compact runtime,
then builds and executes compact bytecode through the CLI.

## Reproduce

With the three development binaries in `target/dist`, run from the repo root

```sh
node --test tests/aot/precalculate/stack-policy.test.mjs
```

To select other local builds, set `OXREACT_BIN` to the CLI,
`OXREACT_RUNTIME_BIN` to the V8 runtime with headless test control and
`OXREACT_COMPACT_BIN` to the compatible compact developer binary with
headless evaluation. The test writes its fixture and packs in a temporary
directory. It skips the app build and installer and uses no network.

## What the program observes

The sole reference to the module-private function `candidate` is
`candidate(2)`. While that call is active, a helper sets
`Error.prepareStackTrace` to return the frames and saves the result of
`getFunction()` for each. It restores the hook in `finally`. After the
original call returns, the module tries to call the saved function with
`40`. A separate classic script checks that the engine can reveal a sloppy
frame before a strict frame intervenes.

| Observation | V8 | QuickJS-ng 0.18.0 |
| --- | --- | --- |
| Sloppy control can recover itself | yes | yes |
| Three strict module frames and their sloppy caller | all `undefined` | all functions |
| First result | 3 | 3 |
| Call through the recovered function | unavailable | 41 |

The negative control replaces `return value + 1` by `return 3` by hand.
QuickJS-ng then returns 3 for **both** calls. No compiler option enables
this substitution during the test.

The CLI builds the same input with defaults, `--no-precalculation` and
`--experimental-precalculation`. The test checks the report, packed module
text, source and bytecode hashes, and headless execution. Both calls keep
their answers in every mode. Only the experimental build folds the
independent `6 * 7` to a padded `42` in the same function. The recovered
function's string representation changes too. This is a concrete instance
of the [documented source reflection limitation](aot-precalculation.md#limitations)
even when numeric results agree.

## Which proof depends on the engine

The compiler's [collector](../crates/oxreact-compiler/src/precalculate/collect.rs)
checks strictness, binding identity, escape and direct references.
[Parameter propagation](../crates/oxreact-compiler/src/precalculate.rs)
also needs every possible call to be accounted for. The parameter seeds
from `prove` require both `closed_calls` and `locals`. The
[compact CLI](../crates/oxreact-cli/src/aot/optimize.rs) uses default passes
with position-preserving layout when experimental rewriting is requested.
Those defaults leave `closed_calls` off.

The [evaluator](../crates/oxreact-compiler/src/precalculate/eval.rs) also
records direct calls during ordinary analysis. Their arguments only seed
the generic body through that gated proof. Guarded specialization checks
the actual argument and keeps a generic fallback. Captured constants use
initialization and write checks. Write-once bindings and dead operands
do not require an exhaustive caller list. This audit found no second
optimization that assumes strict frames are hidden.

Any future use of unguarded parameter propagation needs evidence that
script cannot recover the strict function or otherwise introduce untracked
calls, in addition to the static proof. A change in either engine's frame
visibility warrants rerunning this witness and reviewing that prerequisite.
The test covers the observed mechanism and the emitted code for this
program. It cannot prove that every possible caller is known.
