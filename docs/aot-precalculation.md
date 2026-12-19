# Precalculation (experimental, M5)

*Status: report-only. Rewriting exists behind an explicit experimental switch
and is off everywhere by default. The two structural rewrites, dead-branch
removal and guarded specialization, are off even then unless a caller turns
them on. Nothing here is part of a shipped build.*

Precalculation replaces work that every execution would do identically with
its result. The implementation is in `crates/oxreact-compiler/src/precalculate.rs`
and `src/precalculate/`. Its tests and fixtures are in `tests/aot/precalculate/`.

## What it proves

The planner calls `precalculate::analyze(source)` once per JavaScript source
of a final build. Classic scripts go through `analyze_with` with
`SourceKind::Script`. The pass parses the source with oxc 0.158 and
interprets the AST abstractly. It never runs the program, never starts a
JavaScript engine, and never reads the build machine's environment, locale,
clock, files or network. It does not treat one execution as proof.

Each expression resolves to one of three results:

- **Known value.** Evaluating the expression at this point always produces the
  same primitive (`undefined`, `null`, boolean, number or string). It never
  throws and has no observable effect. Only maximal known expressions are
  reported as folds.
- **Table.** An object or array literal, or a `const` alias of one, whose
  identity is never observable. Reads of its own known slots fold. The
  literal stays in the output.
- **Unknown.** The analysis records the leaf cause once, for example
  `call`, `global-read` or `prototype-dependent`. Causes are grouped into the
  effect categories `call`, `write`, `read`, `environment`, `allocation`,
  `schedule`, `exception`, `budget` and `unsupported`.

The analysis folds:

- arithmetic, bitwise, equality and relational operators;
- `typeof`, `void` and `!`;
- `&&`, `||`, `??` and `?:` once their tests are known. Short-circuiting is
  preserved, because an operand that is never evaluated is dropped only
  together with its whole expression;
- sequences and untagged templates;
- `length` and in-range indices of strings;
- the global value properties `undefined`, `NaN` and `Infinity`;
- `const` bindings, `let` and `var` locals and parameters, under the rules
  below;
- own slots of tables.

These operations follow ECMA-262 exactly in `precalculate/value.rs`:
`Number::toString`, `StringToNumber` (including radix prefixes and the full
whitespace set), `ToInt32`/`ToUint32`, abstract equality, and UTF-16
code-unit string comparison.

`Passes` switches each analysis. `Passes::default()` turns on `locals`,
`loops`, `captures` and `partialTables`. These analyses only find more folds.
`Passes::minimal()` is the semantics-1 analysis: closed expressions and
`const` reads in the same function.

## Names and scopes

Every identifier is resolved to its binding through the scope tree that oxc
walks: program, block, `for` heads, `switch`, `catch`, functions, arrows,
classes and static blocks. Declarations land in their real scope: `var` and
function declarations in the enclosing function, and class declarations in
the enclosing block. A binding is visible only in its region. For example, a
parameter default does not see the body's declarations.

A name poisons its binding, and every outer binding with the same name, when
it cannot be resolved with certainty:

- declarations that conflict (other than `var` with `var`);
- Annex B function declarations in blocks, which also create a `var` in the
  enclosing function;
- a binding named `arguments`.

`with` and direct `eval` make every name in the source dynamic. Reused names
in minified code are separate bindings, so `t` in one function and `t` in
another are followed independently.

## Locals through control flow

A `let`, a `var` or a parameter is followed through its function when:

- it is resolved uniquely (not `binding-shadowed`);
- no closure reads or writes it (not `binding-captured`);
- for a parameter, the function does not use `arguments`, which aliases
  parameters in sloppy mode (`arguments-alias`);
- it is not a top-level binding of a classic script, which other scripts and
  the global object share (`global-binding`). A block-level `let` in a script
  is followed;
