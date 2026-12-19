<!-- SPDX-License-Identifier: MIT -->
# Oxreact compiler planner

This experimental host library reads the final web directory. It does not invoke
a bundler, execute application code, fetch URLs, or change files. Call
`oxreact_compiler::analyze(web_dir, entry_html, strict)` for a standalone
web build. An entry is relative to the web directory, such as `index.html`
or `/nested/index.html`. CLI preparation calls `analyze_with_inputs` with
the same arguments followed by `&PlanInputs` and an optional catalog.

## Reading a plan

* `files` and `sizes.sections` describe the input directory, including loose
  assets and source maps. Each file counts once. Inline code already counts in
  the HTML. Pack filtering, compression, binary size and pack artifacts belong
  to the packer. All content digests and cache keys use SHA-256.
* `inputSha256` covers the web inventory. The plan's `cacheKey` also binds
  the entry, strict flag, compiler, feature closure, runtime choice and
  `packInputs`. These include the path, size and digest of the packer's
  combined classic prelude, ordered public native names, developer hooks
  and additional required features. Prelude bytes are outside `webBytes`.
* `edges` follow document order within HTML and source order within each
  script. The work queue discovers dependencies breadth first. This order
  describes analysis only. The runtime still owns module evaluation, cycles,
  lazy execution, script scheduling and separate worker realms.
* `documents` lists the entry and reached frame documents. A literal
  `srcdoc` has its own decoded source coordinates and inherits the
  parent base URL. A module shared between frames is visited in each
  realm. An injected classic prelude is queued before page scripts.
* `modules` lists reached JS inputs. A worker string is relative to its
  environment. A worker using `new URL(path, import.meta.url)` is relative to
  the importing module. The planner explores every function and both arms of
  conditionals, including dormant routes and finite registries of import
  thunks. URL expansion accepts at most 64 choices, each up to 8192
  bytes, with bounded expression depth and work. Over-budget expressions
  produce diagnostics. A file without a discovered edge is retained.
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
prototype mutation or host-supplied scripts safe. Import maps, generated
frame content and even statically explored `srcdoc` still require
compatibility handling. A clean report is insufficient to enable strict packaging.
The backend still requires independent parser-exclusion evidence.

The `capabilities` array is a fixed point over desktop, public native,
platform and observed API roots. Each entry has a witness or dependency
in `reasons`. JavaScript keeps the entire modeled web platform until
alias and host callback proofs are available. Developer evaluation and
alternate packs also keep those APIs, even for an empty shell. The planner
does not rewrite code.

`analyze_with_catalog` and `analyze_with_inputs` accept an optional
`(&RuntimeIdentity, &[Variant])`. Metadata selection remains provisional
with `runtime.verified` false. For a verified selection call
`analyze_with_images(web_dir, entry_html, strict, &inputs, &identity, &images)`.
Each `runtime::RuntimeImage` binds an audited variant to actual bytes,
an independently established build identity and advertised capabilities.
The caller authenticates the evidence and supplies the V8 exclusion audit.
The planner checks the image size, SHA-256, target, toolchain, revision,
engine, ABI, native module digests and capability closure. It chooses the
smallest sufficient image, preferring the wider variant on ties. A corrupt
selection fails. The CLI checks its packaging profiles separately. Its
`full-compact` label provides no evidence of individual web API support.

## Optional journal receiver

The compact host can link a UIIR journal validator separately from the
ordinary developer tools. The application has no API to install a journal
plan. The trusted host supplies one at launch through `OXREACT_UIIR_PLAN`.
Consequently the need for this receiver is a host deployment decision.
Even unknown application code, computed globals, frames and workers keep
the full application profile. The planner never uses an absent JavaScript
reference or an unobserved trace to discard a web API.

Set `OXREACT_COMPACT_CATALOG` to a trusted local catalog. Schema 1 supports
the original two profiles. Schema 2 adds a required boolean and a third
optional template. Substitute the actual common revision and toolchain.

