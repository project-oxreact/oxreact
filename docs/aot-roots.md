<!-- SPDX-License-Identifier: MIT -->
# Compiler-owned roots (experimental, M7)

This [experimental compiler](compact-aot.md) selects an owner before a root
mounts. The owner stays the same until unmount. The local CLI preview
requires an explicit flag and a source declaration. Normal builds are unchanged.

The compiler targets a standalone **VM-free native app** (`oxreact-roots-app`, feature `native`). An opted-in app whose whole
document qualifies runs as a desktop window with no JavaScript engine, React, react-dom or JavaScript DOM. It uses the
shared Oxreact style, layout, text, paint, compositor and GPU crates, and a native input controller in place of
@oxreact/dom's. It stays opt-in and separate from every shipped binary.

Code: `crates/oxreact-roots`. Fixtures, harness and evidence scripts: `tests/aot/roots/`.

## Build the local preview

Run these commands from the repository root. Keep the executable local.
The preview accepts test controls and external packs.

```sh
timeout 1800s cargo build --locked --profile dist -p oxreact-cli -p oxreact-compact
timeout 1800s cargo build --locked --profile dist -p oxreact-roots \
  --no-default-features --features native --bin oxreact-roots-app
mkdir -p target/preview
project=tests/aot/roots/fixtures/counter
OXREACT_AOT_DIR="$PWD/target/preview/root-report" timeout 90s target/dist/oxreact build "$project" \
  --runtime compact --experimental-compiled-roots --no-installer --developer-hooks \
  --explain --out "$PWD/target/preview/native-counter"
timeout 20s target/preview/native-counter --headless --script "$project/script.json"
timeout 160s node --test tests/aot/compiled-app.test.mjs
```

The preview checks the standalone template's platform and ABI. It uses the
sibling `oxreact-roots-app` binary unless `OXREACT_ROOTS_BIN` names another
trusted build. Check `compiledRoots` and `selectedRuntime.execution` in
`root-report/build-report.json`. Only a successful whole-document proof
skips the web build. A missing declaration, an unproven component, an Oxreact
config, an explicit web directory or a source map request keeps the ordinary
compact build. A missing or incompatible native template after a successful
proof fails the build. The test adds an effect to the original component
entry and checks that both the effect and the click handler run on React.

On Linux x86-64 the stripped native template measured 33,181,280 bytes
(14,145,118 with gzip). The omission check found no V8, QuickJS, React,
JavaScript DOM or oxc markers and checked the build dependency graph.
The native and React builds had identical pixels at all 27 counter,
keyboard and keyed-list checkpoints at 800 × 600.

## What it does

1. **Opt-in.** A declaration file names the roots to consider: entry module, component module, export and container id
   (`tests/aot/roots/roots.json`). Undeclared roots are never analyzed or compiled.
2. **Eligibility.** The analyzer (feature `compiler`, oxc 0.158) parses the entry and the component module. It accepts a
   construct only if the IR can state its complete behavior. Any other construct is a reason with a code and a
   `file:line:column`, and keeps the root on React. The entry may only import `StrictMode`, `createRoot`, the
   component and stylesheets, and may only call
   `createRoot(document.getElementById("<container>")!).render(<App/>)`, optionally wrapped in `<StrictMode>`.
3. **Lowering.** An eligible component becomes an `ir::Program` (JSON, `kind: "oxreact-compiled-root"`, schema 2).
   It contains module constants folded at build time, pure functions, `useState` and `useReducer` hooks, render-time
   `const`s, host element templates with attribute bindings, regions (`?:`, `&&`, `||`, keyed `.map`) and click
   handlers. Handlers are lowered to actions: set, queued updater, dispatch, `if`, inlined local function call,
   `return`. The program carries the SHA-256 of
   every analyzed source. `Program::validate` rejects malformed programs before anything runs: kind or schema
   mismatches, out-of-range state, local, constant, function or handler references, a call to a function that is not
   declared earlier (so calls cannot recurse), a local slot shared by two functions, `break` outside a block, a
   dispatch to a `useState` hook or a set on a reducer hook, tags outside the allow-list, event or `style`
   attributes, object keys such as `__proto__` and `toString` whose JavaScript meaning is not a plain property, keys
   outside lists, excessive nesting or size, and unknown JSON fields.