- it is not declared in a loop head (`loop-head`), directly in a `switch`
  case (`switch-scope`), or in another declaration form the evaluator does
  not model (`declaration-context`).

The state at each point maps followed bindings to known primitives. An
assignment, update or declarator sets the value; `var` starts as
`undefined` at function entry, and `let x;` sets `undefined`. A form the
evaluator does not model, such as a destructuring target, forgets the value.

Branches merge. After `if`, `?:`, `&&`, `||`, `??` and the logical
assignments, a binding keeps its value only if every path that can reach the
merge gives it the same value (SameValue). A path whose test is known and
pure is the only path taken. Destructuring defaults and parameter defaults
are conditional, because they run only for `undefined`. They are evaluated
after the value they default, as the specification orders them.

Other control flow forgets what it writes:

- **`switch`:** each case can be entered by a jump or by falling through.
- **`try`:** `catch` and `finally` can start after any write in `try`.
- **Labeled statements:** `break label` can leave from any point.

Merging costs only what a construct writes: the evaluator saves and merges
the bindings written inside it, found by binary search in an index of
write positions.

## Loops

`for`, `while` and `do-while` loops run abstractly when every iteration's
test is a known, pure value. Each iteration updates the state. The loop must
end within `budget.maxLoopIterations` iterations (1,024) and within the
source's share of `budget.maxUnrollSteps` (1,000,000 expression nodes for all
loops in a source). A fold inside the body is recorded under the merge of
every iteration's state, so it holds at every iteration. After the loop, the
exit state continues.

A loop that cannot be run is widened: every binding it writes becomes unknown
before and after the body. The report names the reason:

| Reason | Meaning |
| --- | --- |
| `loop-test` | A test was unknown or impure. |
| `jump` | The body contains `break`, `continue` or a labeled jump. |
| `unbounded` | No test, or a true test that the loop cannot change. |
| `budget` | The iteration or step bound was reached. |
| `iteration` | `for-in` and `for-of` are always widened. |
| `pass-disabled` | `passes.loops` is off. |

Nested functions are not analyzed while a loop runs abstractly. They are
analyzed once, in the recording pass.

## Partial tables

An object or array literal is a table even when some slots are unknown or
have effects. A read of a known own slot folds; the slot's initializer still
runs, because the literal stays. The read stays dynamic when:

- the slot's value is unknown (`table-slot`);
- a spread or an unknown computed key may have defined or overwritten the
  key (`table-open`). A spread also forgets every slot before it;
- the key is not an own key, so the read goes through the prototype chain
  (`prototype-dependent`). This includes array holes and every key of an
  object literal with `__proto__: x`. A library that patches
  `Object.prototype` or `Array.prototype` after import is never affected.

An object literal with a getter or setter is never a table (`accessor`).
`length` of an array table folds unless a spread makes it unknown. A
`const` table whose identity can be observed (passed, aliased, mutated,
enumerated or exported) is not followed (`binding-escaped`).

## Constants read by closures

A `const` read inside a closure folds when the closure cannot run before
the declaration is initialized. Let O be the outermost function between the
read and the declaring scope. The read folds when either:

- O is created after the declarator in source order and is not a hoisted
  function declaration of the same scope; or
- O is a hoisted function declaration of the same scope, and every statement
  of that scope before the declarator is inert. An inert statement cannot
  run code, call a function or throw. Inert statements include function
  declarations, imports, plain declarations with pure or function-like
  initializers, inert classes and pure expressions. In a module with
  imports, the second form never applies: an import cycle can call an
  exported function before this module's body runs.

A top-level `var` with an initializer in a classic script is not inert: the
global object can have a setter for it.

Module and class static initialization are covered by the same rules: a
static field or static block is a closure created where the class is
evaluated.

## Dead-branch removal (opt-in)

With `passes.branches` and `RewriteMode::Experimental`, an `if` statement
whose test is known and pure loses its dead branch. The kept branch replaces
the whole statement. When neither branch is kept, `;` replaces it. A
statement in a list gets a leading `;` so that it cannot join the previous
line. A branch stays, with its reason in `keep`, when:

| `keep` | Meaning |
| --- | --- |
| `pass-disabled` | `passes.branches` is off (the default). |
| `hoisting` | The dead branch declares a `var` or a function, which exists even when the branch never runs. |
| `function-declaration` | The kept branch is a bare function declaration or labeled statement, which a block would change. |
| `test-effects` | Evaluating the test has an effect. |
| `no-dead-branch` | There is nothing to remove. |
| `nested` | The statement lies inside another removed region or variant. |
| `position-layout` | `Layout::Preserve` cannot keep positions for it. |

Folds inside a removed branch are reported with `keep: "dead-code"`.
`?:` branches are reported but never removed.

## Guarded specialization (opt-in)

With `passes.specialize` and `RewriteMode::Experimental`, a function can get
a variant for its most frequent literal argument:

```js
function render(mode, v) {if(mode==="short"){<body analyzed with mode = "short">
return}<original body>}
```

The evidence is the literal arguments at direct call sites resolved to the
function's binding. The guard is `===`, so `0`, `-0` and `NaN` never
qualify. The parameter must be a followed local. Functions with fewer than
`budget.specializationMinCalls` such calls (2) are not reported. The variant
is kept only if it removes at least one fold or branch that the generic body
cannot. Every byte is counted: the guard as `guards`, the variant as
`duplicateFunctions`, and the closing `return` as `fallback`.

A candidate is discarded, with its reason, when:

| `reason` | Meaning |
| --- | --- |
| `size-budget` | Applying it would exceed `budget.maxSpecializationBytes`, which is 0 by default. |
| `budget` | More than `budget.maxSpecializations` (16) functions were tried. |
| `no-benefit` | The variant proves nothing the generic body does not. |
| `hoisting` | The body declares a function, which a block would change. |
| `already-specialized` | The body already starts with a guard, so a variant is never specialized again. |
| `overlap`, `nested` | Another edit covers part of the function. |
| `position-layout` | `Layout::Preserve` cannot keep positions for it. |

Arrow functions with expression bodies are never specialized.

## Layouts

`Layout::Compact`, the default, emits the shortest text. Offsets after an
edit move.

`Layout::Preserve` pads every edit with spaces and keeps every line break,
so every byte offset, line and column stays where it was. Existing source
maps and stack positions remain valid. An edit that cannot keep positions,
such as a specialization or non-ASCII text, is reported with
`keep: "position-layout"`. `rewrite` refuses to emit output whose length
changed.

## The report

Schema `oxreact.precalculate/2`, semantics version 2. The report contains:

- the options: `sourceType`, `layout`, `passes` and `budget`;
- the constant pool, with exact IEEE bits for numbers;
- the folds, with byte spans, line and column, kind, byte sizes and `keep`;
- known branches of `if` and `?:`, with `rewritable`, `keep` and
  `removedBytes`;
- per-binding verdicts and reasons for `const` declarations;
- loops, with `verdict` (`unrolled` or `widened`), `iterations` and
  `reason`;
- specializations, with the parameter, literal, call count, benefit,
  verdict and bytes;
- `flow`: bindings followed (`tracked`), rejections by reason, loops
  unrolled and widened, `unrollSteps`, and `limits`;
- dynamic causes with counts and the first 64 samples;
- `budgetExhausted`;
- the byte accounting described below;
- a digest of the report itself.

The report has no timings, paths or hash-map order. Equal input gives
byte-identical output. `aggregate` sums module reports for the build report.
It adds `removableBranches`, `specializations` and the `flow` counters.

The fields of schema 1 keep their names and meanings. A fold is still a
fold: folds found by the new analyses appear in `folds` like any other.

## Byte accounting

`bytes` lists:

- `source`;
- `foldedOriginal` and `foldedLiterals`;
- the rewritable subset of those two;
- `branchRemoved`, the bytes removed with dead branches;
- `guards`, `duplicateFunctions` and `fallback` for applied variants;
- `rewriteDelta`, which is exactly the length change a rewrite produces;
- `constantPool`, the serialized pool;
- `report`, the metadata size.

A rewrite never grows a source by more than `budget.maxGrowthBytes` (0 by
default) through folds. A fold whose literal is longer than its source, such
as `1/3`, is reported with `keep: "size-budget"`. Variants have their own
budget, `maxSpecializationBytes`, which counts each variant's guard,
duplicated body and fallback.

## Budgets and limits

All budgets are counted rather than timed, so a build is reproducible on any
machine.

**Budgets** bound the code that is analyzed at all. When one runs out, the
code past it stays dynamic and `budgetExhausted` names the budget. The CLI
rejects a module with any exhausted budget. The budgets cover:

- source bytes;
- expression and statement nesting depth (256);
- analyzed nodes per source;
- the number of folds;
- the UTF-16 length of a computed string (1024) outside loops.

**Limits** bound the precision of code that is still analyzed. They are
reported in `flow.limits`, not in `budgetExhausted`, because the affected
values simply stay unknown:

- `loop-iterations`: a loop ran past `maxLoopIterations` and was widened;
- `unroll-steps`: the source used up `maxUnrollSteps`;
- `specializations`: more than `maxSpecializations` candidates;
- `string`: a string built in a loop or kept in a local grew past
  `maxStringUnits`.

A partially evaluated expression is never frozen: each fold is a complete
evaluation.

## Rewrite mode (off)

`rewrite(source, options)` returns an error unless the caller sets
`options.rewrite = RewriteMode::Experimental`. The only caller is the CLI's
opt-in `--experimental-precalculation`. With default passes, it replaces
rewritable folds with literals and nothing else. The literals name no
binding: `(void 0)`, `(0/0)`, `(1/0)`, `(-0)`. Each replacement is separated
from adjacent identifier characters, and numbers are parenthesized before a
`.`. The output is parsed again, and nothing is emitted if it does not
parse.

A second rewrite changes nothing on the fixtures and real bundles. On other
code it can find more, because a fold can remove a closure's last read of a
binding, which the next pass can then follow. Each pass is proved on its own
input, and the random-program test checks twice-rewritten output too.

Folds that are reported but never rewritten:

- **`error-text`:** a callee, `new` target, tag, iterable or destructuring
  source. Engines quote that text in error messages (V8: `NUM is not a
  function`).
- **`statement-start`:** a fold that starts an expression statement and
  whose literal would start with `(`. After a line without a semicolon,
  that `(` would turn the previous line into a call.
- **Statement-level values:** a string there could become a directive.
- **Object shorthand values:** rewriting `{X}` to `{5}` is a syntax error.
- **`dead-code`:** the fold is inside a removed branch.

## API

```rust
pub fn analyze(source: &str) -> serde_json::Value;          // default Options
pub fn analyze_with(source: &str, options: &Options) -> Report;
pub fn rewrite(source: &str, options: &Options) -> Result<Rewritten, String>;
pub fn aggregate<'a>(reports: impl IntoIterator<Item = &'a Value>) -> Value;

pub struct Options { source_type, budget, rewrite, passes, layout }
pub struct Passes { locals, loops, captures, partial_tables, branches, specialize }
pub enum Layout { Compact, Preserve }
pub struct Rewritten { source, applied, edits: Vec<Edit>, report }
pub struct Edit { start, end, kind: "fold" | "branch" | "specialization", text }
```

`applied` counts rewritable folds, removed branches and applied variants.
`edits` are the disjoint byte-range replacements applied to the original,
in order.

## Evidence

