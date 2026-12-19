# Precalculation (experimental, M5)

*Status: report-only. Rewriting exists behind an explicit experimental switch
and is off everywhere by default. The structural rewrites (dead-branch and
dead-operand removal, guarded specialization) and the two interprocedural
analyses (closed calls, write-once bindings) are off even then unless a
caller turns them on. Nothing here is part of a shipped build.*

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
`closedCalls` and `writeOnce` also only find more folds, but stay off by
default until their benefit is shown on shipped builds. `Passes::minimal()`
is the semantics-1 analysis: closed expressions and `const` reads in the
same function.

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

## Write-once bindings (opt-in)

With `passes.writeOnce`, a `let` or `var` is read like a `const` when:

- it has an initializer and is declared directly in a statement list: a
  program, block, function body or static block, not a loop head or a
  `switch` case;
- it is declared exactly once, and nothing assigns it after its declarator;
- it is not poisoned and the source has no dynamic scope;
- it is not a top-level binding of a classic script, which other scripts
  and the global object share. In a module, an importer cannot assign an
  export.

Every rule for `const` then applies, including the one for closures: a read
folds only after the declarator in its own function, or in a closure that
cannot run before the declarator. A `var` read outside the block that
declares it never folds, because that block may not have run. Before its
declarator, a `var` holds `undefined` where a `const` would throw, so the
same ordering rules cover both. A declarator that runs again, in a loop,
sets the value each time, and the value is kept only when it is the same
under every iteration's state.

## Closed calls (opt-in)

With `passes.closedCalls`, values flow into functions through their
parameters when every call of the function is visible. A function is
*closed* when it is bound by a function declaration or by a `const`, `let`
or `var` initialized with a function or arrow expression, and:

| Not closed | Reason |
| --- | --- |
| The function is sloppy code. A sloppy function can be reached through `arguments.callee`, and a function it calls can read it through `caller`. ECMA-262 forbids `caller` from returning a strict function (§17.1, forbidden extensions), and V8's `CallSite.getFunction()` returns `undefined` for strict frames. QuickJS-ng does not; see the limitations. | `sloppy` |
| The binding is a top-level binding of a classic script, a property of the global object. | `global-binding` |
| The source uses `with` or direct `eval`. | `dynamic-scope` |
| The declaration is exported. | `exported` |
| Any reference to the binding is not the callee of a plain call `f(...)`. This covers `new f`, `` f`...` ``, `f.call`, `(0, f)()`, `typeof f`, `{ f }`, `export { f }` and passing `f` as a value. | `escapes` |
| A named function expression refers to its own name. | `self-reference` |
| Nothing calls it. | `no-calls` |
| A call was never analyzed, because a budget ran out first. | `unvisited-call` |

Strict code is a module, a class body, or a script or function with a
`"use strict"` directive, and everything nested in it.

The evaluator records the abstract value of every argument at every call of
a closed function. A call is recorded when the main pass evaluates it, never
while a loop is unrolled or a guarded variant is analyzed. A loop body's
main pass runs under the merge of every iteration's state, so a known
argument there holds on every iteration. A call in code that never runs
still counts. A parameter gets a *seed* when every call passes a known
value and all those values are the same under SameValue, so `0` and `-0`
differ and every `NaN` is the same. An omitted argument is `undefined`, and
a spread makes its position and every later one unknown. Arguments are
still evaluated at the call, in order, with their effects. A known value has
no effects.

A seed is the parameter's value when the body starts. It applies only to a
parameter the analysis follows as a local: a plain identifier that no
closure writes, in a function that does not use `arguments`. It is set when
the parameter is reached in the parameter list, so a default that reads a
later parameter still meets its temporal dead zone. A parameter with a
default, a pattern or a rest element gets no seed.

