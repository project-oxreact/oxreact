# UIIR shadow matching (roadmap M6)

*Experimental · AOT track · Linux evidence only*

This is the first M6 step from the V8-free roadmap (`oxreact-aot.md`, "Lower
UIIR without disrupting React"). React keeps ownership of every root. At a
journal flush, a shadow looks for runs of records that exactly match a
template, encodes each run as a template index plus the instance's live node
ids and operands, expands that encoding back into ordinary records, and checks
that the result validates and equals the original. **The mirror always
receives the original batch.** No mode applies an expansion, and matching is
off unless a caller opts in.

The result on `apps/virtual-list`: the expansion produces the same mirror
state on every frame. The encoding cuts journal transport bytes by 59%. In
this placement, matching costs more CPU than the smaller transfer saves.
Matching therefore stays disabled, and only the data side (schema, validator,
templates) is kept. See [Decision](#decision).

## What exists

| Part | Where | What it does |
| --- | --- | --- |
| UIIR v1 schema and codec | `crates/oxreact-types/src/uiir.rs` | Typed module (string pool, templates, ops, operands, slots). It has a versioned little-endian binary encoding with sections, and a validator that a consumer cannot bypass (`ValidModule`). |
| Matcher and expander | `crates/oxreact-journal/src/uiir/matcher.rs` | Exact template matching on a validated batch, per-document atom binding, and expansion back into records. |
| Compact transport | `crates/oxreact-journal/src/uiir/compact.rs` | The measured encoding: raw runs plus instances, with strings that only template constants used left out. `expand_to_batch` rebuilds an ordinary version 1 batch. |
| Shadow | `crates/oxreact-journal/src/uiir/shadow.rs` | `ShadowSession` (one document), `ShadowTap` (a `JournalTap` over real flushes) and `shadow_tap_file` (a recorded session). |
| Template proposals | `crates/oxreact-journal/src/uiir/infer.rs` | Proposes templates from recorded batches, in place of the compiler producer (see [Gaps](#gaps)). |
| Benchmark | `crates/oxreact-journal/examples/uiir_shadow.rs` | Infers templates from one tap, shadows another, and prints bytes and median CPU time per stage. |
| Mirror differential | `tests/aot/uiir/` | Records real taps (`record.mjs`), then replays them into two engines and compares their mirror outcomes after every frame (`tests/mirror.rs`). `run.mjs` runs everything. |

All journal-side code is behind the `uiir` cargo feature of `oxreact-journal`,
which is off by default. `ShadowMode::Off` is the default, and with it
`ShadowTap` only forwards to its inner tap.

## The schema

A module is a header (`OXUIIR\0\x01`, version, required and optional flags)
followed by sections. Each section has a kind, a required bit and a byte
length. Version 1 defines a strings section and a templates section. A reader
rejects an unknown section whose required bit is set and skips an optional
one. The style, layout and paint layers of the roadmap's data model would be
future sections.

A template is an ordered list of ops over a subset of journal opcodes:
CREATE_ELEMENT, CREATE_TEXT, INSERT, SET_ATTR, SET_TEXT and SET_STYLE. Each op
has three operands:

- `Zero`: the literal word zero.
- `Local(n)`: a node the template creates, defined by exactly one create op
  before any use.
- `Slot(n)`: an outside value. A slot is either a `Node` (a live node the
  template did not create, such as an outside parent) or `Text` (a string of
  the batch).
- `String(i)`: constant text from the pool.
- `Atom(i)`: a tag, attribute, CSS property or namespace name, by its text. A
  template never carries a document's atom id.

The validator rejects all of the following:

- a bad magic, version, required flag or reserved bit;
- an unknown required section, a duplicate section, trailing bytes, or a
  truncation at any offset;
- a count above the limits, or above what the remaining bytes could hold
  (checked before allocating);
- a zero or duplicate template id, or an out-of-range string index;
- an opcode outside the subset, or an operand tag that does not fit its
  position;
- a local used before its definition, redefined, or never defined;
- an element op on a text local, or a text local used as a parent;
- a slot that is out of range, of the wrong kind, or unused;
- a parent cycle, including inserting a node under itself, or a local
  inserted twice;
- a reference sibling that is not a child of the parent;
- flags other than IMPORTANT on SET_STYLE;
- an empty template or an empty atom text.

The unit tests feed every prefix and every single-bit flip of an encoded
module to the decoder. Each one either fails or decodes to a module that
validates again.

## Matching rules

- **One flush, one document.** Matching runs on one validated batch at a time,
  with one session per document, so an instance never spans a flush, a forced
  read (which flushes first) or a document. The runtime calls the tap once per
  applied flush (`oxreact-js` `apply_journal`). A caller that knows of a
  reentrant callback inside one flush passes its record index as a barrier.
  An instance never straddles a barrier.
- **Exact records.** Opcode, flags, every node word, every atom id and every
  constant must agree. A record that is not a template opcode, DEFINE_ATOM
  included, ends a candidate run. In a real trace, the first row after new
  atoms are defined therefore stays raw.
- **Atoms by text.** Each document learns its atom ids from DEFINE_ATOM in
  journal order. If the same text is defined under two ids, the binding
  becomes ambiguous and no template that uses that text matches. Atoms
  learned in a batch the session rolls back are forgotten.
- **Outside means outside.** A node slot never binds a node that the same
  instance created. A text slot used twice must carry the same text both
  times.
- **Fail closed.** An original batch that does not validate, an expansion
  that fails, or an expansion that differs stops the session for good. The
  divergence is recorded with its batch and record index. The mirror is never
  affected.

## Evidence

The evidence comes from the unmodified `apps/virtual-list` (React 19.0.0 and
TanStack Virtual), built by Vite and packed onto the V8 runtime with developer
hooks. It ran headless under test control with `--record-journal`.

The trace was:

1. Open at the top.
2. Scroll the wheel down 16 × 400 px, which replaces every initially mounted
   row (rows 0–17 become 154–177).
3. Jump to `scrollTop = 1e9`. The last row is mounted.
4. Scroll the wheel back 4 × 400 px.
5. Return to the top, with the same rows as the start.

Each checkpoint's row indices are in `target/aot-uiir/*.checkpoints.json`.
The taps were recorded at 800×600 and 1280×900. Templates were inferred from
one tap and measured on the other. The scroller's height is set by CSS, so
both traces carry the same workload of 28 flushes and 7,946 records.

The raw output is in
[`tests/aot/uiir/results/linux-x64.json`](../tests/aot/uiir/results/linux-x64.json).
It was measured on an Intel Core Ultra 7 265KF, release build, with the median
of 21 repeats. The machine was shared with concurrent builds: the two
directions differ by up to 1.6× in time. Byte counts are exact.

### Templates

The proposal step found the row that `App.tsx` writes: a `div` with four
`span`s. It has 29 ops, 11 locals and 9 text slots: time, level class, level,
service, message, row number, `data-index`, row class and `transform`. The
constants `row-time`, `row-service`, `row-label`, ` #` and `virtual-row` are
shared by every row. Two smaller span templates catch the rows that new atoms
split. The module is 1,366 bytes
([`virtual-list-rows.uiir`](../tests/aot/uiir/virtual-list-rows.uiir)). No
10,000-row snapshot is stored.

### Bytes

| Measure | Original journal | Compact | Change |
| --- | ---: | ---: | ---: |
| Records matched | 7,357 of 7,946 (92.6%) | 257 instances | |
| Record bytes | 127,136 | 30,880 | −75.7% |
| Whole batches (records + strings + headers) | 206,894 | 84,914 | −59.0% |
| One row | 464 record bytes | 84 instance bytes | −81.9% |

A row also drops its five constant strings from the string table: 41 UTF-16
units and five offsets, or 102 bytes. The compact header adds 8 bytes to an
empty flush.

### CPU (28 flushes, 7,946 records)

| Stage | 800×600 trace | 1280×900 trace |
| --- | ---: | ---: |
| Ordinary decode and validate, alone | 401 µs | 249 µs |
| Matching (records collected + match) | 68 µs | 64 µs |
| Compact encoding | 58 µs | 55 µs |
| Expansion | 131 µs | 113 µs |
| Validating the expansion and comparing | 445 µs | 283 µs |

Matching costs about 8–9 ns per record, or 17–26% of the ordinary validation
it sits beside. Matching plus encoding adds 31–48%.

### Mirror outcomes

`tests/aot/uiir/tests/mirror.rs` replays each tap into two `StaticDocument`
engines:

- engine A gets the recorded flushes;
- engine B gets the flushes rebuilt from the compact encoding.

After every recorded frame, both engines are laid out and their outcomes are
compared:

- the DOM in tree order, with kinds, names, attributes, text, element state,
  dirty bits and listeners;
- the fragment tree, without its process-wide `generation`;
- the display list and property trees from `oxreact-paint::build_frame`;
- the hit target at every point of a 24 px grid;
- the AccessKit tree.

Across both taps, 230 frames, 56 flushes, 514 instances and 320,390 hit
probes were all identical.

A negative control swaps two text operands of one instance after matching.
`same_records` catches the change, and engine B's DOM differs on the next
frame, so the comparison is able to fail.

## Decision

The roadmap's exit test asks for reduced CPU time or total bytes, and says to
disable matching if it costs more than it saves.

- **Bytes:** reduced. Transport is 59% smaller on the targeted workload, and
  rows are 82% smaller.
- **CPU:** not reduced here. The shadow matches after the batch has already
  crossed from JavaScript to Rust, so the bytes it saves are an in-process
  buffer handoff of about 122 KB per trace. That costs microseconds, and the
  matching and encoding cost about 120 µs. The roadmap says the first
  prototype can save transport and mirror work, but mirror work is unchanged:
  the expansion replays the same records.

**Matching stays disabled.** The validated schema and template modules are
kept as data. Turning matching on would pay only if both of these hold:

1. **The source emits instances.** oxreact-dom would write a template instance
   instead of 29 records, which skips most of the JavaScript encoding work.
   That needs a JavaScript change, which was out of scope here.
2. **The engine instantiates templates.** Today it applies the expanded
   records one by one. Instantiating templates directly needs an engine-area
   change.

Both have to be measured before any template is applied.

## Running it

```sh
# Unit and integration tests (no window, no runtime)
cargo test -p oxreact-types --lib uiir
cargo test -p oxreact-journal --features uiir --test uiir

# End to end: build and pack the app, record two taps, benchmark, and run
# the mirror differential. Needs the oxreact CLI and a V8 runtime.
node tests/aot/uiir/run.mjs --oxreact <oxreact> --runtime <oxreact-runtime>
# or, with an app already built with --developer-hooks:
node tests/aot/uiir/run.mjs --binary <virtual-list-native>
```

`run.mjs` writes everything under `target/aot-uiir/` and puts a timeout on
every child process. Without `OXREACT_UIIR_TAPS`, the mirror test prints how
to run it and passes, so `cargo test` needs no runtime.

## Gaps

- **Template producer.** `infer.rs` proposes templates from a recorded trace
  and stands in for the compiler (M5 precalculation, owned elsewhere). One
  execution is only evidence. Here that is safe because every instance is
  matched exactly at runtime, so a wrong proposal can only cost time.
  Compiler-produced templates from JSX are not done.
- **Host wiring.** `ShadowTap` implements `JournalTap`, so a host can install
  it through `oxreact_js` `Loader::with_journal_tap`. Nothing installs it yet,
  and no CLI or runtime flag exists. A host-side opt-in, for example
  `--uiir-shadow <module.uiir>`, is the lead's call. The evidence uses
  recorded taps of the real runtime, which carry the same bytes the tap would
  see.
- **Trace coverage.** Headless test control has no window resize, so a second
  viewport stands in for it. This app's scroller is CSS-sized, so the two
  traces carry the same workload. The app has no unmount control, and the
  roadmap's unmount step is not recorded. Focus is not exercised.
- **Other workloads.** SVG paths, CSS declarations and static paint resources
  are not tested. Neither are the style, layout and paint template layers,
  React 18.3, other apps, macOS or Windows.
- **Reentrancy.** The journal wire format has no marker for a reentrant
  callback inside a flush. The shadow relies on one tap call per applied
  flush, plus caller-supplied barriers.
- **Noise.** Timings come from a shared machine. They are medians of 21
  repeats per direction, not the interleaved paired protocol of M0.