4. **Runtime.** `RootRuntime` owns the root from before mount. It keeps each hook's update queue in order. Handlers see
   the state snapshot they were rendered with, and updaters see the preceding queued value. The root renders once per
   discrete event, bails out per hook with `Object.is`, and reconciles like React 19 does for host components:
   - children are matched by position (implicit index keys)
   - a node is reused when the tag at the same position stays the same
   - list items are matched by key, moving reused nodes
   - attributes absent from the new element are removed first, then changed ones are written in order
   - a single text child is updated with SET_TEXT on the same node

   Output is ordinary version 1 journal batches. **Attach** creates the subtree off-document and inserts it into the
   container. **Update** writes the minimal mutations; a keyed move is a REMOVE followed by an INSERT, as
   `insertBefore` journals it. **Release** removes the subtree and sends RELEASE for every node, top-down: the engine
   releases only parentless nodes, and releasing a node detaches its children. Setting or removing `disabled` on a
   button also writes SET_STATE `DISABLED`, as oxreact-dom does for form controls. Batches continue the host's atom
   table and use a reserved node-slot range. A released slot comes back with the next generation only after the host
   acknowledges the batch that released it, as oxreact-dom's journal does.
   A dispatched action is evaluated when the handler runs and queued. At render the hook applies the current
   reducer to its queued actions in order, as React 19's `updateReducerImpl` does (React 19 has no eager reducer
   state), and bails out with `Object.is`.
   Where JavaScript would throw or the proof did not cover a value, the runtime stops with a `Fault` instead of
   diverging. Examples: a member of `null`, a duplicate key, an array or object as a child, an exhausted slot range,
   and a `throw` site the compiler proved unreachable.

### What is eligible today

`useState`, including a lazy initializer. `useReducer(reducer, initialArg[, init])` (see below). Module `const` data (primitives, arrays, plain objects). Template literals.
`+ - * / %`, `< > <= >= === !==`, `! - +`, `&& || ??` and `?:` with ECMAScript coercions: `Number::toString`,
`StringToNumber`, string comparison by UTF-16 code unit, and array `ToString`. Array and object literals with spread.
`.length`, indexing, `.map` and `.filter` with inline arrows. The host tags `div span p h1–h6 button ul ol li section
main header footer nav article aside strong em small code b i output` (`label` is refused: its activation behaviour
is not modelled). The props `className htmlFor tabIndex id title role type lang dir name disabled hidden data-*
aria-*` and `onClick`. Keyed lists whose keys are the index, or
derived from items of module constants whose keys the compiler evaluated and found distinct, including filtered
subsets of them and choices between them.

### Reducers and pure functions

A module function (a `function` declaration or a `const` bound to an arrow or function expression, other than the
component) is lowered as a **pure function** when its body uses only these statements: `const`, `if`/`else`,
blocks, `return`, `switch` with `break`, and `throw`. Calls may go only to module functions declared before it in
call order; recursion is a reason. Parameters are plain identifiers. A missing argument is `undefined`, and falling
off the end returns `undefined`. A function value may only be called or passed to `useReducer`, never stored or
returned.

A `useReducer` reducer is a module function or a closed inline arrow. A reducer declared inside the component, or an
inline arrow that reads component bindings, stays on React: React would use the reducer of the current render, which
can close over render values. `initialArg` must be closed; `init`, when given, is called once at mount, as
`mountReducer` does. `dispatch(action)` is allowed in click handlers; using `dispatch` as a value, in render or in an
updater is a reason.

`switch` follows ECMAScript: the case tests are closed values compared with `===` in order, the default clause can
sit anywhere, clauses fall through, and the whole case block is one scope. The compiler lowers it to one match
index and a block of `if (m <= i)` clauses.

**The throw proof.** A `throw` lowers to an unreachable site, and the root is accepted only if no site is
reachable (`compiler/proof.rs`). The proof is an abstract interpretation over values that are unknown, known or
objects with known properties. It walks every handler, collecting the abstract value of each dispatched action, and
explores every reducer once per dispatch site with an unknown state. Each branch whose condition it cannot decide is
explored both ways. A reachable `throw`, for example a `default: throw` that an unknown action could reach, is the
reason `reachable-throw`, which names the reducer, the action and the handler. React would report the error and
unmount the root, which the IR does not model. The exploration is bounded; exceeding the bound is `proof-budget`.
The runtime still checks each site: reaching one faults.

### What keeps a root on React (reason codes)