Run `cargo test -p oxreact-compiler --lib precalculate` with
`CARGO_BUILD_JOBS=2`. It runs 37 tests in about 2 seconds, plus two ignored
tests. Clippy passes with `-D warnings`.

- **Expression differential.** `expressions.txt` lists 156 cases that must
  fold and 32 negative cases. Each folded result is compared by type and
  exact bits or UTF-16 units against `expected.json`, which was recorded
  from Node 26.13.1 (V8 14.6) by `eval-expressions.mjs --write`. The emitted
  literal is also read back to check that it round-trips. When `node` is on
  PATH, the test runs `eval-expressions.mjs --check` against the live
  engine. Each negative case must stay dynamic for its stated reason.
- **Program differential.** The 20 programs in `programs/` are rewritten.
  `run-program.mjs` runs the original and the rewrite in separate fresh
  `node:vm` contexts and compares every logged value (typed), every
  `fetch`, and the uncaught exception. Each program names text that must
  survive the rewrite (`// expect-kept:`). Besides the roadmap's negative
  cases (a login flag changed after launch, counting getters, prototype
  mutation, credential, locale and time reads, escapes, shadowing, the
  temporal dead zone, error text, ASI and `eval`), they cover:
  - `loops.js`: bounded loops, early exits, and loops past every bound;
  - `merged-branches.js`: agreeing and disagreeing paths, logical
    assignment, and conditional defaults;
  - `partial-tables.js`: unknown slots, spreads, holes and `__proto__`;
  - `module-init.js`: hoisted functions before and after constants, and
    class static blocks;
  - `specialization.js`: frequent literal arguments;
  - `nested-effects.js`: closures, `arguments`, `try`, `switch` and
    labels writing locals;
  - `unsupported.js`: getters, proxies, generators, `await`, `with`,
    BigInt, regular expressions, `this` and tagged templates.
- **Unit tests** (`partial_tests.rs`) pin each analysis: merged branches,
  reused names, script globals, conditional defaults, loop verdicts and
  reasons, loop invariants, partial tables, closure initialization in
  modules and scripts, branch removal and its reasons (including Preserve
  layout byte for byte), specialization output, its byte accounting, fixed
  point, size budget and evidence threshold.
- **Stress.** 24 nested loops stop exactly at the step limit. 4,000 loops
  share it. A 1,200-unit string loop hits the string limit. 3,000 nested
  blocks hit the depth budget. 40 specialization candidates stop at 16. In
  each case, `budgetExhausted` stays empty where only precision was lost.
- **Random programs.** `fuzz-programs.mjs` deterministically generates
  programs with reused names, closures, loops, `switch`, `try`, labels,
  destructuring, tables, Annex B functions, sloppy `arguments`, classes,
  generators and repeated literal calls. The test rewrites 120 of them, plus
  the fixtures, with default passes, with every pass, and with every pass in
  Preserve layout, and rewrites each output once more. It compares every
  original with its rewrite in `node:vm` (`run-batch.mjs`) and checks that
  every rewrite is deterministic. `OXREACT_PRECALC_FUZZ` and
  `OXREACT_PRECALC_FUZZ_SEED` scale it. Campaigns of 4,800 programs (seeds 1
  to 5 and 11 to 13), each in up to three modes, found no difference. With
  every pass, 600 programs gave about 16,000 folds, 1,100 removed branches,
  630 variants and 1,800 unrolled loops.
- **Verified bytecode.** The ignored
  `programs_behave_identically_on_verified_bytecode` packs each original and
  each rewrite with `oxreact build --runtime compact`. It checks that the
  pack carries verified QuickJS-ng bytecode for the program, then runs it
  headless in `oxreact-compact` and compares the traces
  (`compact-differential.mjs`). The 20 fixtures and 24 random programs, in
  default and every-pass modes, gave 88 of 88 equal pairs (3,898 events):

  ```sh
  OXREACT_CLI=target/dist/oxreact OXREACT_COMPACT=target/dist/oxreact-compact \
    cargo test -p oxreact-compiler --lib precalculate -- --ignored verified_bytecode
  ```

