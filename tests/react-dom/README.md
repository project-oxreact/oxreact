<!-- SPDX-License-Identifier: MIT -->
# React DOM 19.0.0 in squark-dom

The source lane uses React [v19.0.0](https://github.com/facebook/react/tree/v19.0.0),
commit `7aa5dda3b3e4c2baa905a59b922ae7ec14734b24`. The Jest configuration
inherits React's stable source transforms, mocks, setup and fake timers.
The squark-dom environment loads the compiled ESM into each Jest VM before
React's setup runs. React and its tests run from an unmodified checkout.

## Reproduce

Run from the Strange Quark repository root with Node 26.

```sh
timeout 180s git clone --depth 1 --branch v19.0.0 https://github.com/facebook/react.git target/react-19.0.0
timeout 360s npx --yes yarn@1.22.22 --cwd target/react-19.0.0 install --frozen-lockfile --ignore-scripts --ignore-engines --non-interactive
timeout 120s npm run build --workspace @strange-quark/dom
timeout 180s node tests/react-dom/run.mjs
```

React's Yarn 1 lockfile pins the upstream test tools. The Yarn command
runs from the Strange Quark root so current npm can start Yarn without
parsing the older React checkout's `devEngines` field. The runner accepts
`--source PATH` or `SQUARK_REACT_SOURCE` if the prepared checkout is elsewhere.

The default command runs the passing case names recorded in
[cases.json](cases.json), across all ten suites, and is wired into root
`npm test` via `@strange-quark/react-dom-tests` (`prepare.mjs` + `run.mjs`). To
rerun the full source inventory, including the exclusions, use the commands
below.
The full squark-dom run exits with Jest's failure status while known
exclusions are present.

```sh
timeout 180s node tests/react-dom/run.mjs --baseline --report target/react-baseline.json
timeout 180s node tests/react-dom/run.mjs --all --report target/react-squark-dom.json
```

`--baseline` uses React's upstream jsdom environment. `--all` uses the
squark-dom environment. The environment supplies MessageChannel tasks and
animation frames using the test realm's timers. The explicit V8
checkpoint and fake-clock scheduling tests live in
[crates/squark-js/tests/timing.rs](../../crates/squark-js/tests/timing.rs).

## Cases

The jsdom baseline passed all 561 cases. squark-dom passed 520 cases in the
same run, and 41 cases are excluded from the default Node lane.

[cases.json](cases.json) gives exact Jest full names grouped by upstream
file and a missing feature or harness dependency for every excluded case.
The parser and selector cases depend on the document-engine bridge.
The upstream tests for batching between different roots use a helper
that patches jsdom's private implementation objects to simulate native
dispatch. They need a squark-dom or runtime lane for that helper's
interaction semantics.

## Runtime lane

The runtime lane runs the 41 excluded cases where the missing features
exist: in squark-js's V8 realm with squark-dom on the real document engine
(`StaticDocument`: the mirror, Stylo's selector matching and html5ever's
fragment parser), with no window or GPU. [runtime/results.json](runtime/results.json)
lists every case with `pass` or `fail`, the reason for each failure, and
a count per missing feature.

```sh
timeout 900 node tests/react-dom/runtime/run.mjs
```

It needs the prepared React checkout (see Reproduce, or pass `--source`),
a built squark-dom and a Rust toolchain. It takes about 10 seconds after
the first `cargo` build of squark-js's tests, and exits non-zero when a
case's status differs from results.json; `--update` rewrites the file.
`--all` runs all 561 cases instead, as a control for the harness, and only
writes `target/react-dom-runtime/report.json`.

The runner has three steps.

1. **Record.** React's upstream jsdom configuration runs the selected
   cases once, unchanged except for a [transform](runtime/record/transform.cjs)
   and a [resolver](runtime/record/resolver.cjs) that wrap React's own
   preprocessor and Jest's default resolver and write down what they
   return. Every selected case must pass in this run.
2. **Bundle.** [bundle.mjs](runtime/bundle.mjs) packs the recorded module
   code and resolutions, the packages Jest runs outside the test realm
   (`expect`, `jest-mock`, `@jest/fake-timers`) and the harness into one
   script, with paths under a virtual `/react` root.
3. **Run.** `cargo test -p squark-js --test document -- --ignored
   react_dom_lane_tests::react_dom_runtime_lane` evaluates the script in
   a fresh document runner per suite, at Jest's URL `http://localhost/`,
   pumps its tasks and frames, and writes the results.

The harness in [runtime/harness](runtime/harness) stands in for Jest, so
module code and resolution come only from the record:
[lane.js](runtime/harness/lane.js) is jest-runtime's CommonJS registry
(`jest.mock` factories, `requireActual`, `resetModules`, `isolateModules`
and jest-resolve's haste-package fallback), jest-circus's `describe`, `it`
and hooks with the name filter and 5-second test timeout, and the
environment's `global`, `process`, `Error.stackTraceLimit` and legacy fake
timers. [node-core.js](runtime/harness/node-core.js) gives the Node
built-ins the recorded modules require; `util.format` is a port of Node's.
[runtime.test.mjs](runtime/runtime.test.mjs), part of this package's
`npm test`, checks that the lane selects exactly the excluded names and
that results.json accounts for each of them, and tests the harness
against Jest's semantics and Node's `util.format`. Run through the same
harness in Node, the Node lane's 520 cases all pass.

One upstream helper is replaced. `simulateEventDispatch` in
`internal-test-utils` swaps jsdom's private `dispatchEvent` implementation
for a fork that awaits a task between listeners. In the lane,
[driver.js](runtime/harness/driver.js) replaces that export: the host
hit-tests the node's centre on a presented frame and delivers native
pointer input, a press and release for `click` and a move onto the node
and off through the page margin for `mouseout`. squark-dom dispatches the
events a user's interaction produces and runs a microtask checkpoint after
each listener, as Chromium does. The replacement checks that exactly one
trusted event of the requested type reached the node.

The harness does not attribute unhandled promise rejections to the
running test, as jest-circus does, because the realm has no
`unhandledrejection` event, and its `util.inspect` prints objects in
Node's style without every detail of Node's.