| Code | Construct |
| --- | --- |
| `unsupported-effect`, `ref-escape`, `unsupported-context`, `unsupported-memo`, `unsupported-hook`, `unsupported-suspense`, `unsupported-react-api` | Any React API other than `useState` and `useReducer` |
| `unknown-global` | `document`, `window`, timers, `fetch`, any binding not defined in the module |
| `unknown-import`, `unanalyzed-component`, `unanalyzed-function` | Other modules, child components, functions that are not pure |
| `reachable-throw`, `proof-budget` | A `throw` the proof could reach, or a proof that ran out of steps |
| `reducer-shape`, `function-closure`, `function-shape`, `nested-function`, `recursive-function`, `pure-side-effect` | A reducer declared in the component, an inline function that reads component bindings, parameters that are not plain identifiers, functions inside functions, recursion, statements evaluated for their effect |
| `switch-case`, `unsupported-statement` | Case tests that are not closed or that fault, loops and other statements |
| `temporal-dead-zone` | A `const` or `let` read before its declaration, including one that shadows a module binding |
| `object-key` | Object keys with special meaning, such as `__proto__` and `toString` |
| `setter-escape`, `function-escape`, `event-object-escape`, `function-value` | Setters, handlers or the event object used as values |
| `setter-in-updater`, `updater-side-effect`, `call-in-updater` | Effects inside updater functions (React may run them more than once) |
| `render-side-effect`, `render-control-flow`, `render-phase-update` | Statements other than `const` and one final `return` in render |
| `key-uniqueness-unproven`, `key-outside-list` | Keys from state or locals, duplicate constant keys, keys outside lists |
| `branch-reuse-shape` | A tag that can reappear at one position with a different child-slot count (React would reset its content) |
| `style-prop`, `form-state`, `unsupported-element`, `label-activation`, `unsupported-event`, `unsupported-attribute`, `inner-html`, `spread-props` | Props and elements with special DOM or React behavior |
| `component-props`, `mutable-module-binding`, `mutable-local`, `mutation`, `async`, `fragment`, `unsupported-operator` (`==`, `typeof`, …) | Other unmodeled constructs |
| `entry-escape`, `entry-import`, `entry-root-not-found`, `entry-unknown` | An entry that does anything but mount the declared root |

`tests/aot/roots/negatives.json` has 41 component cases and 4 entry cases. The unmodified `apps/counter` is one of them:
it calls `setHistory` inside `setCount`'s updater, so it stays on React (`setter-in-updater` at `App.tsx:15`).

## The VM-free native app

### When an app qualifies

`oxreact-roots app <project>` decides for a whole app, by reachability after lowering. The project opts in with an
`oxreact-roots.json` next to its `index.html`, holding one root declaration. The app qualifies only when all of these
hold:

- the root is eligible;
- `index.html` is a static shell, verified with html5ever's tokenizer against an allow-list. It may hold `html`
  (optionally with `lang`), `head`, `body`, a UTF-8 `meta`, a `title`, exactly one empty `div` carrying the container
  id, and exactly one module script whose `src` is the declared entry. Any other element, attribute or text keeps
  the app on React;
- the entry only mounts the root and imports stylesheets; the component module imports none;
- those stylesheets are local project files on portable relative paths and load nothing else: no `url()`,
  `image-set()`, at-rules or escapes, which the bundler might rewrite;
- the declared sources are local files inside the project.

Every use of React, react-dom and the JavaScript DOM has then been lowered, and the command writes a web directory
with no script at all: `index.html` with the entry's stylesheets linked where the entry script was, the stylesheets,
and `/__oxreact_roots/program.json`. The emitted document is checked against the same allow-list again, with
generated stylesheet links in place of the script. A project that does not qualify gets the reasons, exit status 3
and no output; its normal build is unchanged. `apps/counter` is undeclared and stays on React.

`oxreact pack` packs the directory as it does any web build; `--runtime oxreact-roots-app --binary <out>` appends the
pack to the app binary. `oxreact-roots-app` refuses a document that would need a JavaScript DOM, before anything
renders: scripts of any kind, form controls, anchors, labels, dialogs, details, media, frames, templates, slots,
`contenteditable`, `popover` or `on*` attributes.

### What runs

`RootHost` seeds the shared engine (`oxreact_layout::StaticDocument`, the same path the runtimes use) and a validating
mirror from the pack's `document.bin`. The compiled root continues the document's journal. Every batch, the root's
and the input controller's, passes `oxreact_journal::BatchDecoder::validate`, goes into the mirror and is flushed into
the engine, which must acknowledge every record. Frames are painted by `oxreact-compositor`'s `Painter`, latched by
its `Compositor` and rendered by `oxreact-gpu` into a winit window, or headless for screenshots. Input targets come
from the painter's hit test (`oxreact_paint::hit_test`). AccessKit gets the engine's accessibility tree, and its Click
and Focus actions run the element's activation and focus.

