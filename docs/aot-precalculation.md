# Precalculation (experimental, M5)

*Status: report-only. Rewriting exists behind an explicit experimental switch
and is off everywhere by default. Nothing here is part of a shipped build.*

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

Each expression is analyzed once, bottom-up. It resolves to one of three
results:

- **Known value.** Evaluating the expression always produces the same
  primitive (`undefined`, `null`, boolean, number or string). It never throws
  and has no observable effect. Only maximal known expressions are reported
  as folds.
- **Table.** A fresh object or array literal, or a `const` alias of one, whose
  own properties are all known primitives and whose identity is never
  observable. Reads of its own properties fold. The literal stays in the
  output.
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
- `const` bindings, when every condition below holds.

These operations follow ECMA-262 exactly in `precalculate/value.rs`:
`Number::toString`, `StringToNumber` (including radix prefixes and the full
whitespace set), `ToInt32`/`ToUint32`, abstract equality, and UTF-16
code-unit string comparison.

### When a `const` binding folds

A reference to `const X = init` folds only if all of these hold:

1. `X` is declared exactly once anywhere in the source, by any declaration
   kind, and is never assigned. This rules out shadowing without needing
   full scope analysis.
2. The source contains no `with` and no direct `eval`. Either one makes every
   name dynamic.
3. The reference comes after the declarator, inside the same statement list,
   and in the same function, class or static block. A hoisted function can
   run before the declaration and see the temporal dead zone. A `switch` case
   shares one scope across clauses. A `const` in a `for` head is never folded.
4. For a table, every reference to `X` reads a property, and that read is
   consumed only as a value. A call receiver (`X.f()`, `(X.f)()`, a tag), an
   assignment, `delete`, an update, a destructuring or `for-in` target, a
   spread, `typeof X`, passing `X` to anything, or exporting `X` all count
   as escapes.

Reads of keys a table does not own go through the prototype chain. They stay
dynamic, so a library that patches `Object.prototype` or `Array.prototype`
after import is never affected.

### The report

Schema `oxreact.precalculate/1`, semantics version 1. The report contains:

- the constant pool, with exact IEEE bits for numbers;
- the folds, with byte spans, line and column, kind and byte sizes;
- known branches of `if` and `?:`, reported but never removed;
- per-binding verdicts and reasons;
- dynamic causes with counts and the first 64 samples;
- the budgets and which of them were exhausted;
- the byte accounting described below;
- a digest of the report itself.

The report has no timings, paths or hash-map order. Equal input gives
byte-identical output. `aggregate` sums module reports for the build report.

## Byte accounting

`bytes` lists:

- `source`;
- `foldedOriginal` and `foldedLiterals`;
- the rewritable subset of those two;
- `rewriteDelta`, which is exactly the length change a rewrite produces;
- `constantPool`, the serialized pool;
- `report`, the metadata size.

`guards`, `duplicateFunctions` and `fallback` are always present and are
zero: this pass emits no speculative variants. A rewrite never grows a source
past `budget.maxGrowthBytes`, which defaults to 0. A fold whose literal is
longer than its source, such as `1/3`, is reported with `keep: "size-budget"`.

## Budgets

All budgets are counted rather than timed, so a build is reproducible on any
machine. The limits cover:

- source bytes;
- expression nesting depth (256);
- analyzed nodes per source;
- UTF-16 length of a computed string (1024);
- the number of folds;
- growth bytes.

On exhaustion, the original code stays, the cause says why (`budget-depth`,
`budget-string`), and `budgetExhausted` names the budget. A partially
evaluated expression is never frozen: each fold is a complete evaluation.

## Rewrite mode (off)

`rewrite(source, options)` returns an error unless the caller sets
`options.rewrite = RewriteMode::Experimental`. No caller in the repository
sets it. When it runs, it replaces only rewritable folds with literals. The
literals name no binding: `(void 0)`, `(0/0)`, `(1/0)`, `(-0)`. Each
replacement is separated from adjacent identifier characters, and numbers
are parenthesized before a `.`. The output is parsed again, and nothing is
emitted if it does not parse. A second rewrite of its output changes nothing.

Folds that are reported but never rewritten:

- **`error-text`:** a callee, `new` target, tag, iterable or destructuring
  source. Engines quote that text in error messages (V8: `NUM is not a
  function`).
- **`statement-start`:** a fold that starts an expression statement and
  whose literal would start with `(`. After a line without a semicolon,
  that `(` would turn the previous line into a call.
- **Statement-level values:** a string there could become a directive.
- **Object shorthand values:** rewriting `{X}` to `{5}` is a syntax error.

