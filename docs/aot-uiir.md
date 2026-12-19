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
  result always equals plain validation. A build keeps only the templates
  that paid for themselves on its training recording, and each document
  weighs what matching costs against what it saves as it runs.
- **Compact transport.** A sender replaces matched runs with a template index
  and the instance's live ids and operands. A receiver instantiates the
  compact batch back into an ordinary batch and validates it in one step
  (`BatchDecoder::validate_compact`).
- **Typed pools.** SVG path data, CSS declarations and static resources
  (stylesheets, font faces, URLs) that equal a pool entry are sent by
  reference. Each category can be switched on alone.

Results on held-out recordings, where the module is built from one run and
measured on another:

| App | Bytes | Validation CPU, before | Validation CPU, now | Mirror |
| --- | --- | --- | --- | --- |
| virtual-list | −59% | −33% | −32% to −33% | identical |
| Excalidraw | −68% | +5.2% to +6.0% | −0.3% to +0.1% | identical |
| Workbench | −44% | −2.5% to −2.9% | −2.7% to −3.4% | identical |

"Now" is the selected module with the default cost guard, pinned to one
core, over both held-out directions and two runs each (p10 against plain
validation in the same run). "Before" is the previous code on the same
recordings. On all six recordings, and on two of them again with their
selected modules, 2,819 frames had identical DOM, layout, paint, hit tests
on a grid, accessibility tree and decoder state, and a fourth decoder with
the default cost guard validated exactly what plain validation did. **Nothing
changes by default**: the `uiir` feature of `oxreact-journal` is off. With
the feature on, `validate` runs the code it always ran until a plan is
installed.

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
| Planned validation | `crates/oxreact-journal/src/uiir/plan.rs`, `decoder.rs` | `Plan` (templates compiled to record heads, head signatures, constant atoms and operand rules, dispatched by opcode and first atom, longest first). `DocumentPlan` (per-document binding, cost guard, stats per document and per template). `CostModel`, `PlanConfig`. `BatchDecoder::install_plan`. |
| Template selection | `crates/oxreact-journal/src/uiir/select.rs` | `select`: replays training journals with a plan and keeps the templates whose weighed net is positive, to a fixed point. |
| Compact transport | `crates/oxreact-journal/src/uiir/compact.rs`, `decoder.rs` | `OXUC` version 2 encoding with pooled strings. `expand_to_batch`, and `BatchDecoder::validate_compact`. |
| Typed pools | `crates/oxreact-journal/src/uiir/pools.rs` | `PoolIndex` (the sender's lookup), `PoolTrainer` and `add_pools` (module building), `scan_svg_paths` (SVG path literals in built JavaScript), per-category stats and toggles. |
| Matcher, inference, shadow | `crates/oxreact-journal/src/uiir/{matcher,infer,shadow}.rs` | The first shadow's exact matcher, kept as the reference. Template proposals from traces. `ShadowSession` and `ShadowTap` now run the planned sender and the `validate_compact` receiver. |
| Benchmark | `crates/oxreact-journal/examples/uiir_shadow.rs` | Builds a module from one tap (optionally `--select` on it), measures another: bytes per pool category, plan and per-template counters, and interleaved CPU timings of every variant. |
| Mirror differential | `tests/aot/uiir/` | Records real taps (`record.mjs`, `record-apps.mjs`), then replays each into three engines and a cost-guarded decoder and compares them after every frame (`tests/mirror.rs`). `run.mjs` runs everything. |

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
- **A head signature.** The opcode and flags of the first eight ops, 16 bits
  each, in one 128-bit word with a mask for templates shorter than eight.
- **A try order.** The candidates of a record are tried longest first, then
  in module order, so a template that another one starts with is tried after
  it. A template whose ops repeat an earlier one's is dropped, and each
  dispatch key keeps at most 16 candidates (`MAX_CANDIDATES`), the longest.
  `Plan::summary` reports what was kept.

Each document's `DocumentPlan` binds atom texts to ids from the decoder's own
accepted atoms. The binding is seeded lazily from the decoder when the plan
is installed, then updated as DEFINE_ATOM records are accepted, and rolled
back if a batch is not committed. From the binding it builds dispatch tables
from (opcode, atom id) to templates. A new atom updates only its own entries.
The tables are rebuilt only after a rollback, an ambiguity, or a compact
expansion that changed the binding. A record therefore tries only the
templates that start with its own tag or attribute name.

The decoder walks a batch in runs. A run of records whose opcodes start no
live template, and are not DEFINE_ATOM, goes through the plain per-record
code in a tight loop. At a record that may start a template it checks, in
order:

1. The dispatch table: the candidates for this opcode and atom.
2. Each candidate's head signature against the next eight records' opcodes
   and flags, one masked compare. Most misses end here.
3. The first record's atoms, the remaining heads, and the other atoms.
4. The operands, structurally.
5. The proof.

On Excalidraw's held-out recording the inferred module makes 3,297 attempts
for 159 instances. The selected module makes 1,688 for 155.

The operand rules depend on what the caller needs. A sender, which encodes
the instance, captures exact values: constant strings must equal the
module's, a text slot used twice must carry the same text, and an outside
node may not be one of the instance's own locals. Validation alone only
needs what plain validation checks: for these opcodes a string operand is
range-checked and never read, so without capture a constant or slot string
only has to name a string of the batch. An outside node that is one of the
instance's locals cannot pass the proof, which wants it live before the run
and every local fresh.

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
decodes, not only a correct one, and for every guard setting.

Guardrails (`PlanConfig`):

- **Cost guard** (`costs`, on by default). See the next section.
- **Probation.** With the cost guard, a document that has proven no
  instance after `probation_records` (8,192) switches matching off.
- **Share guard** (`min_matched_percent`, off by default). The first guard:
  after probation, matching switches off below this share of records
  proven through instances. It is kept for comparison. On Excalidraw it
  loses (see [CPU](#cpu-whole-trace-p10)).
- **Barriers.** Record indices no instance may straddle, for a caller that
  knows of a reentrant callback inside one flush. They apply to the next
  batch only.
- **Ambiguity.** A text defined under two atom ids disables every template
  that uses it.
- **Capture.** Off by default. A sender turns it on to keep segments and
  values for the encoder. `PlanConfig::bytes_first()` is the sender's
  configuration: capture on, no cost guard, so it saves every byte the
  module allows.

Once a document has switched matching off and does not capture, `validate`
takes the plain loop again and only counts the batch. A compact batch later
rebinds the decoder's atoms before it is expanded.

## Selection and the cost guard

Matching costs time on every record that may start a template, and saves it
only on records that an instance covers. Two mechanisms keep the first below
the second. Both use integer weights (`CostModel`) in units of about a
nanosecond of this build on the reference machine. Only their ratios matter:

| Weight | Units | What it stands for |
| --- | ---: | --- |
| `record` | 24 | Validating one record plainly |
| `compare` | 1 | Comparing one record head of a candidate |
| `screen_record` | 3 | Checking one record's atoms and operands |
| `proof_node` | 25 | Proving one outside node or local |
| `attempt` | 2 | Starting one candidate, with its signature |
| `lookup` | 4 | Looking up a record's candidates |
| `overhead` | 1 | The planned loop, per record of a matching batch |

An instance of a template with n ops and p proof nodes saves
n × (record − compare − screen_record) − attempt − p × proof_node. A miss
costs the attempt, the heads it compared and, past the screen, the checks
and the proof it reached. The weights were set from instrumented timings
(plain validation at 27–33 ns per record on these recordings, an instance
at 16–20 ns per covered record, a failed attempt at a few ns), then checked
by the end-to-end runs below. They are not fitted to them.

**Selection, at build time** (`uiir::select`, `uiir_shadow --select`).
The training recording is validated again with the plan, every template
tried and none retired (`replay_config`). Each template's misses and
instances are weighed, and templates whose net is not positive are dropped.
Dropping one can let another match where it used to, so the replay repeats
on the smaller module until nothing changes, at most eight times. On the
recordings here it took one replay for virtual-list and two for the others:

| App | Templates inferred | Kept | Dropped |
| --- | ---: | ---: | --- |
| virtual-list | 3 | 3 | none |
| Excalidraw | 16 | 9 | six that matched nothing on the other recording either, and one 9-op template with four instances |
| Workbench | 16 | 10 | six whose misses and proofs outweighed their instances |

**The cost guard, at run time.** Each document keeps a credit per template,
starting at eight instances' saving. A miss spends from it and an instance
adds its saving, up to twice the start. A template whose credit is gone is
retired for that document. Eight instances, rather than one, because a
template's instances often come together long after the records that only
tried it: Excalidraw's help dialog brings most instances of two of its
templates at once, and a one-instance allowance retired both before then.
The document also keeps a balance, starting at 16,384 units and capped at
four times that. Every lookup, miss and instance moves it, as does the
planned loop's per-record overhead, and matching switches off for the
document when it goes below zero. What matching can lose on any document is
therefore bounded by the allowance plus one candidate loop, however the
document behaves.

**Determinism.** Every decision above depends only on the module, the
batches and the weights. Counters are integers and no clock is read.
Candidate lists are vectors in the plan's fixed order, and hash maps are
only looked up, never iterated to decide anything. The same journal gets
the same instances, retirements, switch-off point and captured values on
every run and every machine. A test runs one journal through decoders with
different hash seeds and compares all of them. Selection is deterministic in
the same way. None of these decisions changes what validation accepts.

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

Every module is built from one recording and measured on the other, both
ways. The modules are the same inferred modules as in the previous results;
`--select` then selects on the training recording. The raw output is in
[`tests/aot/uiir/results/linux-x64.json`](../tests/aot/uiir/results/linux-x64.json):
`bench` (every variant, bytes), `cpu_validation` (validation only, two runs
per direction), `before_after` and `mirror`.

Measurement setup:

- Intel Core Ultra 7 265KF, release build, every run pinned to one
  performance core (`taskset -c 4`). The CPU is hybrid, and unpinned runs
  moved plain validation by up to 80%.
- Every variant starts from fresh decoders seeded with the pack's
  `document.bin`.
- The variants run interleaved, with the order rotated each round: one
  warm-up, then 25 rounds for validation and 21 for the full set.
- Other agents were building on the machine. Comparisons are within one run
  against plain validation in the same binary, at p10. Medians agree to
  about a point and are in the JSON. Rebuilding moves plain validation by
  2–3% from code layout alone, so absolute times of different builds are
  not compared.
- Before timing, the program checks that every planned configuration and
  `validate_compact` leave the same decoder snapshot as plain validation.

### Bytes (whole batches: records, strings and headers)

| | virtual-list | Excalidraw | Workbench |
| --- | ---: | ---: | ---: |
| Original journal | 206,894 | 1,026,520 | 2,473,192 |
| Templates only | 85,026 (−58.9%) | 956,960 (−6.8%) | 2,332,310 (−5.7%) |
| SVG paths alone | 0 | −102,800 | 0 |
| Styles alone | −920 | −742 | −92,380 |
| Resources alone | 0 | −520,242 | −856,532 |
| All pools | 84,106 (−59.3%) | 333,176 (−67.5%) | 1,383,398 (−44.1%) |
| All pools, inferred module | 84,106 | 332,412 (−67.6%) | 1,373,622 (−44.5%) |
| Records matched | 92.6% | 19.8% | 39.2% |
| Module | 2,270 | 725,724 | 755,714 |

The figures are for the selected module unless marked, on the second
recording of each app (the other direction is within 0.1%). The "alone" rows
are savings over templates only, measured with that pool category switched
on by itself. Selection is chosen for validation CPU. It gives up 764 bytes on
Excalidraw and 9,776 on Workbench (0.2% and 0.7% of the compact transport),
because the templates it drops still matched a few times. The sender
(`bytes_first`) tries every template of the module it is given, so the
bytes are the same with or without the cost guard.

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

### CPU (whole trace, p10)

Validation, against plain `validate` in the same run. Each range covers both
directions and two runs per direction:

| Variant | virtual-list | Excalidraw | Workbench |
| --- | ---: | ---: | ---: |
| Plain `validate` (today) | 253–256 µs | 364–366 µs | 972–1,004 µs |
| **Selected module, cost guard (default)** | **−31.7 to −33.2%** | **−0.3 to +0.1%** | **−2.7 to −3.4%** |
| Selected module, no guard | −32.0 to −33.4% | −0.6 to −1.4% | −3.8 to −4.2% |
| Selected module, share guard (the first guard) | −32.0 to −33.8% | +2.4 to +2.9% | −4.4 to −4.9% |
| Inferred module, cost guard | −31.9 to −33.3% | +0.9 to +1.9% | −0.4 to +0.1% |
| Inferred module, no guard | −31.9 to −33.6% | 0.0 to +0.8% | −1.2 to −2.0% |
| Matching switched off | −0.9 to +1.1% | +0.2 to +0.6% | −0.4 to +0.4% |

The previous code against this code, on the same inferred modules, each
against its own plain validation (`before_after`):

| | virtual-list | Excalidraw | Workbench |
| --- | ---: | ---: | ---: |
| Before: module order, share guard | −32.8 to −33.1% | +5.2 to +6.0% | −2.5 to −2.9% |
| Now: inferred module, cost guard | −31.7 to −32.1% | +1.1 to +1.9% | −0.4 to +0.4% |
| Now: selected module, cost guard (from `cpu_validation`) | −31.7 to −33.2% | −0.3 to +0.1% | −2.7 to −3.4% |

What changed Excalidraw's +5–6%:

- **The share guard was the loss, not the cure.** The earlier version of
  this document said the guard switched Excalidraw's matching off after
  probation and left it 1% above plain. Its counters came from the sender,
  which never switches off, not from the guarded validator. In fact
  Excalidraw's instances come late (the help dialog brings most of them),
  so the share guard paid for 8,192 records of misses and switched off
  before the instances that pay for them. On the selected module it is
  still +2.4 to +2.9%, against −0.6 to −1.4% with no guard.
- **Misses got cheap.** Longest-first order, the head signature and plain
  runs between possible starts cut a failed attempt to one masked compare,
  and records that cannot start a template to the plain loop. Without
  capture, constant strings are no longer compared.
- **Selection removed the templates that never paid**: 3,297 attempts
  became 1,688 for 4 fewer instances.

What it costs:

- **The guard's bookkeeping.** About one point against no guard on
  Excalidraw and Workbench: every miss and instance updates a template
  credit and the document balance.
- **Without selection, the guard can cost more than the share guard did.**
  On Workbench's inferred module, the guard retires a template whose
  instances come late, and its bookkeeping covers 14,900 attempts. That is
  −0.4 to +0.4%, where the previous code got −2.5 to −2.9%. Selection
  brings it back to −2.7 to −3.4%. Use a selected module.

The sender and the receiver (full set, second recording of each app):

| Variant | virtual-list | Excalidraw | Workbench |
| --- | ---: | ---: | ---: |
| Sender, first shadow (validate, matcher, encode) | 368 µs | 834 µs | 2,037 µs |
| Sender, planned with capture, pools and encode | 239 µs (−35%) | 685 µs (−18%) | 1,697 µs (−17%) |
| Sender, planned, no pools | 228 µs | 625 µs | 1,521 µs |
| Receiver, first shadow (expand, then validate) | 396 µs | 648 µs | 1,632 µs |
| Receiver, `validate_compact` | 269 µs (−32%) | 592 µs (−9%) | 1,411 µs (−14%) |

- Planned validation pays where templates cover the work: a third of
  virtual-list's validation, 3% of Workbench's. On Excalidraw, where 20% of
  records are covered, it now breaks even instead of losing 5–6%.
- `validate_compact` costs more than validating the original bytes, because
  it writes the ordinary batch and copies pooled text back. The compact
  transport only pays where the bytes cross a real boundary.

### Mirror outcomes

`tests/aot/uiir/tests/mirror.rs` replays each tap into three `StaticDocument`
engines and one more decoder:

- **Engine A** validates the recorded flushes plainly.
- **Engine B** receives the sender's compact transport, with every pool
  category on, through `validate_compact`.
- **Engine C** validates the recorded flushes with planned validation and no
  cost guard, so matching runs through the whole trace.
- **Decoder G** validates the recorded flushes with the default cost guard,
  which retires templates and may switch matching off part way. Its
  validated records must equal the flush's and its final state engine A's.

After every recorded frame A, B and C are laid out and compared:

- the DOM in tree order, with kinds, names, attributes, text, element state,
  dirty bits and listeners;
- the fragment tree;
- the display list and property trees from `oxreact-paint::build_frame`;
- the hit target at every point of a 24 px grid;
- the AccessKit tree.

At the end, the decoders' atoms and slots must be equal too. Every tap used
the module trained on the other recording of its app:

| Tap | Module | Frames | Hit probes | Peak elements | Instances | Pooled strings | G matched records |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| virtual-list 800×600 | inferred | 115 | 94,875 | 456 | 257 | 36 | 7,357 |
| virtual-list 1280×900 | inferred | 115 | 225,515 | 456 | 257 | 36 | 7,357 |
| Excalidraw 1 | inferred | 742 | 1,297,758 | 2,165 | 159 | 620 | 2,684 |
| Excalidraw 2 | inferred | 736 | 1,287,264 | 2,165 | 159 | 620 | 2,684 |
| Excalidraw 2 | selected | 736 | 1,287,264 | 2,165 | 155 | 620 | 2,648 |
| Workbench 1 | inferred | 127 | 222,123 | 1,405 | 852 | 2,683 | 11,793 |
| Workbench 2 | inferred | 124 | 216,876 | 1,405 | 852 | 2,687 | 11,793 |
| Workbench 2 | selected | 124 | 216,876 | 1,405 | 902 | 2,687 | 11,560 |

All 2,819 frames and 4,848,551 hit probes were identical across A, B and C,
and decoder G agreed with A on every flush. Workbench's sender proves fewer,
longer instances than before (852, from 986) because candidates are now
tried longest first. Its compact transport is 3,040 bytes smaller for it.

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
- **Exact records.** Opcode, flags, every node relation and every atom must
  agree. A record that is not a template opcode, DEFINE_ATOM included, ends
  a candidate run. With capture, every constant string must agree too.
  Without it, a string operand only has to be in range, as in plain
  validation.
- **Atoms by text.** Atom ids are learned from accepted DEFINE_ATOM records,
  per kind. Ambiguous texts disable their templates, and atoms from a batch
  that is not committed are forgotten.
- **Outside means outside.** With capture, a node slot never binds a node
  the same instance created, and a text slot used twice must carry the same
  text both times. Without capture, the proof rejects the first, and plain
  validation never compares texts.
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
- **CPU: reduced where templates cover the work, and never measurably
  worse.** With a selected module and the default cost guard, validation is
  32–33% cheaper on virtual-list and 3% on Workbench. On Excalidraw it is
  at plain validation's cost, where it used to be 5–6% above. The guard
  bounds what matching can lose on a document it does not fit. The sender
  and receiver are 9–35% cheaper than the first shadow.
- **Default: unchanged.** Everything stays behind the `uiir` feature and an
  explicit `install_plan`. Nothing is promoted by this work. For an opt-in:
  - Build the module with selection (`uiir_shadow --select`, as `run.mjs`
    does) and keep the default `PlanConfig`. Planned validation is safe with
    any module. An unselected module costs up to 2% on Excalidraw.
  - Use the compact transport and pools only across a real boundary (the
    compact bridge, replay files, a remote): inside one process the batch is
    already shared, and `validate_compact` costs more than plain `validate`.

## Running it

```sh
# Unit and integration tests (no window, no runtime)
cargo test -p oxreact-types --lib uiir
cargo test -p oxreact-journal --features uiir --test uiir

# Build (and select) a module on one tap, measure it on another (prints JSON).
# Pin it to one core on a hybrid CPU: taskset -c 4 ...
cargo run --release -p oxreact-journal --features uiir --example uiir_shadow -- \
  --train a.oxjtap --test b.oxjtap [--select] [--scan-js <app build dir>] \
  [--pools all] [--module-out app.uiir] [--variants plain_validate,planned_validate]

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
- **Host wiring.** The compact runtime installs a plan from a trusted host
  file in developer builds only (see above). There is no CLI flag and no
  pack entry. The live run in that section predates the cost guard and
  selection. Its counter checks (`tests/aot/uiir/host.mjs`) still hold
  under the new rules, since the unrelated page proves no instance in
  probation and the others do, but it has not been rerun.
- **Cost weights.** The `CostModel` weights were set by hand from timings on
  one machine and checked end to end, not fitted. On another CPU the ratios
  may differ. The guard's own bookkeeping costs about one point of
  validation time. Charging once per batch instead of per attempt might
  remove most of it; that was not tried.
- **Selection.** Selection uses one training recording that follows the
  same script as the held-out one. A template dropped there may pay in
  another user flow. Selection also trades a little transport (0.2–0.7%)
  for validation time.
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
- **Noise.** Timings come from a shared machine, pinned to one performance
  core. p10 values are used for comparisons, and the medians and p90s are in
  the JSON. Code layout alone moves a build's plain validation by 2–3%, so
  results compare variants within one binary and one run.