Seeds feed the next round: a value proven in `a` can make the arguments of
`a`'s calls to `b` known. Analysis repeats until the seeds stop changing,
for at most `budget.maxCallRounds` rounds (3). Each round is sound on its
own: round 1 assumes nothing, and round *n* assumes only the seeds round
*n* − 1 proved. If the limit is reached, the last round's seeds and folds
are used and `call-rounds` is added to `flow.limits`.

A closed function whose calls agree is a guarded specialization with the
guard proven rather than tested, so it needs neither a guard nor a second
copy of the body. Guarded specialization skips any parameter that already
has a seed.

## Dead-branch removal (opt-in)

With `passes.branches` and `RewriteMode::Experimental`, an `if` statement
whose test is known and pure loses its dead branch. The kept branch replaces
the whole statement, so `if (true) S` becomes `S`. When neither branch is
kept, `;` replaces it. A statement in a list gets a leading `;` so that it
cannot join the previous line. A removal inside the kept part of another
removal still applies. A branch stays, with its reason in `keep`, when:

| `keep` | Meaning |
| --- | --- |
| `pass-disabled` | `passes.branches` is off (the default). |
| `hoisting` | The dead branch declares a `var` or a function, which exists even when the branch never runs. |
| `function-declaration` | The kept branch is a bare function declaration or labeled statement, which a block would change. |
| `test-effects` | Evaluating the test has an effect. |
| `nested` | The statement overlaps text another removal or variant replaces. |
| `position-layout` | `Layout::Preserve` cannot keep positions for it. |

Folds inside a removed branch are reported with `keep: "dead-code"`.

**Dead operands.** In a `?:` whose test is known but whose result is not,
the arm that never runs becomes `0`. The test stays, with its effects,
because the result still depends on the other arm. A space is added where
`0` would join an identifier or a following `.`. These removals use the
same reasons, plus:

| `keep` | Meaning |
| --- | --- |
| `no-saving` | The dead arm is one byte, so `0` saves nothing. |
| `error-text` | The conditional is a callee, `new` target, tag, iterable or destructuring source, whose text engines quote in error messages. |

A conditional whose whole value is known is folded instead.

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

**Variants do not pay for themselves.** A variant keeps the generic body, so
it always adds its guard, its duplicate and its fallback. It saves only the
folds it proves. With no byte limit, guarded specialization applied 760
variants in the 23 app bundles, proving 1,420 folds and branches that the
generic bodies cannot. The rewrite grew the bundles by 313,929 bytes,
where default passes alone shrink them by 1,367. In the Excalidraw build,
124 variants proved 278 and grew the build by 34,262 bytes instead of
shrinking it by 2,886. That is 134 to 222 bytes per proven fold, and no
variant can break even on size. The 0-byte default budget is the right
setting. Where every call agrees, closed calls give the same folds with no
guard.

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

Schema `oxreact.precalculate/3`, semantics version 3. The report contains:

- the options: `sourceType`, `layout`, `passes` and `budget`;
- the constant pool, with exact IEEE bits for numbers;
- the folds, with byte spans, line and column, kind, byte sizes and `keep`;
- known branches of `if` and `?:`, with `rewritable`, `keep` and
  `removedBytes`;
- per-binding verdicts and reasons for `const` declarations, and with
  `writeOnce` for write-once `let` and `var`;
- loops, with `verdict` (`unrolled` or `widened`), `iterations` and
  `reason`;
- specializations, with the parameter, literal, call count, benefit,
  verdict and bytes;
- `parameters`: every seed of a closed call, with the function, the
  parameter and its index, the literal and the number of calls;
- `flow`: bindings followed (`tracked`), rejections by reason, loops
  unrolled and widened, `unrollSteps`, `closedFunctions`, `openFunctions`
  by reason, `callRounds`, and `limits`;
- dynamic causes with counts and the first 64 samples;
- `budgetExhausted`;
- the byte accounting described below;
- a digest of the report itself.

The report has no timings, paths or hash-map order. Equal input gives
byte-identical output. `aggregate` sums module reports for the build report.
It adds `removableBranches`, `specializations` and the `flow` counters
`tracked`, `loopsUnrolled` and `loopsWidened`. It does not yet sum
`parameters` or the closed-function counts.

