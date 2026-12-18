<!-- SPDX-License-Identifier: MIT -->
# Oxreact compiler planner

This experimental host library reads the final web directory. It does not invoke
a bundler, execute application code, fetch URLs, or change files. The CLI calls
`oxreact_compiler::analyze(web_dir, entry_html, strict)`. An entry is a path
relative to the web directory, such as `index.html` or `/nested/index.html`.

## Reading a plan

* `files` and `sizes.sections` describe the input directory, including loose
  assets and source maps. Each file counts once. Inline code already counts in
  the HTML. Pack filtering, compression, binary size and pack artifacts belong
  to the packer. All content digests and cache keys use SHA-256.
* `edges` follow document order within HTML and source order within each
  script. The work queue discovers dependencies breadth first. This order
  describes analysis only. The runtime still owns module evaluation, cycles,
  lazy execution, script scheduling and separate worker realms.
* `modules` lists reached JS inputs. A worker string is relative to its
  environment. A worker using `new URL(path, import.meta.url)` is relative to
  the importing module. The planner explores every function and both arms of
  conditionals, including dormant routes and finite registries of import
  thunks. It never treats a file without a discovered edge as removable.
* Locations refer to the final build, with one-based lines and UTF-8 byte
  columns and a zero-based byte offset. HTML tag locations use html5ever's
  line information and are approximate for malformed or multiline tags.
  URL queries and fragments contribute to module identity via a digest.
* `precalculation.totals` summarizes the report-only M5 pass. The module
  summaries keep counts and up to 64 sample folds and dynamic locations per
  source. They omit raw literals and binding names. Fold candidates do not
  change the graph or the original JavaScript.
* The plan is reproducible across directory roots. Exclude `timingsUs`
  from normalized comparisons. The CLI adds its own measurements and actual
  packaged runtime information separately.

## Conservative decisions

Strict analysis fails at the first identified unresolved executable input,
including unknown imports, arbitrary workers, external scripts, dynamic
script creation and possible code generation. The diagnostic carries a
location and a path from the entry document. Compatibility analysis keeps
the original code and records each fallback. A syntactic scan can reject
shadowed identifiers and cannot prove arbitrary aliasing, computed calls,
prototype mutation or host-supplied scripts safe. Import maps and srcdoc
remain unresolved. A clean report is insufficient to enable strict packaging.
The backend still requires independent parser-exclusion evidence.

The `capabilities` array is a fixed point over desktop, public native,
platform and observed API roots. Each entry has a witness or dependency
in `reasons`. JavaScript keeps the entire modeled web platform until
alias and host callback proofs are available. No feature pruning or code
rewrites are enabled.

`analyze_with_catalog` accepts a target identity and an independently
audited list of `runtime::Variant` records. The caller must bind each
record to the measured binary and its advertised capabilities. Call
`Variant::verify_image` with the selected bytes and advertised descriptor
immediately before use. The planner
requires exact build identity, an attested V8-free binary and a superset
of the closure. It chooses the smallest by bytes, preferring the wider
variant on ties. The ordinary CLI API supplies no audited catalog and
leaves `runtime.selected` null. No binary size saving is implied.

## Tests

From the workspace root with the pinned Rust toolchain, run

```sh
CARGO_BUILD_JOBS=2 timeout 240s cargo test --locked -p oxreact-compiler
CARGO_BUILD_JOBS=2 timeout 240s cargo test --locked -p oxreact-compiler vite_builds -- --ignored --nocapture
```

The second test reads existing builds of counter, virtual-list, shadcn,
todomvc and workbench under `apps/*/dist`.
The additional ignored test `excalidraw_build` reads the upstream production
build at `vendor/excalidraw/excalidraw-app/build`.
