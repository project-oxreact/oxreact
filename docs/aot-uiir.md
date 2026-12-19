# UIIR: planned validation, compact transport and typed pools (roadmap M6)

*Experimental · AOT track · Linux evidence only · off by default*

This is the M6 step from the V8-free roadmap (`oxreact-aot.md`, "Lower UIIR
without disrupting React"). React keeps ownership of every root. A UIIR
module holds templates and typed constant pools. It is data only and is
validated before use. With a module, Oxreact can do three things, each
opt-in:

- **Planned validation.** The journal decoder validates a flush with
  precompiled templates. A run of records that matches a template is accepted
  through one per-instance proof instead of record by record. Anything else,
  including a failed proof, goes through the ordinary per-record code. The
  result always equals plain validation.
- **Compact transport.** A sender replaces matched runs with a template index
  and the instance's live ids and operands. A receiver instantiates the
  compact batch back into an ordinary batch and validates it in one step
  (`BatchDecoder::validate_compact`).
- **Typed pools.** SVG path data, CSS declarations and static resources
  (stylesheets, font faces, URLs) that equal a pool entry are sent by
  reference. Each category can be switched on alone.

Results on held-out recordings, where the module is built from one run and
measured on another:

| App | Bytes | Validation CPU | Mirror |
| --- | --- | --- | --- |
| virtual-list | −59% | −33% | identical |
| Excalidraw | −68% | +5% (the cost guard switches matching off) | identical |
| Workbench | −44% | −2% | identical |

On all six recordings, 1,959 frames had identical DOM, layout, paint, hit
tests on a grid, accessibility tree and decoder state. **Nothing changes by
default**: the `uiir` feature of `oxreact-journal` is off. With the feature on,
`validate` runs the code it always ran until a plan is installed.

## Try planned validation in the compact runtime

The live receiver keeps React and the normal journal transport. Use an
explicit trusted host file to install a plan before the first script.
Only developer builds with test controls enabled consult this setting.
A sealed executable ignores it. Invalid input fails startup.
Each document gets independent bindings and its own cost guard.

```sh
mkdir -p target/preview
timeout 1800s cargo build --locked --profile dist -p oxreact-compact
cp target/dist/oxreact-compact target/preview/plain
timeout 1800s cargo build --locked --profile dist -p oxreact-compact --features uiir
timeout 190s node tests/aot/uiir/host.mjs --binary target/dist/oxreact-compact \
  --default-binary target/preview/plain --pixels \
  --pack "$fixtures/virtual-list/C/virtual-list.oxpak" --out target/preview/live
```

Set `fixtures` using the [paired build instructions](compact-aot.md#reproduce-comparisons).
The harness sets `OXREACT_UIIR_PLAN` to the validated row module and
`OXREACT_UIIR_STATS=1` for per-document counters on stderr. It compares
a plain executable with both unplanned and planned execution of the
feature build. Repeat with the B pack for source mode.

In the Linux software-rendered run, each mode passed 96 steps including
six screenshot comparisons. The main document matched 9,677 of 10,441
committed records in 337 template instances. Two generations of a child
frame each matched 513 of 673 records. A different page between them
triggered its own cost guard without disabling the plan on the parent.
These results establish live reuse and equivalence for this workload.
The timings below come from the separate held-out replay.

## What exists

| Part | Where | What it does |
| --- | --- | --- |
| UIIR schema, codec and pool syntax | `crates/oxreact-types/src/uiir.rs` | Typed module: string pool, templates, ops, operands, slots, and the optional pools section. It has a versioned little-endian encoding and a validator a consumer cannot bypass (`ValidModule`). `uiir::syntax` holds the checks for SVG path data, CSS values, declaration lists, property names, stylesheets, font face descriptors and resource URLs. |
| Planned validation | `crates/oxreact-journal/src/uiir/plan.rs`, `decoder.rs` | `Plan` (templates compiled to record heads, constant atoms and operand rules, dispatched by opcode and first atom). `DocumentPlan` (per-document binding, guardrails, stats). `BatchDecoder::install_plan`. |
| Compact transport | `crates/oxreact-journal/src/uiir/compact.rs`, `decoder.rs` | `OXUC` version 2 encoding with pooled strings. `expand_to_batch`, and `BatchDecoder::validate_compact`. |
| Typed pools | `crates/oxreact-journal/src/uiir/pools.rs` | `PoolIndex` (the sender's lookup), `PoolTrainer` and `add_pools` (module building), `scan_svg_paths` (SVG path literals in built JavaScript), per-category stats and toggles. |
| Matcher, inference, shadow | `crates/oxreact-journal/src/uiir/{matcher,infer,shadow}.rs` | The first shadow's exact matcher, kept as the reference. Template proposals from traces. `ShadowSession` and `ShadowTap` now run the planned sender and the `validate_compact` receiver. |
| Benchmark | `crates/oxreact-journal/examples/uiir_shadow.rs` | Builds a module from one tap, measures another: bytes per pool category, and interleaved CPU timings of every variant. |
| Mirror differential | `tests/aot/uiir/` | Records real taps (`record.mjs`, `record-apps.mjs`), then replays each into three engines and compares them after every frame (`tests/mirror.rs`). `run.mjs` runs everything. |

## The schema

A module is a header (`OXUIIR\0\x01`, version, required and optional flags)
followed by sections. Each section has a kind, a required bit and a byte
length. A reader rejects an unknown section whose required bit is set and
skips an optional one. Version 1 defines three sections:

- strings (required);
- templates (required);
- pools (optional, kind 3). A module without pools encodes byte for byte as
  it did before pools existed.

A template is an ordered list of ops over a subset of journal opcodes:
CREATE_ELEMENT, CREATE_TEXT, INSERT, SET_ATTR, SET_TEXT and SET_STYLE. Each op
has three operands:

- `Zero`: the literal word zero.
- `Local(n)`: a node the template creates, defined by exactly one create op
  before any use.
- `Slot(n)`: an outside value, either a live `Node` the template did not
  create or `Text` from the batch.
- `String(i)`: constant text from the pool.
- `Atom(i)`: a tag, attribute, CSS property or namespace name, by its text. A
  template never carries a document's atom id.

A pool entry is a kind, a string, and a CSS property name for a declaration.
Each kind decides which journal operand may name the entry and which syntax
its text must follow:

| Kind | Category | Operand | Syntax |
| --- | --- | --- | --- |
| SVG path | SVG paths | SET_ATTR `d` | SVG 2 path data: a moveto first, the right number of arguments per command, arc flags 0 or 1 |
| Declaration | Styles | SET_STYLE value of the entry's property | one CSS value: balanced, no top-level `;`, `!`, `{` or `}` |
| Declaration list | Styles | SET_ATTR `style` | `name: value [!important]` separated by `;` |
| Stylesheet | Resources | SHEET_INSERT rule text | balanced brackets, closed strings and comments |
| Font face | Resources | FONT_FACE descriptor | a JSON object, as `fonts.ts` writes it |
| URL | Resources | SET_ATTR `src`, `href`, `srcset`, `poster`, `xlink:href` | no control characters, not `javascript:` |

The validator rejects all of the following:

- a bad magic, version, required flag or reserved bit;
- an unknown required section, a duplicate section, trailing bytes, or a
  truncation at any offset;
- a count above the limits, or above what the remaining bytes could hold
  (checked before allocating);
- a zero or duplicate template id, or an out-of-range string index;
- an opcode outside the subset, or an operand that does not fit its
  position;
- a local used before its definition, redefined, or never defined;
- an element op on a text local, or a text local used as a parent;
- a slot that is out of range, of the wrong kind, or unused;
- a parent cycle, or a local inserted twice;
- a reference sibling that is not a child of the parent;
- flags other than IMPORTANT on SET_STYLE;
- an empty template or atom text;
- for pools: an unknown kind, an empty, duplicate or out-of-range entry, a
  property on anything but a declaration, a property that is not a CSS
  property name, and text that fails its kind's syntax.

The unit tests feed every prefix and every single-bit flip of encoded modules
(with and without pools) to the decoder. Each one either fails or decodes to a
module that validates again.

## Planned validation

`Plan::new` compiles each template once:

- **Record heads.** The opcode and flags of each op, as the first word of a
  record.
- **Constant atom checks.** (record, operand, atom key) for each constant
  atom.
- **Operand rules.** Define a local, use a local, bind an outside node, bind
  or compare a text slot, compare a constant string.
- **The create order.** Which locals each template creates, and with which
  template flag (an HTML `template` element).
- **A dispatch operand.** For an opcode where every template starting with it
  has a constant atom at the same operand (CREATE_ELEMENT's tag, SET_ATTR's
  name), that operand.

Each document's `DocumentPlan` binds atom texts to ids from the decoder's own
accepted atoms. The binding is seeded lazily from the decoder when the plan
is installed, then updated as DEFINE_ATOM records are accepted, and rolled
back if a batch is not committed. From the binding it builds dispatch tables
from (opcode, atom id) to templates. A record therefore tries only the
templates that start with its own tag or attribute name. On Excalidraw this
cuts candidate attempts from 16,844 to 3,040, where the matched instances
need 159.

For each record the decoder checks, in order:

1. Can this opcode start a template (a 256-entry table)?
2. The dispatch table.
3. The first record's atoms, the heads, and the other atoms.
4. The operands, structurally.
5. The proof.

The proof checks that every outside node is live at the start of the run and
that every local is a fresh slot with the generation plain validation would
require, in the template's create order. Template ops never release a node,
so outside nodes stay live through the run. Atom operands are bound only to
ids the decoder accepted, with the right kind, and string operands are in
range. A run that passes the proof would pass plain validation record by
record, and it leaves the same slots behind. A run that fails the proof is
validated record by record by the plain code. The accepted bytes, the records,
the state after `commit()`, and the error and the record it names are
therefore identical to plain validation. That holds for any module that
decodes, not only a correct one.

Guardrails (`PlanConfig`):

- **Cost guard.** After `probation_records` (8,192), matching switches off for
  the document if fewer than `min_matched_percent` (30%) of its records were
  proven through instances. The 30% comes from the measurements below:
  break-even is around 30% coverage.
- **Barriers.** Record indices no instance may straddle, for a caller that
  knows of a reentrant callback inside one flush. They apply to the next
  batch only.
- **Ambiguity.** A text defined under two atom ids disables every template
  that uses it.
- **Capture.** Off by default. A sender turns it on to keep segments and
  values for the encoder.

## Compact transport and instantiation

```text
header   magic "OXUC", version 2, segment bytes, string count,
         inline code units, pooled count (six u32)
segment  kind 1, raw: n ordinary 16-byte records
         kind 2, instance: template index, then its node and text values
strings  count + 1 offsets and the inline UTF-16LE units
pooled   (string index, module string index) pairs, strictly ascending;
         a pooled string carries no inline units
```

The sender validates with a capturing plan and finds the pooled strings with
`PoolIndex::assign`. That is one cached kind lookup per record, a length
filter, a hash of at most 64 units, and an exact comparison. It then encodes.
Strings shorter than five UTF-16 units are never pooled, because a reference
costs eight bytes.

The receiver calls `validate_compact`. It instantiates each instance and
restores pooled text into an ordinary version 1 batch in a caller buffer,
then validates. Instances are checked with the same per-instance proof, and
raw runs and failed proofs record by record. The result equals
`expand_to_batch` followed by `validate`. This is tested on every single-bit
flip and every truncation of plain and pooled compact batches.

## Building modules

- **Templates.** `Inference` proposes templates from a trace. It stands in for
  the compiler; see [Gaps](#gaps).
- **Pools from traces.** `PoolTrainer` counts strings at pool operands across
  training traces. Inline styles and paths must repeat (two sightings by
  default). Stylesheets and font faces, which an app loads once per launch,
  need one sighting. A held-out trace then shows whether they recur in the
  next launch.
- **Pools from the build.** `scan_svg_paths` finds SVG path literals in the
  app's built JavaScript. It reads strings in quotes and template literals
  without substitutions, and keeps those that parse as path data with at
  least two commands. For Excalidraw it found 470 literals. They cover 294 of
  the 295 path strings in the held-out trace, so icons a trace never showed
  are covered too.
- `add_pools` adds the entries and returns those that fail their syntax,
  with the reason.

## Evidence

Three unmodified apps were run on the V8 runtime packed with
`--developer-hooks`, headless, with the journal recorded:

- **virtual-list.** `apps/virtual-list` (React 19, TanStack Virtual),
  recorded at 800×600 and 1280×900 (`record.mjs`). The script scrolls down
  16 × 400 px, jumps to the end, scrolls back, and returns to the top.
- **Excalidraw.** Upstream v0.18.1 from `vendor/excalidraw`, unchanged,
  recorded twice (`record-apps.mjs`). The script opens the main menu twice,
  draws a rectangle, an ellipse and a diamond, opens the help dialog, toggles
  dark and light, and switches tools.
- **Workbench.** `apps/workbench`, recorded twice. The script opens six files,
  types, toggles the diff view, and revisits files.

Every module is built from one recording and measured on the other. The raw
output is in
[`tests/aot/uiir/results/linux-x64.json`](../tests/aot/uiir/results/linux-x64.json),
both directions per app; the two directions agree within 3%.

Measurement setup:

- Intel Core Ultra 7 265KF, release build.
- Every variant starts from fresh decoders seeded with the pack's
  `document.bin`.
- The variants run interleaved, with the order rotated each round: one
  warm-up and 21 rounds.
- The machine was shared with other builds, so comparisons use p10.
- Before timing, the program checks that planned validation and
  `validate_compact` leave the same decoder snapshot as plain validation.

### Bytes (whole batches: records, strings and headers)

| | virtual-list | Excalidraw | Workbench |
| --- | ---: | ---: | ---: |
| Original journal | 206,894 | 1,026,520 | 2,473,192 |
| Templates only | 85,026 (−58.9%) | 956,196 (−6.9%) | 2,325,574 (−6.0%) |
| SVG paths alone | 0 | −102,800 | 0 |
| Styles alone | −920 | −742 | −92,380 |
| Resources alone | 0 | −520,242 | −856,532 |
| All pools | 84,106 (−59.3%) | 332,412 (−67.6%) | 1,376,662 (−44.3%) |
| Records matched | 92.6% | 20.1% | 40.6% |
| Module | 2,270 | 733,584 | 760,826 |

The "alone" rows are savings over templates only, measured with that pool
category switched on by itself.

Pool coverage in the held-out traces (strings at pool operands of 5 or more
units, then pooled):

- **Excalidraw.**
  - SVG paths: 294 of 295 (57,675 of 57,682 units).
  - Styles: 84 of 95.
  - Resources: 242 of 253, mostly the 231 font face descriptors Excalidraw
    defines at start-up, about 1,100 units each.
- **Workbench.**
  - Styles: 2,674 of 2,745, through 41 declaration entries and 34
    `style` attribute list entries.
  - Resources: all 13 stylesheet insertions (428,318 units).
- **virtual-list.** Styles: 36 of 256. The `transform` values that both
  viewports share repeat; the rest are unique row offsets.

The modules are large where resources dominate. They hold text that every
launch otherwise sends again, so the bytes move from every launch's transport
into one per-build file.

### CPU (whole trace, p10, µs)

| Variant | virtual-list | Excalidraw | Workbench |
| --- | ---: | ---: | ---: |
| Plain `validate` (today) | 256 | 372 | 1,002 |
| Planned `validate` | **172 (−33%)** | 392 (+5.4%) | 984 (−1.9%) |
| Planned, matching switched off | 262 (+2.3%) | 377 (+1.2%) | 1,011 (+0.9%) |
| Sender, first shadow (validate, matcher, encode) | 367 | 911 | 2,225 |
| Sender, planned with capture, pools and encode | 234 (−36%) | 705 (−23%) | 1,715 (−23%) |
| Sender, planned, no pools | 218 | 642 | 1,537 |
| Receiver, first shadow (expand, then validate) | 398 | 665 | 1,662 |
| Receiver, `validate_compact` | 273 (−31%) | 600 (−10%) | 1,395 (−16%) |

- Planned validation pays where templates cover most records. Below about 30%
  it costs a few percent.
- Excalidraw's +5.4% includes its 8,192-record probation. After that, the
  cost guard switches matching off and the document pays the 1% of the
  matching-off row.
- The planned sender and receiver are 10–36% cheaper than the first shadow's
  separate matcher and expander.
- `validate_compact` costs more than validating the original bytes, because
  it writes the ordinary batch and copies pooled text back. The compact
  transport only pays where the bytes cross a real boundary.

### Mirror outcomes

`tests/aot/uiir/tests/mirror.rs` replays each tap into three `StaticDocument`
engines:

- **Engine A** validates the recorded flushes plainly.
- **Engine B** receives the sender's compact transport, with every pool
  category on, through `validate_compact`.
- **Engine C** validates the recorded flushes with planned validation.

After every recorded frame all three are laid out and compared:

- the DOM in tree order, with kinds, names, attributes, text, element state,
  dirty bits and listeners;
- the fragment tree;
- the display list and property trees from `oxreact-paint::build_frame`;
- the hit target at every point of a 24 px grid;
- the AccessKit tree.

At the end, the decoders' atoms and slots must be equal too.

| Tap | Frames | Hit probes | Peak elements | Instances | Pooled strings |
| --- | ---: | ---: | ---: | ---: | ---: |
| virtual-list 800×600 | 115 | 94,875 | 456 | 257 | 36 |
| virtual-list 1280×900 | 115 | 225,515 | 456 | 257 | 36 |
| Excalidraw 1 | 742 | 1,297,758 | 2,165 | 159 | 620 |
| Excalidraw 2 | 736 | 1,287,264 | 2,165 | 159 | 620 |
| Workbench 1 | 127 | 222,123 | 1,405 | 986 | 2,683 |
| Workbench 2 | 124 | 216,876 | 1,405 | 986 | 2,687 |

All 1,959 frames and 3,344,411 hit probes were identical across the three
engines.

Two negative controls show that the comparison is able to fail:

- swapping two text operands of an instance changes engine B's DOM;
- redirecting one pooled reference to another valid entry of the same kind
  and property still validates, and engine B's mirror differs on the next
  frame.

## Matching rules

- **One flush, one document.** An instance never spans a flush, a forced read
  (which flushes first) or a document. The runtime validates once per applied
  flush (`oxreact-js` `apply_journal`). A caller that knows of a reentrant
  callback inside one flush passes its record index as a barrier.
- **Exact records.** Opcode, flags, every node relation, every atom and every
  constant must agree. A record that is not a template opcode, DEFINE_ATOM
  included, ends a candidate run.
- **Atoms by text.** Atom ids are learned from accepted DEFINE_ATOM records,
  per kind. Ambiguous texts disable their templates, and atoms from a batch
  that is not committed are forgotten.
- **Outside means outside.** A node slot never binds a node the same instance
  created. A text slot used twice must carry the same text both times.
- **Fail closed.** The shadow stops for good on an invalid original, a
  failed expansion, or an expansion that differs. Planned validation never
  stops: it falls back to the plain code.

## Decision

The roadmap's exit test asks for reduced CPU time or total bytes, and says to
disable matching where it costs more than it saves.

- **Bytes: reduced** on all three apps, on held-out runs: −59%, −68% and −44%.
  Each pool category was measured alone:
  - SVG paths save 10% on Excalidraw, through the build-time scan.
  - Styles save 4% on Workbench.
  - Static resources save 51% on Excalidraw (font faces) and 35% on
    Workbench (stylesheets).
- **CPU: reduced where templates cover the work.** Planned validation cuts
  virtual-list validation by 33% and Workbench by 2%. The cost guard stops
  Excalidraw paying more than about 1% once probation ends. The new sender
  and receiver are 10–36% cheaper than the first shadow.
- **Default: unchanged.** Everything stays behind the `uiir` feature and an
  explicit `install_plan`. The recommended opt-ins for the lead, in
  `target/aot/next/uiir.md`:
  - Planned validation is safe with any module, so it can be enabled per app
    once `uiir_shadow` shows at least 30% of records matched.
  - Use the compact transport and pools only across a real boundary (the
    compact bridge, replay files, a remote): inside one process the batch is
    already shared, and `validate_compact` costs more than plain `validate`.

## Running it

```sh
# Unit and integration tests (no window, no runtime)
cargo test -p oxreact-types --lib uiir
cargo test -p oxreact-journal --features uiir --test uiir

# Measure a module on a tap pair (prints JSON)
cargo run --release -p oxreact-journal --features uiir --example uiir_shadow -- \
  --train a.oxjtap --test b.oxjtap [--scan-js <app build dir>] [--pools all] \
  [--module-out app.uiir]

# End to end: virtual-list (built here or given), optionally Excalidraw and
# Workbench binaries built with --developer-hooks
node tests/aot/uiir/run.mjs --binary <virtual-list> \
  [--excalidraw <excalidraw> --excalidraw-build vendor/excalidraw/excalidraw-app/build/assets] \
  [--workbench <workbench>]
```

`run.mjs` writes everything under `target/aot-uiir/` and puts a timeout on
every child process. Without `OXREACT_UIIR_TAPS`, the mirror test prints how
to run it and passes, so `cargo test` needs no runtime.

## Gaps

- **Template producer.** Templates come from trace inference, standing in
  for the compiler (M5 precalculation, owned elsewhere). Pools come from
  traces and the build-time SVG scan. A wrong module can only cost time,
  because every instance is proven at runtime.
- **Host wiring.** Nothing installs a plan yet. There is no CLI flag and no
  pack entry. The suggested wiring is in `target/aot/next/uiir.md`.
- **Engine instantiation.** The engine still applies records one by one.
  Instantiating templates in the mirror is an engine-area change, not
  measured here.
- **Module size.** Pool entries are text. Resource pools duplicate content
  that the pack partly holds in other forms, and font face descriptors name
  hashed URLs, so a module is per build. Referring to pack assets instead of
  copying them is not done.
- **Coverage.** Excalidraw's templates cover 20% of records: most of its UI
  trees appear once. Both recordings of each app follow the same script, so
  held-out means a second launch, not a different user flow. React 18.3,
  macOS and Windows were not measured.
- **Reentrancy.** The journal format has no marker for a reentrant callback
  inside a flush. Barriers rely on the caller.
- **Noise.** Timings come from a shared machine. p10 values are used for
  comparisons, and the medians and p90s are in the JSON.