The input controller (`native/ua.rs`) reimplements @oxreact/dom's `InputController` for the documents it accepts:

- the hover and active chains, with their element states;
- focus on mousedown: the first focusable ancestor, else none, and nothing when the chain holds a disabled control;
- the click target: the common ancestor of the press and release targets, skipping disabled controls;
- the final hover after a release;
- boundary updates: after each presented frame the host hit-tests the stationary pointer again and, when the node
  under it changed because content moved, updates the hover chain as @oxreact/dom does for the V8 host's boundary
  update (`mark_presented` in `oxreact-host`). The headless app logs these updates with `boundary: true`, and the
  React replay delivers them with `boundaryUpdate`;
- keyboard: Tab and Shift+Tab in tabindex navigation order, Enter clicks on keydown, Space activates on keyup;
- focus-visible by input modality;
- `onInputDetach` and the removing steps: a removed focused element loses focus silently, and the hover, active and
  focus-within chains are cleared;
- the focus fixup when the focused element stops being focusable.

Not implemented, because the accepted documents do not need them or because they are still out of scope: text
selection by pointer (the React path asks the engine for `SelectionAtHit`), drag and drop, pointer capture, touch and
pen, context menus, wheel and keyboard scrolling, clipboard, select-all, IME and text editing. A selection or scroll
the React path would make is therefore not made.

## Running it

```sh
CARGO_BUILD_JOBS=2 cargo test -p oxreact-roots                       # 32 tests; the differential needs Node and npm install
OXREACT_ROOTS_REQUIRE_REACT=1 cargo test -p oxreact-roots --test differential   # never skip
CARGO_BUILD_JOBS=2 cargo test -p oxreact-roots --features native     # + 10 native host tests (GPU and window gated)
cargo build -p oxreact-roots --features native --bins                # analyzer, runner and app for the Node tests
node --test tests/aot/roots/                                         # tooling and end-to-end tests
cargo run -p oxreact-roots --bin oxreact-roots -- check tests/aot/roots/roots.json --out-dir target/aot/roots
cargo build -p oxreact-roots --no-default-features --bin oxreact-roots-run --profile dist
target/dist/oxreact-roots-run target/aot/roots/root-0.program.json --script tests/aot/roots/fixtures/counter/script.json
node tests/aot/roots/omission.mjs                                    # writes target/aot/roots/omission.json
```

To run the differential by hand:

```sh
node tests/aot/roots/react-trace.mjs --module tests/aot/roots/fixtures/counter/App.tsx --export Counter \
  --container root --script tests/aot/roots/fixtures/counter/script.json --out target/aot/roots/counter.react.json
cd tests/aot/roots/fixtures/counter && ../../../../../target/debug/oxreact-roots differential --module App.tsx \
  --export Counter --container root --entry main.tsx --react ../../../../../target/aot/roots/counter.react.json \
  --script script.json --out ../../../../../target/aot/roots/counter.differential.json
```

`oxreact-roots-run` mounts the program into a minimal host document, performs the script's clicks, and prints each
checkpoint's markup and the journal traffic. Every batch passes oxreact-journal's validator first.

The VM-free app, from a fixture project to a window:

```sh
target/debug/oxreact-roots app tests/aot/roots/fixtures/counter --out target/aot/roots/counter-web   # exit 3, no output, if it stays on React
target/dist/oxreact pack target/aot/roots/counter-web --out target/aot/roots/counter.oxpak
target/debug/oxreact-roots-app target/aot/roots/counter.oxpak                     # interactive window
target/debug/oxreact-roots-app target/aot/roots/counter.oxpak --headless \
  --script tests/aot/roots/fixtures/counter/keyboard.json --out rec.json --screenshots shots/
target/dist/oxreact pack target/aot/roots/counter-web --runtime target/release/oxreact-roots-app --binary counter-app
node tests/aot/roots/native.mjs --fixture counter [--script …] [--v8]            # build, run, replay on React, compare
node tests/aot/roots/omission.mjs --app-bin target/release/oxreact-roots-app      # app binary evidence and hot loops
```

