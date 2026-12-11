<!-- SPDX-License-Identifier: MIT -->
# React DOM's own tests in oxreact-dom

These lanes run ten of react-dom's upstream test files (`ReactDOMRoot`,
`Attribute`, `Component`, `TextComponent`, `EventListener`,
`EventPropagation`, `NestedEvents`, `Input`, `Select` and `Textarea`) from
an unmodified React checkout, with React's own Jest configuration, source
transforms, mocks, setup and fake timers. Only the test environment
changes: the oxreact-dom environment ([environment.cjs](environment.cjs))
loads the compiled oxreact-dom into each Jest realm before React's setup
runs, in place of jsdom. All ten files exist in every lane.

| Lane | Tag | Commit | Jest | Inventory |
| --- | --- | --- | --- | --- |
| 19.0.0 (default) | [v19.0.0](https://github.com/facebook/react/tree/v19.0.0) | `7aa5dda3b3e4c2baa905a59b922ae7ec14734b24` | 29.7 | [cases.json](cases.json) |
| 18.3.1 | [v18.3.1](https://github.com/facebook/react/tree/v18.3.1) | `f1338f8080abd1386454a10bbf93d67bfe37ce85` | 26.6 | [cases-18.3.1.json](cases-18.3.1.json) |
| 19.3.1 (npm `latest`) | [v19.3.1](https://github.com/facebook/react/tree/v19.3.1) | `61aa00df822d0eb76d0362eb8b6fdd3527693efe` | 30.4 | [cases-19.3.1.json](cases-19.3.1.json) |

[versions.mjs](versions.mjs) pins each lane to the commit its tag points
at, and both scripts refuse a checkout at any other commit or with
modified tracked files. Every lane runs React's `stable` release channel
in development mode.

## Reproduce

Run from the Oxreact repository root with Node 26.

```sh
timeout 120s npm run build --workspace @oxreact/dom
timeout 600s node tests/react-dom/prepare.mjs --react all
timeout 300s node tests/react-dom/run.mjs --react all
```

`prepare.mjs` clones each tag into `target/react-<version>` and installs
the checkout's locked test dependencies with Yarn 1.22.22 (19.x pins it in
`packageManager`; 18.3.1 pins no Yarn but has a Yarn 1 lockfile):

```sh
timeout 180s git clone --depth 1 --branch v18.3.1 https://github.com/facebook/react.git target/react-18.3.1
timeout 360s npx --yes yarn@1.22.22 --cwd target/react-18.3.1 install --frozen-lockfile --ignore-scripts --ignore-engines --non-interactive
```

The Yarn command runs from the Oxreact root so current npm can start
Yarn without parsing the older checkout's `devEngines` field. A checkout
is about 1 GB with its dependencies.

`--react` takes one version, a comma-separated list or `all`. Without it,
both scripts use `OXREACT_REACT_VERSIONS` (same syntax), or the default
19.0.0 lane. `--source PATH` or `OXREACT_REACT_SOURCE` uses a checkout
elsewhere, for a single lane.

Root `npm test` runs the unit tests here and the default lane, through
`@oxreact/react-dom-tests`. `OXREACT_REACT_VERSIONS=all npm test` or
`npm run test:all --workspace @oxreact/react-dom-tests` runs every
lane.

By default `run.mjs` runs each lane's passing cases in oxreact-dom and fails
unless exactly the inventory's passing cases pass. Its JSON report goes to
`target/react-dom-passing.json` for the default lane and
`target/react-dom-passing-<version>.json` for the others. To rerun a full
lane, exclusions included, use the commands below; the full oxreact-dom run
exits with Jest's failure status while exclusions are present. With
several lanes, each report gets its version appended to the file name.

```sh
timeout 300s node tests/react-dom/run.mjs --react all --baseline --report target/react-baseline.json
timeout 300s node tests/react-dom/run.mjs --react all --all --report target/react-oxreact-dom.json
```

`--baseline` uses React's upstream jsdom environment. `--all` uses the
oxreact-dom environment. The environment supplies MessageChannel tasks and
animation frames using the test realm's timers. The explicit V8
checkpoint and fake-clock scheduling tests live in
[crates/oxreact-js/tests/timing.rs](../../crates/oxreact-js/tests/timing.rs).

The environment bundles oxreact-dom's ESM into one classic script with
esbuild, so Jest runs without `--experimental-vm-modules`. With that flag
Node gives every script Jest compiles its own dynamic-import options,
which bypasses V8's compilation cache, and React's suites, which reset
their modules before each test, run about ten times slower. React 18.3
pins Jest 26, whose Node environment copies few of Node's globals into the
test realm, so the environment copies the rest as Jest 28 and later do,
and every lane starts from the same globals.

## Results

| Lane | jsdom baseline | oxreact-dom | Excluded | Passing run, warm / cold |
| --- | --- | --- | --- | --- |
| 19.0.0 | 561/561 | 520/561 | 41 | 8 s / 12 s |
| 18.3.1 | 512/517, 5 skipped upstream | 476/517 | 36 | 4 s / 7 s |
| 19.3.1 | 567/567 | 525/567 | 42 | 8 s / 13 s |

The times are the wall time of `run.mjs` for one lane, with a warm or an
empty Jest transform cache, on a Linux desktop. The five 18.3.1 cases
skipped upstream are `xit` cases in `ReactDOMTextComponent-test.js`, listed
as `skippedUpstream` in the inventory.

Each inventory gives exact Jest full names grouped by upstream file, and a
missing feature or harness dependency for every excluded case:

| Reason | 19.0.0 | 18.3.1 | 19.3.1 |
| --- | --- | --- | --- |
| `html-fragment-parser` | 31 | 28 | 32 |
| `selector-queries` | 8 | 5 | 8 |
| `native-event-test-lane` | 2 | | 2 |
| `uncaught-error-console` | | 3 | |

The parser and selector cases depend on the document-engine bridge, which
the Node lanes do not have. The upstream tests for batching between
different roots use a helper that patches jsdom's private implementation
objects to simulate native dispatch; they need an oxreact-dom or runtime
lane for that helper's interaction semantics. React 18.3 does not have
those tests.

`uncaught-error-console` is React 18 only. Its development build runs
render work inside a listener of a fake event (`invokeGuardedCallbackDev`)
so the browser reports what it throws. oxreact-dom reports an uncaught
listener exception by calling the page's `console.error` with the Error
object, where Chromium reports it to DevTools without calling
`console.error`, and React's console assertions see the extra call. jsdom
sends a string that React's test setup ignores.

## Runtime lane

The runtime lane runs each React lane's excluded cases where the missing
features exist: in oxreact-js's V8 realm with oxreact-dom on the real
document engine (`StaticDocument`: the mirror, Stylo's selector matching
and html5ever's fragment parser), with no window or GPU. A results file
beside each inventory lists every excluded case with `pass` or `fail`, the
reason for each failure, and a count per missing feature.

| Lane | Results | Passing | Parser | Selectors | Native events | Uncaught error |
| --- | --- | --- | --- | --- | --- | --- |
| 19.0.0 | [results.json](runtime/results.json) | 41/41 | 31/31 | 8/8 | 2/2 | |
| 18.3.1 | [results-18.3.1.json](runtime/results-18.3.1.json) | 35/36 | 28/28 | 5/5 | | 2/3 |
| 19.3.1 | [results-19.3.1.json](runtime/results-19.3.1.json) | 42/42 | 32/32 | 8/8 | 2/2 | |

The three `uncaught-error-console` cases are excluded from the Node lane
for one reason: without an inspector, oxreact-dom reports an exception thrown
by a listener by calling the page's `console.error` with the Error, which
Chromium does not do, and React 18's patched `console.error` throws on it or
counts it. In the runtime lane one of them still fails, because it counts the
call. The other two, which expect the Temporal-like `valueOf` error from
`ReactDOMAttribute` and `ReactDOMTextarea`, pass since the runtime calls
listeners itself (`host.callListener`, 3e25bd1): the throw of the patched
`console.error` (`format.replace is not a function` on an Error argument) no
longer escapes the dispatch in place of the error under test, as no page
`console.error` could change an event dispatch in Chromium. The call itself
is still made.

```sh
timeout 900 node tests/react-dom/runtime/run.mjs --react all
```

It needs the prepared React checkouts (see Reproduce, or `--source` for
one lane), a built oxreact-dom and a Rust toolchain. `--react` selects lanes
as `run.mjs` does, defaulting to 19.0.0. After the first `cargo` build of
oxreact-js's tests a lane takes 5 to 10 seconds. The runner exits non-zero
when a case's status differs from the results file; `--update` rewrites
the files. `--all` runs every case of the ten suites instead, as a control
for the harness, and only writes `target/react-dom-runtime/<version>/report.json`;
on this branch it passes 561/561 on 19.0.0, 567/567 on 19.3.1 and 511/512
on 18.3.1, where only the `ReactDOMTextComponent` case above fails.

The runner has three steps per lane.

1. **Record.** React's upstream jsdom configuration runs the selected
   cases once, unchanged except for a [transform](runtime/record/transform.cjs)
   and a [resolver](runtime/record/resolver.cjs) that wrap React's own
   preprocessor and Jest's default resolver and write down what they
   return. Every selected case must pass in this run.
2. **Bundle.** [bundle.mjs](runtime/bundle.mjs) packs the recorded module
   code and resolutions, the packages Jest runs outside the test realm
   (`expect`, `jest-mock`, `@jest/fake-timers` and, for Jest 26,
   jest-jasmine2's spies) and the harness into one script, with paths under
   a virtual `/react` root.
3. **Run.** `cargo test -p oxreact-js --test document -- --ignored
   react_dom_lane_tests::react_dom_runtime_lane` evaluates the script in
   a fresh document runner per suite, at Jest's URL `http://localhost/`,
   pumps its tasks and frames, and writes the results.

The harness in [runtime/harness](runtime/harness) stands in for Jest, so
module code and resolution come only from the record:
[lane.js](runtime/harness/lane.js) is jest-runtime's CommonJS registry
(`jest.mock` factories, `requireActual`, `resetModules`, `isolateModules`
with Jest 26's or Jest 29 and 30's registry rule, and jest-resolve's
haste-package fallback), jest-circus's `describe`, `it` and hooks with the
name filter and 5-second test timeout, jasmine2's hook order, failure
rules, `jasmine.getEnv()` and spies for React 18.3's Jest 26, and the
environment's `global`, `process`, `Buffer`, `Error.stackTraceLimit` and
legacy fake timers. [node-core.js](runtime/harness/node-core.js) gives the
Node built-ins the recorded modules require; `util.format` is a port of
Node's. [runtime.test.mjs](runtime/runtime.test.mjs), part of this
package's `npm test`, checks that each lane selects exactly the excluded
names and that its results file accounts for each of them, and tests the
harness against Jest's semantics and Node's `util.format` and `Buffer`.
Run through the same harness in Node, every Node-lane passing case of all
three lanes passes.

One upstream helper is replaced. `simulateEventDispatch` in
`internal-test-utils` (React 19) swaps jsdom's private `dispatchEvent`
implementation for a fork that awaits a task between listeners. In the
lane, [driver.js](runtime/harness/driver.js) replaces that export: the
host hit-tests the node's centre on a presented frame and delivers native
pointer input, a press and release for `click` and a move onto the node
and off through the page margin for `mouseout`. oxreact-dom dispatches the
events a user's interaction produces and runs a microtask checkpoint after
each listener, as Chromium does. The replacement checks that exactly one
trusted event of the requested type reached the node.

The harness does not attribute unhandled promise rejections to the
running test, as Jest does, because the realm has no `unhandledrejection`
event, and its `util.inspect` prints objects in Node's style without every
detail of Node's.