The fields of schemas 1 and 2 keep their names and meanings. A fold is
still a fold: folds found by the new analyses appear in `folds` like any
other. A branch's `kind` is `if` or `conditional`.

## Byte accounting

`bytes` lists:

- `source`;
- `foldedOriginal` and `foldedLiterals`;
- the rewritable subset of those two;
- `branchRemoved`, the bytes removed with dead branches and dead operands;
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
- `call-rounds`: closed-call seeds were still changing after
  `maxCallRounds` rounds;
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
pub struct Passes {
    locals, loops, captures, partial_tables,   // on by default
    branches, specialize, closed_calls, write_once, // off by default
}
pub enum Layout { Compact, Preserve }
pub struct Rewritten { source, applied, edits: Vec<Edit>, report }
pub struct Edit { start, end, kind: "fold" | "branch" | "specialization", text }
```

`applied` counts rewritable folds, removed branches and applied variants.
`edits` are the disjoint byte-range replacements applied to the original,
in order.

## Evidence

Run `cargo test -p oxreact-compiler --lib precalculate` with
`CARGO_BUILD_JOBS=2`. It runs 47 tests in about 4 seconds, plus three
ignored tests. Clippy passes with `-D warnings`.

- **Expression differential.** `expressions.txt` lists 156 cases that must
  fold and 32 negative cases. Each folded result is compared by type and
  exact bits or UTF-16 units against `expected.json`, which was recorded
  from Node 26.13.1 (V8 14.6) by `eval-expressions.mjs --write`. The emitted
  literal is also read back to check that it round-trips. When `node` is on
  PATH, the test runs `eval-expressions.mjs --check` against the live
  engine. Each negative case must stay dynamic for its stated reason.
- **Program differential.** The 23 programs in `programs/` are rewritten.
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
    BigInt, regular expressions, `this` and tagged templates;
  - `closed-calls.js`: strict functions whose calls agree, including
    arguments with effects, `-0`, `NaN`, omitted and `void 0` arguments,
    a parameter default in its TDZ, a counting getter, seeds over two
    rounds, and functions that escape through `map` or `.length`;
  - `write-once.js`: closures and hoisted functions that run before the
    declarator, per-iteration `let`, a `var` in a block that never ran,
    an assigned binding and a repeated `var`;
  - `dead-operands.js`: dead arms with effects, nested conditionals, a
    test with effects, `if (true)`, and a conditional callee whose `this`
    must not change.
- **Unit tests** (`partial_tests.rs`) pin each analysis: merged branches,
  reused names, script globals, conditional defaults, loop verdicts and
  reasons, loop invariants, partial tables, closure initialization in
  modules and scripts, branch removal and its reasons (including Preserve
  layout byte for byte), specialization output, its byte accounting, fixed
  point, size budget and evidence threshold.
- **Closed calls, write-once and dead operands** (`closed_tests.rs`). Each
  family is tested positively and against the cases it must refuse. For
  closed calls, every `openFunctions` reason has a case, including a call
  the depth budget never reached. Other cases cover arguments that differ
  under SameValue, spreads, `arguments`, defaults, patterns, closures that
  write a parameter, recursion, loop counters, calls seen only inside a
  guarded variant, calls in dead code, the TDZ of a later parameter, the
  round limit and the report fields. For write-once, every disqualifying
  write, redeclaration, early read and scope is tested. For dead operands,
  the tests check output byte for byte in both layouts, the `no-saving`
  and `error-text` reasons, and that a test with effects is kept.
- **Size break-even.** With `maxGrowthBytes` 0 and no guarded variants,
  every edit is no longer than the text it replaces, and `rewriteDelta`
  equals the length change on every fixture and every real module. A
  guarded variant is applied at a byte budget equal to its cost and
  refused at one byte less. A closed function whose calls agree gets its
  folds with no guard and no variant.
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
  to 5 and 11 to 13), each in up to three modes, found no difference.
  Half of the generated programs are strict. Calls may omit arguments, pass
  a spread, go through `.call` or `typeof`, or pass an argument with a
  counted effect, and every program logs the effect count at the end.
  Campaigns with seeds 21 to 24, 600 programs each, also found no
  difference with the new passes. With every pass, seed 24 (623 programs
  with the fixtures) gave 17,070 folds, 4,102 removed branches and dead
  operands, 698 variants, 1,847 unrolled loops and 141 proven parameters.
- **Verified bytecode.** The ignored
  `programs_behave_identically_on_verified_bytecode` packs each original and
  each rewrite with `oxreact build --runtime compact`. It checks that the
  pack carries verified QuickJS-ng bytecode for the program, then runs it
  headless in `oxreact-compact` and compares the traces
  (`compact-differential.mjs`). The 23 fixtures and 24 random programs, in
  default and every-pass modes (every pass now includes closed calls and
  write-once), gave 94 of 94 equal pairs (4,734 events):

  ```sh
  OXREACT_COMPACT_BIN=target/aot/final2/stdio OXREACT_CLI=target/dist/oxreact \
  OXREACT_COMPACT=target/aot/final2/stdio \
    cargo test -p oxreact-compiler --lib precalculate -- --ignored verified_bytecode
  ```

  None of these programs reads `Error.prepareStackTrace` call sites, so
  this differential cannot catch the QuickJS-ng gap that closed calls
  depend on (see the limitations).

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

- **Families on real modules.** The ignored
  `real_modules_rewrite_soundly_and_measure_each_family` rewrites every
  module of the 23 app bundles (9,607,174 bytes) and of the 67-module
  Excalidraw build (6,871,118 bytes) once per family. Every rewrite must
  parse, and `rewriteDelta` must equal the length change. Every rewrite
  except guarded variants must not grow the source. The proven rewrite must
  be identical when repeated. Source bytes saved, with the debug-build
  analysis time:

  | Family | Apps | Excalidraw |
  | --- | --- | --- |
  | Default passes | 1,367 (2.3 s) | 2,886 (1.3 s) |
  | + `branches` (`if` and dead operands) | 1,374 | 2,988 |
  | + `writeOnce` | 1,527 | 3,951 |
  | + `closedCalls` | 2,108 | 2,986 |
  | All three (*proven*) | 2,415 (3.7 s) | 4,167 (1.9 s) |
  | Guarded variants, unlimited budget | −313,929 | −34,262 |

  In the apps, 12,267 functions are closed and 3,344 escape. Closed calls
  proved 298 parameters there and 174 in Excalidraw. The round limit was
  reached in two modules. `Layout::Preserve` applies the same 1,087 and
  2,331 edits with no change in length.

## Limitations

- **Little to gain on minified bundles.** The minifier has already folded
  closed expressions and inlined most constants. Measured on verified
  bytecode, every proven family together saves 0.11% of Excalidraw and
  about 0.02% of a small app (see the real module evaluation). Folding
  becomes worthwhile when the pass runs before minification. The CLI keeps
  rewriting behind its experimental flag, with default passes only.
- **Guarded specialization costs more than it proves.** Measured on every
  real module, a variant costs 134 to 222 bytes per fold it proves. Its
  byte budget defaults to 0, so every variant is discarded unless a caller
  sets a budget. Variants are emitted only in `Layout::Compact`. They do
  not use profile data, and their run time was not measured. The evidence
  is literal arguments in the source.
- **The largest remaining opportunity is inlining.** Excalidraw has 4,369
  closed functions. 1,862 of them are called exactly once (684 KB of code),
  and 502 of those are a single `return` (249 KB). Inlining them needs
  proofs this analysis does not make yet: name hygiene, the order of
  argument effects, and the closures they capture.
- **Rewriting changes source text.** Rewriting changes
  `Function.prototype.toString` for every function that contains a rewrite.
  In `Layout::Compact` it shifts columns, so stack traces no longer match the
  existing source maps, and no source map is regenerated. `Layout::Preserve`
  keeps positions, but not text.
- **Little interprocedural analysis.** Calls, closures that write locals,
  generators and `await` make the values they can touch unknown. Values
  flow into callees only through the parameters of closed functions (with
  `closedCalls`) or into a specialized variant behind its guard. Return
  values never flow back to callers, and functions are never inlined.
- **Closed calls need V8's stack-trace rule.** The proof that nothing but
  the visible calls can call a strict function relies on the engine never
  giving script a strict function object. V8 keeps that rule:
  `CallSite.getFunction()` returns `undefined` for strict frames and the
  frames below them. QuickJS-ng 0.18, the compact runtime's engine, returns
  the function. A callee can then set `Error.prepareStackTrace`, read
  `new Error().stack[1].getFunction()` and call the closed function with
  other arguments, so a folded body gives a wrong result. Until the
  compact runtime matches V8, `closedCalls` is sound only for V8 builds.
  Its byte savings on compact bytecode below are a measurement, not a
  shippable result. `writeOnce` and dead operands do not depend on this
  rule.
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

## Real module evaluation

`real_modules_rewrite_soundly_and_measure_each_family` also writes each
app as three dists: the original, the default rewrite and the *proven*
rewrite (closed calls, write-once and dead branches and operands), the last
in both layouts. With `OXREACT_PRECALC_OUT`, `real-modules.mjs` packs every
dist with `oxreact build --runtime compact` into verified QuickJS-ng
bytecode and runs it headless through the same trace: a body snapshot, a
click on each of the first eight buttons, links and checkboxes, and typing
into the first text field, with a snapshot after each step. Random 21-character
element IDs are renamed before comparing. The original and each variant run
three times. A variant run matches when some run of the original gave
exactly the same results. An unmatched run makes the original run again, up
to eight more times per app, so that the app's own timing races are not
counted as divergences.

```sh
OXREACT_COMPACT_BIN=target/aot/final2/stdio OXREACT_COMPACT=target/aot/final2/stdio \
OXREACT_PRECALC_OUT=target/aot/gates/optimize/real \
OXREACT_PRECALC_EVIDENCE=target/aot/gates/optimize/real-modules.json \
  cargo test -p oxreact-compiler --lib precalculate -- --ignored real_modules
