<!-- SPDX-License-Identifier: MIT -->
# UI Events, Pointer Events and observer Web Platform Tests (`tests/wpt/ui/`)

These are the WPT subsets for UI Events, Pointer Events, ResizeObserver and
IntersectionObserver, imported from upstream WPT at the revision the other
subsets pin:
[f4d3f2eba09697ebcb2f338b8f2d709a3ce85217](https://github.com/web-platform-tests/wpt/tree/f4d3f2eba09697ebcb2f338b8f2d709a3ce85217).

The pages live in the shared tree, [../vendor/](../vendor/), at their upstream
paths (`uievents/`, `pointerevents/`, `resize-observer/`,
`intersection-observer/`, and the `resources/`, `common/`, `css/support/`,
`fonts/` and `images/` files they load). They are **unmodified upstream
files**; the [BSD 3-Clause licence](../vendor/LICENSE.md) applies to them,
except `fonts/Ahem.ttf`, which its name table puts in the public domain (CC0
where that is not recognised).

The `iframes` subset covers iframe load and srcdoc replacement, Window and
Document identity, indexed and named access, custom element registries and
lifecycle callbacks, and window messaging. All 20 lifecycle subtests that
insert or remove custom elements in an iframe document pass in both engines.
The promise-job incumbent page checks the reply window for each
`MessageEvent.source`, including the backup incumbent stack cases.

The `popover` subset is the HTML popovers directory (`html/semantics/popovers/`) and
the `close-watcher`, `interestfor` and shadow-dom focus-navigation helper pages it loads, in
the packed native runtime only (the pages need layout, input and focus). It leaves out the
files Chromium itself does not pass at the pinned build. What does not pass in Oxreact has an entry
in [expected-failures.json](expected-failures.json) with the reason: `command` and
`commandfor` invokers, `interestfor`, declarative shadow DOM, element fullscreen, the
`overlay` property, CSS anchor positioning, touch input and `document.currentScript` are not
implemented. The rest are open failures with the symptom; each fix removes its entries.

The `editing-host` subset runs contenteditable reflection in Node and focus-selection and
selection/anchor-removal in the packed runtime. Both page tests use element IDs as Window
globals. All four native subtests currently fail at that lookup. In anchor-removal this
happens before testdriver starts its drag. Pinned Chromium passes the case that reads the
anchor before removal. Without that read it returns the remaining child text node
([Chromium issue 379275917](https://crbug.com/379275917)). Document-runner tests cover host focus, Tab
navigation and removal of a selected anchor using explicit element references.

## Lanes

[cases.json](cases.json) lists each subset's cases by lane. A case is an
upstream file, with its `<meta name="variant">` query when it has variants
(`pointerevents/pointerevent_click_is_a_pointerevent.html?mouse`).

| Lane | Runs in | Cases |
| --- | --- | --- |
| `node` | oxreact-dom in Node ([../run.mjs](../run.mjs)), no layout, style or selectors | event constructors, `getModifierState`, legacy `init*Event`, IDL attributes |
| `native` | the packed native runtime, through test-control | everything that needs layout, style, hit testing or input |
| `chromium` | Chromium only | pen and touch cases: test-control input has a mouse only |

**Chromium runs every case in every lane**, so each expected result is checked
against the reference. The pinned Chromium is the one `scripts/chromium-path.mjs`
finds, with the same flags as the canvas subset.

Each subset by lane (cases; a file with variants counts once in the files
column):

| Subset | Files | `node` | `native` | `chromium` |
| --- | --- | --- | --- | --- |
| Iframes (HTML, custom elements and web messaging) | 13 | 0 | 13 | 0 |
| UI Events (`uievents/`) | 54 | 12 | 43 | 0 |
| Pointer Events (`pointerevents/`) | 144 | 3 | 95 | 76 |
| ResizeObserver (`resize-observer/`) | 32 | 0 | 32 | 0 |
| IntersectionObserver (`intersection-observer/`) | 97 | 0 | 97 | 0 |

The Node lane holds the files that need nothing but oxreact-dom's JavaScript:
the Node runner has no selector engine, style or layout, so a file that calls
`querySelector` or `getComputedStyle` runs natively instead.

## Input: testdriver.js

Most UI Events and Pointer Events files drive input through
`test_driver.click`, `test_driver.send_keys` and `test_driver.Actions`.
[testdriver-vendor.js](testdriver-vendor.js) is served in place of upstream's
empty `/resources/testdriver-vendor.js`, as a WPT vendor integration does. It
queues each request on the page; the runner polls the queue and performs it
with [actions.mjs](actions.mjs), which follows WebDriver's actions model (ticks,
pauses, durations, `pointer` and element origins, key values, click counts,
Release Actions at the end of a file):

- **Chromium**: CDP `Input.dispatchMouseEvent` (mouse and pen, with pressure
  and tilt), `Input.dispatchTouchEvent` (touch) and `mouseWheel`; keys through
  Playwright's keyboard, which knows the US layout's codes.
- **Native**: test-control `input.pointer`, `input.key` and `input.wheel`.
  Each request first waits for `frame.nextPresented`, since the runtime
  hit-tests against its last presented frame. Pen and touch sources are
  rejected, which is why those cases are in the `chromium` lane.

Element origins are resolved in the page to the element's in-view centre
before the request leaves it.

## Expected failures

[expected-failures.json](expected-failures.json) has one map per engine,
`file` or `file::subtest` → the observed reason. The Chromium map records
reference failures per subtest, including the iframe subset. A case passes when every
subtest passes or fails with an expected reason; an expected failure that
passes makes the run fail as **stale**, so the list stays true.

The Node lane expects two: `UIEvent.pseudoTarget` and the tentative
`PointerEvent.persistentDeviceId` are not implemented. Each failing iframe assertion has its
own expectation. The same pages yield 187/194 passing assertions in pinned Chromium and 142/194
in the native runtime. The native lifecycle failures involve XHR-created
documents and template document ownership. Other gaps include access to a
discarded Window, named element globals and blob URL navigation.

Existing UI pages also exercise frames. The expectation file identifies
requirements such as body onload content attributes, pointer lock, raw pointer
updates, and observing an element or Document root from a different realm.
Pages that cannot start or finish the harness report that failure separately.

The original four subsets also recorded these independent native gaps at import.

| Missing feature | Files |
| --- | --- |
| event handler content attributes (`<body onload="...">`) are not compiled | 38 |
| named access on Window (elements by id as globals) | 34 |
| `document.elementsFromPoint`, which testdriver's `click` and `send_keys` need | 10 |
| IntersectionObserver root and intersection rects differ (not investigated yet) | 10 |
| IntersectionObserver geometry for SVG targets | 7 |
| boundary events after the element under the pointer is removed, moved or re-appended | 7 |
| recorded event sequences differ (not investigated yet) | 7 |
| CSS `zoom`; vertical writing modes | 4 each |
| `clip-path` in IntersectionObserver; ResizeObserver on SVG; `pointerrawupdate`; image map hit testing; root-element hit testing outside every box; `touch-action` parsing; compatibility mouse events after the pointer target is removed; wheel events (not investigated yet); the runtime exits on "frame paths exceed the Vello atlas extent" | 2 each |
| `loading=lazy`; IntersectionObserver `scrollMargin` and non-px margins; observing a target in a detached document; `Element.animate`; client rects of `<video>`; coalesced events of trusted moves; chorded-button capture; the `outerHTML` setter; ResizeObserver event-loop order; an SVG top-level document; `TextEvent` | 1 each |

Reasons marked "not investigated yet" name the symptom, not the cause.

## Not imported

The four directories hold 519 HTML and SVG pages outside `resources/`,
`support/` and `crashtests/` at this revision, plus four `idlharness`
scripts. Left out:

- **Reftests and other pages without `testharness.js`**: 59. They need a
  screenshot comparison, not this harness.
- **Manual tests** (`*-manual.html`): 11; they need a person.
- **wptserve substitution** (`.sub.` files and `{{host}}` templates): 9, and
  the six `uievents/textInput/` pages whose `support/*.sub.js` script is
  generated. This runner serves files as they are.
- **`idlharness`** (`*/idlharness*.window.js`): 4. They fetch
  `/interfaces/*.idl` and check every IDL member's shape; an IDL subset is
  its own piece of work.
- **IntersectionObserver v2** (`intersection-observer/v2/`, `trackVisibility`
  and `delay`): 41 pages. It is a WICG proposal outside the
  IntersectionObserver spec.
- **Cases that fail in the pinned Chromium under this runner**: 128 of the
  519 cases that the 440 testharness pages give with their variants (9 of
  them v2, 6 the textInput pages), among them 28 pen and touch cases whose boundary or
  capture expectations need a real digitizer, pages that need a second
  origin or pointer lock, and `pointerevent_to_slotted_target.html?pen`,
  which is flaky there. Nothing they would verify could be checked against
  the reference.

`resources/testdriver-vendor.js` is not vendored: upstream's is empty, and
[testdriver-vendor.js](testdriver-vendor.js) takes its place.

## Running

```bash
# Chromium (every lane), the Node lane, the native lane
node tests/wpt/ui/run.mjs
node --experimental-vm-modules tests/wpt/ui/run.mjs --engine node
node tests/wpt/ui/run.mjs --engine native

# One subset or file; JSON; a report without the exit code
node tests/wpt/ui/run.mjs --subset resize-observer --engine native
node tests/wpt/ui/run.mjs --filter pointerevent_click --verbose
node tests/wpt/ui/run.mjs --engine native --report-only --out tests/results/wpt-ui/native.json
```

Results go to `tests/results/wpt-ui/<engine>.json`. `npm test` in
`@oxreact/wpt` runs Chromium and the Node lane; the native lane runs
there when `OXREACT_GPU_TESTS=1` and reports `blocked` when `oxreact` and
`oxreact-runtime` are not built (`OXREACT_BIN`, `OXREACT_RUNTIME_BIN` and
`OXREACT_GPU_ADAPTER` override the defaults).

Wall times on a 32-thread Linux machine: Chromium about 85 s for all 358
cases, the Node lane under a second, the native lane about 14 minutes for its
267 cases on a hardware adapter, most of it in expected failures that wait
for testharness.js's 10 s timeout.

The lanes poll the page every 25 ms. Polling faster starves
`requestAnimationFrame` in a headless runtime, which ticks a frame a page
asked for only after a frame interval without a test-control call.