```json
{
  "schema": 2,
  "revision": "<runtime revision>",
  "toolchain": "<rustc version>",
  "requireUiirReceiver": false,
  "variants": ["oxreact-compact-window", "oxreact-compact", "oxreact-compact-uiir"]
}
```

| Template | Compact Cargo flags | Host features |
| --- | --- | --- |
| `oxreact-compact-window` | `--no-default-features` | Sealed application |
| `oxreact-compact` | Defaults | Developer tools |
| `oxreact-compact-uiir` | `--features uiir` | Developer tools and journal receiver |

Use `true` when a launch requires journal validation. It requires enabled
developer hooks, conflicts with `--no-precalculation` and adds
`uiir-receiver` to `PlanInputs.features`. With `false`, the receiver is
optional. The wider implementation wins if sizes tie. The catalog does
not supply a plan or activate a compiler pass. `passes.uiir` stays false.
`runtimeSelection` reports receiver availability and requirement separately.
The CLI preserves the planner's key as `analysisCacheKey` and binds the final
`cacheKey` to the image, execution mode, host policy and passes.

Keep each image and its `<name>.audit.json` beside the catalog. On Windows
only the executable takes the `.exe` suffix. Use matching Cargo metadata
per variant, including its feature flags. In particular,
generate window metadata with `--manifest-path crates/oxreact-compact/Cargo.toml
--no-default-features`. The CLI rejects missing or inconsistent audit layers,
feature closure, trace digest, architecture, engine markers and selected
bytes. This also applies to schema 1. Regenerate stale audits.

Schema 2 additionally requires a single read-only runtime capability record
`OXREACT_COMPACT_CAPS_V1:xyz\0`. Each digit is 0 or 1, in order for developer
tools, the UIIR receiver and the app-linked runtime. Only standalone templates
qualify. The CLI checks the embedded record before packing and again against
the final plan. The developer command `--aot-descriptor` exposes those same
bits as `capabilities` with `schema: 1`, `developerTools`, `uiirReceiver` and
`appRuntime`. Sealed images keep that command disabled. The build report
includes the record under `selectedRuntime.descriptor.capabilities` and
`runtimeSelection.capabilities`. Bytecode manifests stay profile independent.

The matrix checks every schema 2 audit and hashes the selected template while
scanning its record. An explicit matrix probe can measure a wider template
when the receiver is optional. Only a receiver template satisfies a required
policy. These checks assume trusted local catalogs and audits. Older templates
without a record remain usable with direct overrides and schema 1. The matrix
labels schema 1 provenance `legacy-diagnostic` because historical audits can
predate Cargo feature evidence. That diagnostic does not authorize packaging.

## Tests

From the workspace root with the pinned Rust toolchain, run

```sh
CARGO_BUILD_JOBS=2 timeout 240s cargo test --locked -p oxreact-compiler
CARGO_BUILD_JOBS=2 timeout 240s cargo test --locked -p oxreact-compiler --test builds --test catalog -- --include-ignored --nocapture --test-threads=2
```

The second command requires existing builds of counter, virtual-list,
shadcn, todomvc, workbench and frame-preview under `apps/*/dist`, the
upstream build at `vendor/excalidraw/excalidraw-app/build`, the M0 builds
in `target/aot/fixtures` and the audited Linux templates and reports in
`target/aot/finish/catalog`.

To compare all three audited profiles, put the images and audits in
`$OXREACT_M4_DIR` with two schema 2 catalogs named `prune.json` (false)
and `require.json` (true) and a script-bearing web build in `project/dist`.
Run the following on their native target.

```sh
CARGO_BUILD_JOBS=2 timeout 180s cargo test --locked -p oxreact-cli --lib aot_catalog -- --include-ignored
timeout 90s node --test tests/aot/matrix/provenance*.test.mjs
```