Scripts take `click` (hit-tested at the element's center), `key` (`Tab`, `Enter`, `" "`, with `shift`), `hover`,
`checkpoint` and `unmount` steps. A recording holds the trace, the input log, screenshots, the per-stage timing and
the runtime's counters. `oxreact-roots-app --bench N --target <testid>` times N hit-tested clicks.

## Evidence

All measurements below were taken on 2026-12-19 on Linux x86_64 (Wayland) with toolchain 1.98.1. The `counter` and
`list` rows are from the tree committed as `f944781`; the `reducer` and `semantics` rows are from the reducer round
on top of `8ce3755`.

### Differential against upstream React

`react-trace.mjs` runs the fixture's unmodified source in Node. It uses React 19.0.0 and react-dom 19.0.0 (production
builds, inside `StrictMode`) on @oxreact/dom, and records every journal batch. The compiled root replays the same
script on the same document prelude. Both streams pass through `oxreact_journal::BatchDecoder::validate` into a tree
model of the mirror. The model is as strict as the engine's replay: an INSERT of a node that still has a parent, or a
RELEASE of one, is an error. At every checkpoint the container's subtrees must match: tags, attributes in DOM order,
text, element state (hover, active, focus, focus-visible, focus-within, disabled) along the container and its
ancestors, the focused node, and **node identity**. A node either side kept must be the node the other side kept, and a node either side created must
be new on the other. The model's serialization must also equal the JavaScript DOM's own `innerHTML`.

| Fixture | Checkpoints | Result | React records / bytes | Compiled records / bytes |
| --- | --- | --- | --- | --- |
| `counter`: two rapid clicks, snapshot vs queued updaters, set-then-updater, bailout, disabled control, conditionals, `0 &&`, keyed constant list, non-integer division | 11 | equal | 219 / 5,894 | 266 / 6,646 |
| `list`: filtered and reordered keyed list (moves), index-keyed log append and clear, same-tag branch reuse | 10 | equal | 218 / 5,170 | 288 / 6,290 |
| `reducer`: a release checklist on `useReducer` with `init`, a `switch` with grouped cases, a conditional `break`, a same-state return and a `default: throw`, helper functions, two dispatches in one event, keyed lists over module data | 14 | equal | 395 / 10,264 | 506 / 12,040 |
| `semantics`: edge cases, not an app: a default clause in the middle, fall-through, a nested `switch`, missing arguments, falling off the end, a lazy initializer with `const`s, helpers in updaters and keys, reducer identity bailouts | 13 | equal | 158 / 3,678 | 211 / 4,526 |

The compiled streams are larger only because they release nodes deterministically: 48 and 71 RELEASE records. On the
React path, oxreact-dom releases detached nodes when V8 collects them, which never happened during these runs. Without
releases, the compiled root wrote 218 records against React's 219 for `counter` and 217 against 218 for `list`.

The comparison is shown to be sensitive by mutation (`tests/differential.rs`):

- A wrong static attribute diverges at `mount`.
- Replacing queued updaters with snapshot values diverges first at `queued-updaters`.
- Index keys instead of item keys produce identical markup but an **identity** divergence.
- Lowering `switch` without fall-through (each clause guarded by `m === i` instead of `m <= i`) changes 6 clauses
  of the reducer and diverges first at `complete-all`.
- Dropping the SET_STATE `DISABLED` records diverges at `mount` on element state.
- Releasing children before their parent, or moving a node without removing it first, is rejected by the model. The
  native app's engine found both in the earlier prototype, which wrote releases bottom-up and moved list items with a
  bare INSERT. The engine's replay refuses both (`InvalidRelease`, `InvalidInsert`).

### The native app against React, through real input

`native.mjs` builds each fixture as a VM-free app and runs its script in `oxreact-roots-app --headless`: the painter's
hit test at the element's center, then the native input controller. The app logs every input message with its target
as a document path. `react-replay.mjs` boots @oxreact/dom from the same pack's `document.bin` and mounts the unmodified
component with React 19.0.0 in production. It then delivers the same messages to @oxreact/dom's own `InputController`,
which performs hover, press, focus, click and key handling, and then runs its focus fixup. `oxreact-roots compare`
compares the two journals checkpoint by checkpoint, as above, including element state and focus.

| Script | Steps | Input messages | Result |
| --- | --- | --- | --- |
| `counter/script.json`: 17 clicks, unmount | 11 checkpoints | 60 | equal everywhere; each side wrote 317 SET_STATE and 23 FOCUS records |
| `counter/keyboard.json`: Tab and Shift+Tab past a disabled button, Enter, Space, a focused button that disables itself (focus fixup), hover over a node the next update removes, mouse focus then keyboard, Tab past the end | 10 checkpoints | 43 | equal everywhere; each side wrote 126 SET_STATE and 18 FOCUS records |
| `list/script.json`: filter, reorder, select, log, clear, unmount | 10 checkpoints | 44 | equal everywhere |
| `reducer/script.json`: toggles, filters, a same-filter bailout, undo, two dispatches in one click, complete-all, reset, unmount | 14 checkpoints | 73, 7 of them boundary updates | equal everywhere |
| `reducer/keyboard.json`: Enter on a filter, Space on a task the update removes, Tab after the removal, Shift+Tab | 7 checkpoints | 42, 1 boundary update | equal everywhere |