- **Real builds.** With `OXREACT_PRECALC_EVIDENCE=<file>`, `real_builds`
  analyzed the 23 local Vite bundles under `apps/*/dist` (9.6 MB in total).
  Every bundle parsed and gave identical reports on repeated analysis, and
  every rewrite reached a fixed point. Results with default options:

  | Measure | Semantics 1 | Semantics 2 |
  | --- | --- | --- |
  | Folds | 286 | 3,982 |
  | Rewritable folds | 61 | 853 |
  | Distinct constants | 174 | 562 |
  | Net rewrite size change | −124 bytes | −1,367 bytes |
  | Locals followed | none | 88,905 |
  | Loops unrolled / widened | none | 60 / 9,138 |
  | Workbench (4.7 MB), debug build | 550 ms | 1,004 ms |

  Workbench still hits the computed-string budget once, outside any loop.
  Most of the 3,982 folds are kept because their literal is longer than the
  source (`size-budget`).

## Limitations

- **Little to gain on minified bundles.** The minifier has already folded
  closed expressions and inlined most constants. Folding becomes worthwhile
  when the pass runs before minification. No benefit on bundled apps has been
  shown, and the CLI keeps rewriting behind its experimental flag.
- **Specialization has no measured benefit.** Its byte budget defaults to 0,
  so every variant is discarded unless a caller sets a budget. Variants are
  emitted only in `Layout::Compact`. They do not use profile data. The
  evidence is literal arguments in the source.
- **Rewriting changes source text.** Rewriting changes
  `Function.prototype.toString` for every function that contains a rewrite.
  In `Layout::Compact` it shifts columns, so stack traces no longer match the
  existing source maps, and no source map is regenerated. `Layout::Preserve`
  keeps positions, but not text.
- **No interprocedural analysis.** Calls, closures that write locals,
  generators and `await` make the values they can touch unknown. Values do
  not flow through parameters into callees, except into a specialized
  variant behind its guard.
- **Script globals are never followed.** Another script, an inline handler or
  a property set on `window` can change them.
- **Many forms are never folded:**
  - BigInt, Symbol, regular expressions, and strings with lone surrogates;
  - every method call, including `Math.*` and `String.prototype.*`. Globals
    and prototypes are mutable at runtime;
  - `**` results that are not exactly representable integers. libm and
    fdlibm may round them differently, and QuickJS-ng uses libm;
  - number parsing of radix strings beyond 128 bits.
- **Scope analysis is local to the crate.** The resolver is built on the oxc
  AST walk, because `oxc_semantic` is not a dependency. Anything it cannot
  resolve with certainty is poisoned rather than guessed.
- **No semantic early-error check.** oxc's parser leaves some early errors to
  semantic analysis, for example `with` in a module. An engine rejects such a
  source before it runs, so no fold in it can execute.
- **Report size.** On Workbench, the full per-source report is 2.8 MB: 2.1 MB
  of `const` verdicts (as in semantics 1) and 0.4 MB of loop verdicts. The
  build report keeps only counts and 64 fold samples per module.
- **Oracle and target engines differ.** The recorded oracle is V8 through
  Node. The values folded are defined by the specification and do not
  depend on the engine. Programs are compared in both Node and verified
  QuickJS-ng bytecode, but the expression corpus is checked only in Node.

## Verified module comparison

Run `timeout 420s cargo test --locked -p oxreact-compact --test precalculation -- --nocapture`
to compare original source, verified original bytecode and verified rewritten
bytecode in fresh compact documents. The integration test uses seven programs
with two initial login states each. It checks observable logs, exceptions
caught by the app, and deterministic rewriting. It prints total pack bytes
for both bytecode builds, including the source and manifest. These small
module checks do not establish a benefit on bundled apps or enable the pass
in the CLI.
