<!-- SPDX-License-Identifier: MIT -->
# Compiler-owned roots (experimental, M7)

**Status:** an isolated prototype for roadmap milestone M7 ([implementation notes](compact-aot.md)). Nothing in
`oxreact build`, the host or any shipped runtime uses it. The milestones it depends on, M4 (capability selection) and
M6 (UIIR), have not met their exit criteria, so this work stays experimental until they do. There is no handoff to
React: a root is compiled before it mounts, or it stays on React the whole time.

Code: `crates/oxreact-roots`. Fixtures, harness and evidence scripts: `tests/aot/roots/`.

## What it does

1. **Opt-in.** A declaration file names the roots to consider: entry module, component module, export and container id
   (`tests/aot/roots/roots.json`). Undeclared roots are never analyzed or compiled.
2. **Eligibility.** The analyzer (feature `compiler`, oxc 0.158) parses the entry and the component module. It accepts a
   construct only if the IR can state its complete behavior. Any other construct is a reason with a code and a
   `file:line:column`, and keeps the root on React. The entry may only import `StrictMode`, `createRoot`, the
   component and stylesheets, and may only call
   `createRoot(document.getElementById("<container>")!).render(<App/>)`, optionally wrapped in `<StrictMode>`.
3. **Lowering.** An eligible component becomes an `ir::Program` (JSON, `kind: "oxreact-compiled-root"`, schema 1).
   It contains module constants folded at build time, `useState` hooks, render-time `const`s, host element templates
   with attribute bindings, regions (`?:`, `&&`, `||`, keyed `.map`) and click handlers. Handlers are lowered to
   actions: set, queued updater, `if`, inlined local function call, `return`. The program carries the SHA-256 of
   every analyzed source. `Program::validate` rejects malformed programs before anything runs: kind or schema
   mismatches, out-of-range state, local, constant or handler references, tags outside the allow-list, event or
   `style` attributes, keys outside lists, excessive nesting or size, and unknown JSON fields.
4. **Runtime.** `RootRuntime` owns the root from before mount. It keeps each hook's update queue in order. Handlers see
   the state snapshot they were rendered with, and updaters see the preceding queued value. The root renders once per
   discrete event, bails out per hook with `Object.is`, and reconciles like React 19 does for host components:
   - children are matched by position (implicit index keys)
   - a node is reused when the tag at the same position stays the same
   - list items are matched by key, moving reused nodes
   - attributes absent from the new element are removed first, then changed ones are written in order
   - a single text child is updated with SET_TEXT on the same node

   Output is ordinary version 1 journal batches. **Attach** creates the subtree off-document and inserts it into the
   container. **Update** writes the minimal mutations. **Release** removes the subtree and sends RELEASE for every
   node. Batches continue the host's atom table and use a reserved node-slot range. A released slot comes back with
   the next generation only after the host acknowledges the batch that released it, as oxreact-dom's journal does.
   Where JavaScript would throw or the proof did not cover a value, the runtime stops with a `Fault` instead of
   diverging. Examples: a member of `null`, a duplicate key, an array or object as a child, an exhausted slot range.

### What is eligible today

`useState`, including a lazy initializer. Module `const` data (primitives, arrays, plain objects). Template literals.
`+ - * / %`, `< > <= >= === !==`, `! - +`, `&& || ??` and `?:` with ECMAScript coercions: `Number::toString`,
`StringToNumber`, string comparison by UTF-16 code unit, and array `ToString`. Array and object literals with spread.
`.length`, indexing, `.map` and `.filter` with inline arrows. The host tags `div span p h1–h6 button ul ol li section
main header footer nav article aside strong em small code b i label output`. The props `className htmlFor tabIndex id
title role type lang dir name disabled hidden data-* aria-*` and `onClick`. Keyed lists whose keys are the index, or
derived from items of module constants whose keys the compiler evaluated and found distinct, including filtered
subsets of them and choices between them.

### What keeps a root on React (reason codes)

| Code | Construct |
| --- | --- |
| `unsupported-effect`, `ref-escape`, `unsupported-context`, `unsupported-memo`, `unsupported-hook`, `unsupported-suspense`, `unsupported-react-api` | Any React API other than `useState` |
| `unknown-global` | `document`, `window`, timers, `fetch`, any binding not defined in the module |
| `unknown-import`, `unanalyzed-component`, `unanalyzed-function` | Other modules, child components, module functions |
| `setter-escape`, `function-escape`, `event-object-escape`, `function-value` | Setters, handlers or the event object used as values |
| `setter-in-updater`, `updater-side-effect`, `call-in-updater` | Effects inside updater functions (React may run them more than once) |
| `render-side-effect`, `render-control-flow`, `render-phase-update` | Statements other than `const` and one final `return` in render |
| `key-uniqueness-unproven`, `key-outside-list` | Keys from state or locals, duplicate constant keys, keys outside lists |
| `branch-reuse-shape` | A tag that can reappear at one position with a different child-slot count (React would reset its content) |
| `style-prop`, `form-state`, `unsupported-element`, `unsupported-event`, `unsupported-attribute`, `inner-html`, `spread-props` | Props and elements with special DOM or React behavior |
| `component-props`, `mutable-module-binding`, `mutable-local`, `mutation`, `async`, `fragment`, `unsupported-operator` (`==`, `typeof`, …) | Other unmodeled constructs |
| `entry-escape`, `entry-import`, `entry-root-not-found`, `entry-unknown` | An entry that does anything but mount the declared root |