The comparison is shown to be sensitive by a test that drops one Space press from the log React sees: it diverges at
`space-disables-focused`. Before the removing steps were implemented natively, the app blurred a removed focused node
with a FOCUS record where oxreact-dom clears it silently; the record counts showed it, and the controller now matches. A second test drops the reducer run's boundary updates from the log React sees: React
then keeps hover on elements that moved away, and the comparison diverges on element state.

### Pixels against the V8 runtime

With `--v8`, `native.mjs` also bundles the fixture's entry with esbuild (production). It packs the same document with
that script in place of the program, and runs the pack on `target/dist/oxreact-runtime --headless --test-control`
through the trace driver. The driver clicks the same `data-testid` elements and presses the same keys. Each
checkpoint's screenshot is compared with the native app's, at 800×600 and DPR 1, with the reftest comparer's default
tolerance:

| Script | Checkpoints | Differing pixels |
| --- | --- | --- |
| `counter/script.json` | 10 | 0 at every checkpoint |
| `counter/keys.json` (keyboard script without hover) | 8 | 0 at every checkpoint (focus-visible outline, disabled styling) |
| `list/script.json` | 9 | 0 at every checkpoint |
| `reducer/script.json` | 13 | 0 at every checkpoint |
| `reducer/keyboard.json` | 6 | 0 at every checkpoint |

Before boundary updates were implemented, `reducer/script.json` failed at two checkpoints (3,081 and 4,531 differing
pixels) and differed within tolerance at three others. The lists shrink and grow under the stationary pointer, the
V8 host moved hover to the element now under it, and the native app kept it on the moved button.

The fixtures' stylesheets have rules for `:hover`, `:active`, `:focus`, `:focus-visible`, `:disabled` and
`:focus-within`, so the input states are visible.

### Subsystem omission (binary evidence)

`tests/aot/roots/omission.mjs` reads binaries as data and fails closed on missing inputs. A runner carrying an engine
marker makes it fail; this is tested with a synthetic binary.

The runtime-only runner's figures below were measured earlier, at `d7b2ae4`, with the `dist` profile; this round did
not rebuild `dist` binaries. The app's figures that follow are from this round.

| | Bytes | gzip -9 |
| --- | --- | --- |
| `oxreact-roots-run`, `dist` profile, stripped, no `compiler` feature | 930,416 | 446,541 |
| V8 reference `target/dist/oxreact-runtime` at the time of the run (read only, not executed) | 90,403,288 | — |
| `counter` program JSON | 28,640 | 2,187 |
| `list` program JSON | 27,556 | 2,248 |
| React-path JavaScript for `counter` (esbuild production bundle: React, react-dom, component) | 187,082 | 58,755 |
| React-path JavaScript for `list` | 186,847 | 58,695 |

- **Dependency graph** (`cargo tree -p oxreact-roots --no-default-features -e normal,build`): `oxreact-roots`,
  `oxreact-journal`, `oxreact-types`, `oxreact-native` (through `oxreact-types`), `serde`, `serde_json` and their small
  dependencies (`accesskit`, `uuid`, `crc32fast`, `memchr`, …). It contains no `v8`, `rquickjs`, `oxc_*`, `oxreact-js`,
  `oxreact-compact`, `oxreact-host` or `oxreact-compiler`.
- **Markers** in the stripped runner: no V8, QuickJS, React or react-dom, @oxreact/dom, oxc, Stylo or wgpu markers.
  The V8 reference shows the V8, React-hook, @oxreact/dom, Stylo and wgpu markers. The runner's own fault string is
  found, which shows the scan reads it.
- **Dynamic libraries** (`ldd`): only `libc`, `libgcc_s`, the loader and the vDSO.
- **Execution:** the stripped runner executes both fixture scripts to completion.

**The VM-free app.** `node tests/aot/roots/omission.mjs --app-bin target/release/oxreact-roots-app` checks the app
binary built with `--no-default-features --features native`:

| | Bytes | gzip -9 |
| --- | --- | --- |
| `oxreact-roots-app`, `release` profile stripped with `strip` (the `dist` profile is `release` without line tables, stripped) | 33,183,912 | 13,831,118 |
| V8 runtime `target/dist/oxreact-runtime` (read only) | 90,497,496 | 35,214,971 |
| QuickJS compact runtime `target/dist/oxreact-compact` (read only) | 42,997,296 | 17,130,181 |
| `counter` pack, VM-free (document, stylesheet, program) | 11,312 | — |
| `counter` pack, React build of the same document | 191,552 | — |
| `counter` program JSON in the pack | 7,871 | 1,403 |
| `reducer` pack, VM-free (reducer round) | 16,104 | 3,964 |
| `reducer` program JSON in the pack (schema 2) | 12,753 | 2,281 |

- **Dependency graph** (`-e normal,build`): 423 crates, none of `v8`, `rquickjs*`, `oxc_*`, `oxreact-js`,
  `oxreact-compact`, `oxreact-host` or `oxreact-compiler`. The Oxreact crates are a11y, assets, canvas, compositor,
  gpu, journal, layout, mirror, native, net, paint, roots, style, text and types. `oxreact-net` and `oxreact-native`
  come in through `oxreact-assets`, and `oxreact-canvas` through `oxreact-gpu`: they are linked but unused.
- **Markers:** none for V8, QuickJS, React or react-dom, @oxreact/dom or oxc. Stylo and wgpu are found, as they must
  be, and serve as the positive control, as does the app's own name.
- **Dynamic libraries:** libc, libm, libgcc_s, fontconfig, freetype, expat, zlib, bzip2, libpng and brotli. No engine
  library.
- **Execution:** the optimized app runs both fixture scripts from their packs, and a window test presents three frames
  and exits. `oxreact pack --runtime oxreact-roots-app --binary` produces a self-contained executable that runs from its
  appended pack.

