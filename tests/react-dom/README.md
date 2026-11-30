<!-- SPDX-License-Identifier: MIT -->
# React DOM's own tests in squark-dom

These lanes run ten of react-dom's upstream test files (`ReactDOMRoot`,
`Attribute`, `Component`, `TextComponent`, `EventListener`,
`EventPropagation`, `NestedEvents`, `Input`, `Select` and `Textarea`) from
an unmodified React checkout, with React's own Jest configuration, source
transforms, mocks, setup and fake timers. Only the test environment
changes: the squark-dom environment ([environment.cjs](environment.cjs))
loads the compiled squark-dom into each Jest realm before React's setup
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

Run from the Strange Quark repository root with Node 26.

```sh
timeout 120s npm run build --workspace @strange-quark/dom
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

The Yarn command runs from the Strange Quark root so current npm can start
Yarn without parsing the older checkout's `devEngines` field. A checkout
is about 1 GB with its dependencies.

`--react` takes one version, a comma-separated list or `all`. Without it,
both scripts use `SQUARK_REACT_VERSIONS` (same syntax), or the default
19.0.0 lane. `--source PATH` or `SQUARK_REACT_SOURCE` uses a checkout
elsewhere, for a single lane.

Root `npm test` runs the unit tests here and the default lane, through
`@strange-quark/react-dom-tests`. `SQUARK_REACT_VERSIONS=all npm test` or
`npm run test:all --workspace @strange-quark/react-dom-tests` runs every
lane.

By default `run.mjs` runs each lane's passing cases in squark-dom and fails
unless exactly the inventory's passing cases pass. Its JSON report goes to
`target/react-dom-passing.json` for the default lane and
`target/react-dom-passing-<version>.json` for the others. To rerun a full
lane, exclusions included, use the commands below; the full squark-dom run
exits with Jest's failure status while exclusions are present. With
several lanes, each report gets its version appended to the file name.

```sh
timeout 300s node tests/react-dom/run.mjs --react all --baseline --report target/react-baseline.json
timeout 300s node tests/react-dom/run.mjs --react all --all --report target/react-squark-dom.json
```

`--baseline` uses React's upstream jsdom environment. `--all` uses the
squark-dom environment. The environment supplies MessageChannel tasks and
animation frames using the test realm's timers. The explicit V8
checkpoint and fake-clock scheduling tests live in
[crates/squark-js/tests/timing.rs](../../crates/squark-js/tests/timing.rs).

The environment bundles squark-dom's ESM into one classic script with
esbuild, so Jest runs without `--experimental-vm-modules`. With that flag
Node gives every script Jest compiles its own dynamic-import options,
which bypasses V8's compilation cache, and React's suites, which reset
their modules before each test, run about ten times slower. React 18.3
pins Jest 26, whose Node environment copies few of Node's globals into the
test realm, so the environment copies the rest as Jest 28 and later do,
and every lane starts from the same globals.

## Results

| Lane | jsdom baseline | squark-dom | Excluded | Passing run, warm / cold |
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
objects to simulate native dispatch; they need a squark-dom or runtime
lane for that helper's interaction semantics. React 18.3 does not have
those tests.

`uncaught-error-console` is React 18 only. Its development build runs
render work inside a listener of a fake event (`invokeGuardedCallbackDev`)
so the browser reports what it throws. squark-dom reports an uncaught
listener exception by calling the page's `console.error` with the Error
object, where Chromium reports it to DevTools without calling
`console.error`, and React's console assertions see the extra call. jsdom
sends a string that React's test setup ignores.