## Evidence

Run `cargo test -p oxreact-compiler --lib precalculate` with
`CARGO_BUILD_JOBS=2`. It runs 25 tests, plus the ignored `real_builds`.
Clippy passes with `-D warnings`.

- **Expression differential.** `expressions.txt` lists 156 cases that must
  fold and 32 negative cases. Each folded result is compared by type and
  exact bits or UTF-16 units against `expected.json`, which was recorded
  from Node 26.13.1 (V8 14.6) by `eval-expressions.mjs --write`. The emitted
  literal is also read back to check that it round-trips. When `node` is on
  PATH, the test runs `eval-expressions.mjs --check` against the live
  engine. Each negative case must stay dynamic for its stated reason.
- **Program differential.** The 13 programs in `programs/` are rewritten.
  `run-program.mjs` runs the original and the rewrite in separate fresh
  `node:vm` contexts and compares every logged value (typed), every
  `fetch`, and the uncaught exception. The programs cover the roadmap's
  required negative cases:
  - a login flag changed after launch;
  - a getter that counts and throws;
  - prototype mutation after import;
  - credential, fetch, locale, time and device reads;
  - aliased, passed, mutated, enumerated and exported objects;
  - shadowed `undefined` and `NaN`;
  - the temporal dead zone and `switch` scope;
  - error-message text;
  - ASI hazards;
  - direct `eval`;
  - budget exhaustion.

  Each program names text that must survive the rewrite (`// expect-kept:`).
- **Determinism.** Each fixture is analyzed twice and must produce identical
  bytes. The report digest and size are recomputed and checked.
- **Real builds.** With `OXREACT_PRECALC_EVIDENCE=<file>`, `real_builds`
  analyzed the 23 local Vite bundles under `apps/*/dist` (9.6 MB in total).
  Every bundle parsed and gave identical reports on repeated analysis, and
  every rewrite reached a fixed point. Results:

  | Measure | Result |
  | --- | --- |
  | Folds | 286 |
  | Rewritable folds | 61 |
  | Distinct constants | 174 |
  | Already-literal minifier idioms | 242,498 |
  | Net rewrite size change | −124 bytes |
  | Largest file (Workbench, 4.7 MB) | 550 ms in a debug build; one computed-string budget hit |

  Of the dynamic causes, 162,499 were calls, 83,384 environment reads and
  547,136 reads, which are mostly bindings that are not `const` and
  properties.

## Limitations

- **Little to gain on minified bundles.** The minifier has already folded
  closed expressions, so the remaining value is in reporting what stays
  dynamic, and why. Folding becomes worthwhile when the pass runs before
  minification, or when bindings and tables cross functions. That would
  need guards or interprocedural proofs, which are not implemented.
- **Cross-function constants stay dynamic.** A `const` read inside a closure
  is not folded (`binding-capture`), even though most such closures run
  after initialization. Proving that needs call-graph reasoning.
- **Many forms are never folded:**
  - BigInt, Symbol, regular expressions, and strings with lone surrogates;
  - every method call, including `Math.*` and `String.prototype.*`. Globals
    and prototypes are mutable at runtime;
  - `**` results that are not exactly representable integers. libm and
    fdlibm may round them differently, and QuickJS-ng uses libm;
  - number parsing of radix strings beyond 128 bits.
- **No partial evaluation yet.** There is no loop unrolling, function
  inlining, safe module-initialization snapshots or guarded specialization.
  Known branches are reported, but the code is not removed.
- **Rewriting changes source text.** Rewriting changes
  `Function.prototype.toString` for every function that contains a rewrite.
  It shifts columns, so stack traces no longer match the existing source
  maps, and no source map is regenerated. These are further reasons the
  rewrite stays off.
- **No semantic early-error check.** oxc's parser leaves some early errors to
  semantic analysis, for example `with` in a module. An engine rejects such a
  source before it runs, so no fold in it can execute.
- **Oracle and target engines differ.** The recorded oracle is V8 through
  Node. The values folded are defined by the specification and do not
  depend on the engine. The expression corpus has not yet been checked
  against QuickJS-ng itself.

## Verified module comparison

Run `timeout 420s cargo test --locked -p oxreact-compact --test precalculation -- --nocapture`
to compare original source, verified original bytecode and verified rewritten
bytecode in fresh compact documents. The integration test uses seven programs
with two initial login states each. It checks observable logs, exceptions
caught by the app, and deterministic rewriting. It prints total pack bytes
for both bytecode builds, including the source and manifest. These small
module checks do not establish a benefit on bundled apps or enable the pass
in the CLI.