```

The runtime must include developer tools (`--developer-hooks`).

Results on 21 built apps, including Excalidraw and Workbench. Byte
changes are in verified bytecode (`.qbc`) and in the whole pack:

| Variant | Runs matched | Bytecode | Pack |
| --- | --- | --- | --- |
| Default passes | 63 of 63 | −21,892 | −26,136 |
| Proven | 63 of 63 | −29,358 | −35,912 |
| Proven, `Layout::Preserve` | 63 of 63 | −20,368 | −20,368 |

| App | Original bytecode | Default | Proven |
| --- | --- | --- | --- |
| Excalidraw | 17,371,062 | −14,749 | −18,647 |
| Workbench | 13,876,936 | −6,600 | −7,720 |
| lib-katex | 1,073,596 | −243 | −400 |
| shadcn | 936,273 | −95 | −223 |
| 17 other apps | 0.58 to 0.94 MB each | 0 to −159 | −119 to −278 |

Excalidraw's element IDs are random, and with them renamed its runs show
two behaviors (a lock icon's state). Workbench shows two behaviors from
its editor's tokenizer timing; two extra original runs found the second.
lib-swr has a rare loading race of its own: in a separate 8-run check,
one original run showed it and no proven run did. Every variant run
matched a run of the original.

The savings are real but small: the proven rewrite removes 0.11% of
Excalidraw's bytecode and about 0.02% of a small app's. In the small apps,
most of the proven gain over default comes from closed calls in the bundled
React runtime, which the compact runtime cannot use yet (see the
limitations). In Excalidraw, most of it comes from write-once bindings.