**Hot loops** (release builds, 5,000 clicks after warm-up for React; the app's numbers are means over 5,000):

| Per click | `counter` `inc` | `list` `order` (keyed reversal) |
| --- | --- | --- |
| React 19 + react-dom + @oxreact/dom journal encoding, Node 26 V8 JIT (`bench-react.mjs`, `flushSync(click)`) | 29.0 µs, 4 records | 42.0 µs, 10 records |
| Compiled root: handler, queue, render, reconcile, journal records (`runtimeUsPerClick`) | 14.6 µs | 14.9 µs |
| Native app: validate into the mirror and flush into the engine | 13.9 µs | 17.1 µs |
| Native app: style and layout | 142.7 µs | 152.1 µs |
| Native app: paint and composite (no GPU raster) | 49.2 µs | 45.1 µs |
| Native app: the whole hit-tested click (3 pointer messages, element lookup, frame) | 281.5 µs, 16 records | 298.1 µs, 22 records |

Means from one run each; repeated runs on this machine varied by up to about 15%.

The reducer round reran the omission check with `reducer` added (`--clicks 5000`, the app built with
`--no-default-features --features native` in `release` and stripped: 33,233,704 bytes, 14,165,052 with gzip). It
found no V8, QuickJS, React or react-dom, @oxreact/dom or oxc markers, 423 crates with none forbidden, and ran all
three fixture scripts. The machine was shared with other builds during this run, so its figures are higher than the
table above for the same work (`counter` `inc`: 325.5 µs per whole click, React 43.6 µs).

| Per click, `reducer` `toggle-build` (two handlers: the toggle and its list item's) | 500 clicks | 5,000 clicks | 20,000 clicks |
| --- | --- | --- | --- |
| React 19 + react-dom + @oxreact/dom journal encoding (`bench-react.mjs`) | 57.8 µs | 44.7 µs, 5 records | 80.0 µs |
| Compiled root (`runtimeUsPerClick`) | 32.2 µs | 44.7 µs | 112.3 µs |
| Native app: the whole hit-tested click | 429.7 µs | 434.1 µs, 19 records | 498.8 µs |

At 5,000 clicks the native app spent 17.3 µs validating and flushing, 223.0 µs on style and layout and 70.0 µs on
paint per click. Each toggle appends to an undo history (`[...state.history, state.done]`), so both sides do work
that grows with the number of clicks. The compiled root's grows faster: spreading an array of reference-counted
values touches every element's count, and dropping the previous array touches them again, where V8 copies pointers. The native click writes more
records than React's update alone because it also carries the hover, active and focus
state that @oxreact/dom's controller writes on the React path. Layout dominates and belongs to the shared engine: the
compiled root removes the JavaScript costs, not the rendering ones.

**What this proves.** For these three eligible roots, the root's state, events, rendering and journal output need no
JavaScript engine, no React or react-dom, no JavaScript DOM and no parser. These subsystems were previously required
on this path. They are absent from the executables that run the root (the runner and the native app), by dependency
graph, markers and load trace. The roadmap's question "does any app qualify for a VM-free build?" is answered **yes,
for the three opted-in fixture apps**, and **no for every app in `apps/`**. The fixture apps' whole documents qualify,
and they run as native windows whose DOM, element state, focus and pixels match upstream React on Oxreact's V8 runtime
at every checkpoint. No app in `apps/` is eligible; `apps/counter` stays on React.

### Soundness holes closed in the reducer round

Each came with a test that failed before the fix.

- A lazy initializer with statements, `useState(() => { const x = 1; return 6; })`, lowered to `undefined`. It is now
  a call to a pure function (`runtime.rs`, the semantics fixture).
- A block `const` that shadows a module binding was resolved to the module binding before its declaration, in
  render, in handlers and in `switch` clauses. JavaScript throws there; the compiler now reports
  `temporal-dead-zone` (negatives `tdz-render`, `tdz-handler`, `switch-scope`).
- An object literal with its own `toString` printed `[object Object]` in the runtime, where JavaScript calls it or
  throws. Such keys are now refused by the compiler and by `Program::validate` (`object-key`, `to-string-key`).
- Whitespace-only JSX text on one line, such as the space in `{a} {b}`, was doubled. The semantics differential found
  it; `clean_jsx_text` now keeps one space.

## Proof limits

- **Equivalence is differential, not formal.** The lowering rules follow React 19.0.0's reconciler and react-dom's
  property handling. The evidence is four fixtures' traces plus unit tests, not a proof over all programs. React 18 was
  not compared. Development builds were not compared either: StrictMode double rendering is unobservable in the DOM
  for the accepted subset, but unverified.
- **Production assumption.** The entry's `StrictMode` is treated as having no DOM effect, which holds for production
  builds.
- **Release timing differs by design.** The compiled root releases at unmount and on removal. React's path releases
  when V8 collects the nodes. Checkpoints compare attached trees, not release records.
- **Events.** The root itself models only `click`, as `HTMLElement.click()`: bubbling from the target with React's
  disabled-control skip. `preventDefault`/`stopPropagation` are not modeled, because the event object may not be read.
  Pointer and keyboard sequences, focus and element state are the native app's input controller. It was compared with
  @oxreact/dom's controller on the scripts above, not on all input. Its omissions (text selection, drag, capture, touch
  and pen, context menu, scrolling, clipboard, IME) are listed above. Pointer messages carry one sample and no click
  count, so `detail`, `dblclick` and coalesced events are not exercised.
- **The replay runs React in Node.** Node has no synchronous microtask checkpoint, so React commits a click's update
  after the controller's whole pointerup task, where the V8 runtime commits after each listener. Final documents are
  compared, not record order. The pixel comparison, which runs React on the V8 runtime, covers the ordering's visible
  effect for these scripts. Accessibility trees were not compared.
- **Runtime faults.** Some JavaScript failures are detected only at run time, and they stop the root rather than
  reproduce React's error handling. Examples: reading a property of `null`, or an array or object as a child. No
  fixture triggers one, and the compiler does not yet prove their absence by type inference.
- **Key proofs are narrow by intent.** Keys derived from state are rejected, even though React would accept unique
  ones.
- **Local build only.** The program travels as `/__oxreact_roots/program.json` in an ordinary pack.
  Its version belongs to the experiment. The regular React hosts cannot load it or transfer ownership
  to it. Installer and signed distribution support require a stable artifact contract.
- **Only `useState` and `useReducer`.** `useMemo`, `useContext` and child components remain reasons; nothing was
  added without a differential proving it.
- **The throw proof is conservative.** Each reducer is explored with an unknown state, so a `throw` guarded only by
  state (for example `if (state.n < 0) throw …` when `n` never goes negative) is reachable to the proof and keeps the
  root on React. Actions are known only as far as the handler builds them from constants; an action carrying state
  makes its `type` unknown, and every clause, the `default` included, is explored. Other runtime faults (a member
  of `null`, an array as a child) are not part of this proof; they remain run-time checks.
- **JSX text whitespace** follows the JSX rule for spaces and tabs only. Other Unicode whitespace in JSX text was
  not compared with TypeScript, esbuild or Babel.
- **No size budget is claimed.** Size is not compared with M6 UIIR or M4 runtime variants. The hot-loop figures are
  single-machine means, not a benchmark suite.
- **Not compared on Windows or macOS.** All evidence is from Linux, and the window was tested on Wayland only. The
  macOS loader also looks for the split pack at `Contents/Resources/app.oxpak`.