`tests/aot/roots/negatives.json` has 27 component cases and 4 entry cases. The unmodified `apps/counter` is one of them:
it calls `setHistory` inside `setCount`'s updater, so it stays on React (`setter-in-updater` at `App.tsx:15`).

## Running it

```sh
CARGO_BUILD_JOBS=2 cargo test -p oxreact-roots                       # 25 tests; the differential needs Node and npm install
OXREACT_ROOTS_REQUIRE_REACT=1 cargo test -p oxreact-roots --test differential   # never skip
node --test tests/aot/roots/                                         # tooling tests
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

`oxreact-roots-run` is the runnable demo. It mounts the program into a minimal host document, performs the script's
clicks, and prints each checkpoint's markup and the journal traffic. Every batch passes oxreact-journal's validator
first.

## Evidence

All measurements below were taken on 2026-12-19 on Linux x86_64 with toolchain 1.98.1, at `d7b2ae4` plus the
uncommitted `feat/compact-aot` tree.

### Differential against upstream React

`react-trace.mjs` runs the fixture's unmodified source in Node. It uses React 19.0.0 and react-dom 19.0.0 (production
builds, inside `StrictMode`) on @oxreact/dom, and records every journal batch. The compiled root replays the same
script on the same document prelude. Both streams pass through `oxreact_journal::BatchDecoder::validate` into a tree
model of the mirror. At every checkpoint the container's subtrees must match: tags, attributes in DOM order, text, and
**node identity**. A node either side kept must be the node the other side kept, and a node either side created must
be new on the other. The model's serialization must also equal the JavaScript DOM's own `innerHTML`.

| Fixture | Checkpoints | Result | React records / bytes | Compiled records / bytes |
| --- | --- | --- | --- | --- |
| `counter`: two rapid clicks, snapshot vs queued updaters, set-then-updater, bailout, disabled control, conditionals, `0 &&`, keyed constant list, non-integer division | 11 | equal | 219 / 5,894 | 263 / 6,598 |
| `list`: filtered and reordered keyed list (moves), index-keyed log append and clear, same-tag branch reuse | 10 | equal | 218 / 5,170 | 282 / 6,194 |

The compiled streams are larger only because they release nodes deterministically: 48 and 71 RELEASE records. On the
React path, oxreact-dom releases detached nodes when V8 collects them, which never happened during these runs. Without
releases, the compiled root wrote 215 records against React's 219 for `counter` and 211 against 218 for `list`. Two
examples:

- The list reversal took 4 records against React's 6.
- Filtering to `min=3` took 14 against React's 4: 10 releases. React needs only 4 records because its removed nodes
  stay allocated until collected.

The comparison is shown to be sensitive by mutation (`tests/differential.rs`):

- A wrong static attribute diverges at `mount`.
- Replacing queued updaters with snapshot values diverges first at `queued-updaters`.
- Index keys instead of item keys produce identical markup but an **identity** divergence.

### Subsystem omission (binary evidence)

`tests/aot/roots/omission.mjs` reads binaries as data and fails closed on missing inputs. A runner carrying an engine
marker makes it fail; this is tested with a synthetic binary.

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

**What this proves.** For these two eligible roots, the root's state, events, rendering and journal output need no
JavaScript engine, no React or react-dom, no JavaScript DOM and no parser. These subsystems were previously required
on this path. They are absent from the executable that runs the root, by dependency graph, markers and load trace.
The roadmap's question "does any app qualify for a VM-free build?" is answered **no**:

- The fixtures are roots, not apps.
- A real executable still needs the document mirror, Stylo, layout, text, paint and the compositor to show pixels, and
  this runner links none of them.
- No app in `apps/` is eligible; `apps/counter` stays on React.

## Proof limits

- **Equivalence is differential, not formal.** The lowering rules follow React 19.0.0's reconciler and react-dom's
  property handling. The evidence is two fixtures' traces plus unit tests, not a proof over all programs. React 18 was
  not compared. Development builds were not compared either: StrictMode double rendering is unobservable in the DOM
  for the accepted subset, but unverified.
- **Production assumption.** The entry's `StrictMode` is treated as having no DOM effect, which holds for production
  builds.
- **Release timing differs by design.** The compiled root releases at unmount and on removal. React's path releases
  when V8 collects the nodes. Checkpoints compare attached trees, not release records.
- **Events.** Only `click` is modeled, as `HTMLElement.click()`: bubbling from the target with React's disabled-control
  skip. Pointer and keyboard sequences, focus changes on click, and `preventDefault`/`stopPropagation` are not modeled,
  because the event object may not be read. Focus and accessibility outputs were not compared; the trees carry the same
  `aria-*` attributes.
- **Runtime faults.** Some JavaScript failures are detected only at run time, and they stop the root rather than
  reproduce React's error handling. Examples: reading a property of `null`, or an array or object as a child. No
  fixture triggers one, and the compiler does not yet prove their absence by type inference.
- **Key proofs are narrow by intent.** Keys derived from state are rejected, even though React would accept unique
  ones.
- **Host integration does not exist.** There is no pack record, no loader in `oxreact-host` or `oxreact-compact`, no
  geometry reads, no stylesheet handling beyond leaving document stylesheets alone, and no reserved id range agreed
  with oxreact-dom. The host seed (`HostSeed`) is what such an integration would need to supply. Before any wiring, an
  integration needs an issue that agrees the IR as a versioned artifact in the pack's reserved namespace and decides
  where it lives (`oxreact-types`).
- **No size budget is claimed.** Size is not compared with M6 UIIR or M4 runtime variants, and no performance
  comparison was run. The only measurements are the journal traffic above and binary sizes.
- **Not compared on Windows or macOS.** All evidence is from Linux.
