# Experimental AOT release rehearsal (manual, opt-in)

The paired V8 reference and experimental QuickJS-ng compact runtime can be
built, exercised and evaluated through a manual GitHub Actions workflow and a
small set of Node scripts. This is **not** part of the production CI or release
pipelines: `.github/workflows/ci.yml` and `.github/workflows/release.yml` are
unchanged, nothing is published, and the workflow never references repository
secrets. The current V8 runtime stays the default until maintainers accept
evidence under the release criteria in `oxreact-aot.md`.

## Workflow

`.github/workflows/aot.yml` is `workflow_dispatch` only. It accepts:

- `gate_mode` — `report` (default) records the M8 verdict even when evidence is
  missing; `enforce` exits nonzero unless every required criterion passes.
- `claimed_features` — optional comma-separated list of feature promotion
  claims (`precalculation`, `uiir`, `compiled-roots`). Empty evaluates the base
  compact runtime.

The `paired-builds` matrix runs on `linux-x64` (Ubuntu 24.04), `darwin-arm64`
(macOS 15) and `win32-x64` (Windows 2025). Each job:

1. Installs workspace dependencies and builds `apps/counter` with its own
   workspace script. Linux installs the Mesa Lavapipe Vulkan ICD and sets
   `OXREACT_GPU_ADAPTER=software`.
2. Builds the paired dist binaries with the required commands:
   - `cargo build --locked --profile dist -p oxreact-host --bin oxreact-runtime`
   - `cargo build --locked --profile dist -p oxreact-compact --bin oxreact-compact`
   - plus `oxreact-cli` to pack disposable fixtures and rehearse updater signing.
3. Runs `scripts/aot/release-fixtures.mjs`, `release-evidence.mjs`,
   `release-smoke.mjs` and `release-rollback.mjs`, writing evidence under
   `target/aot-release/<platform>/`.
4. Uploads the platform directory as the `aot-release-<platform>` artifact even
   if an earlier step failed (`if: always()`).

The `release-gate` job downloads the platform artifacts, arranges them as
`target/aot-release/<platform>/`, evaluates `scripts/aot/release-gate.mjs`, writes
the gate report as `aot-release-gate`, and renders a summary table in the job
summary. It does not execute any publish or signing step. Actions are pinned to
the same immutable SHAs and runners used by the existing workflows; the jobs
set `CARGO_BUILD_JOBS=2`, per-step timeouts, and use `scripts/with-timeout.mjs`
for cross-platform timeouts.

## Scripts

All scripts are ESM with `SPDX-License-Identifier: MIT` headers and import
`scripts/aot/release-lib.mjs` for process execution, bounds-checked `.oxpak`
inspection, PNG header checks, hashing and JSON I/O. They fail closed on
malformed inputs and never write into `apps/`, `vendor/` or tracked results.

### `release-fixtures.mjs`

```sh
node scripts/aot/release-fixtures.mjs \
  --cli target/dist/oxreact \
  --compact target/dist/oxreact-compact \
  --counter-dir apps/counter \
  --counter-dist apps/counter/dist \
  --out target/aot-release/linux-x64/fixtures \
  --report target/aot-release/linux-x64/fixtures/fixtures.json \
  --timeout 180
```

Creates disposable `.oxpak` fixtures with the real CLI:

- `v1.oxpak` / `v2.oxpak` — tiny DOM pages exposing `#version` with distinct
  text (`rollback-v1` / `rollback-v2`) for update and rollback smoke checks.
- `counter-source.oxpak` — unmodified `apps/counter` packed in source mode.
- `counter-bytecode.oxpak` — `apps/counter` built with
  `oxreact build --runtime compact --developer-hooks --skip-app-build`; the
  script verifies that `/__oxreact_aot/manifest.json` is present, schema 1,
  engine `quickjs-ng` and has at least one compiled module.

The report schema is `oxreact-aot-release-fixtures/1` and records every
command, exit status, stdout/stderr excerpt, file size, SHA-256 and the
bytecode manifest summary. `--skip-counter` builds only the DOM rollback packs.

### `release-evidence.mjs`

```sh
node scripts/aot/release-evidence.mjs \
  --compact target/dist/oxreact-compact \
  --reference target/dist/oxreact-runtime \
  --pack target/aot-release/linux-x64/fixtures/v1.oxpak \
  --platform linux-x64 \
  --out target/aot-release/linux-x64/evidence.json \
  --timeout 60
```

Recorded evidence (`oxreact-aot-release-evidence/1`):

- Host platform and architecture, Node/Rust/Cargo versions.
- Read-only git revision and SHA-256 digests of `Cargo.lock`,
  `package-lock.json` and `rust-toolchain.toml`; the gate requires these to
  agree across platforms.
- Compact and reference binary paths, byte sizes, SHA-256 digests and actual
  executable format/architecture/machine-endianness read from ELF, PE or
  Mach-O headers. The two binaries must be distinct paths and digests.
- The compact runtime's real `--aot-descriptor` output with schema, engine,
  build, bytecode format, ABI, architecture, OS and parser flags validated
  against the host. The reference runtime's `--version` command result.
- Optional `.oxpak` structure: entry count, presence of `/__oxreact/document.bin`
  and `/__oxreact/manifest.json`, and the compact bytecode manifest descriptor
  when present.
- The exact expected `dist` build command strings for both runtimes.

`--platform` must match the host platform id (`linux-x64`, `darwin-arm64`,
`win32-x64`, ...); a mislabeled runner fails the evidence step rather than
producing misattributed evidence. The descriptor validation here is a shape and
identity check, not the V8 exclusion audit.

### `release-smoke.mjs`

```sh
node scripts/aot/release-smoke.mjs \
  --compact target/dist/oxreact-compact \
  --reference target/dist/oxreact-runtime \
  --fixtures target/aot-release/linux-x64/fixtures/fixtures.json \
  --out target/aot-release/linux-x64/smoke.json \
  --timeout 90
```

Runs real process-level positives and negatives against the built binaries and
disposable packs. Output schema `oxreact-aot-release-smoke/1` records each
case's command, exit status, signal, timeout, duration and output excerpts.

Required positive cases:

- `descriptor` — `--aot-descriptor` is a valid compact QuickJS-ng descriptor.
- `source-pack-eval` — the source fixture pack renders the expected DOM text,
  reports `engine: "quickjs-ng"`, `shutdown: true` and no bytecode manifest.
- `bytecode-pack-eval` — the unmodified counter bytecode pack passes a real
  `--trace`: two rapid `+1` clicks produce count `2` and two history entries,
  the accessibility tree contains the `+1` button, reset clears state, and
  resize reports `400x300`; `bytecodeManifest` must be true.
- `reference-screenshot` — the V8 reference renders the fixture/counter pack to
  a valid 400x300 PNG.
- `compact-bytecode-screenshot` — the compact runtime renders the bytecode pack
  to a valid 400x300 PNG with `shutdown: true`.

Required negative cases (each must exit nonzero with an error on stderr, no
timeout, no signal termination and no Rust panic; fixtures are derived in a
disposable workspace):

- `negative-missing-pack`, `negative-truncated-pack` (half-truncated),
  `negative-wrong-magic`, `negative-corrupt-header` (out-of-range entry count
  and index offsets), `negative-truncated-tail` (trailing data range shortened),
  `negative-bytecode-truncated`, `negative-invalid-viewport` (`--scale 0`),
  `negative-descriptor-exclusive`, `negative-unknown-option`, and
  `negative-appended-corrupt` (copy of the compact executable with invalid
  appended pack bytes, executed by path so the appended-pack path is tested
  without modifying the build artifact).

`--no-gpu` skips the two screenshot cases explicitly; the report's `ok` can be
true while `complete` is false, the CLI exits nonzero, and the gate keeps the
criterion blocked. `--gpu-adapter` defaults to `OXREACT_GPU_ADAPTER` or `auto`.

### `release-rollback.mjs`

```sh
node scripts/aot/release-rollback.mjs \
  --compact target/dist/oxreact-compact \
  --reference target/dist/oxreact-runtime \
  --fixtures target/aot-release/linux-x64/fixtures/fixtures.json \
  --cli target/dist/oxreact \
  --out target/aot-release/linux-x64/rollback.json \
  --timeout 90
```

Rehearses update and rollback with disposable test fixtures only. Never uses or
modifies real installations. For each supplied runtime (`compact`, and the
paired `reference` when given) it creates a temporary fixture installation
containing a copy of the real executable, a fixture pack and metadata (a
`.app`-shaped bundle directory on macOS, a directory fixture elsewhere), then:

1. Verifies the installed v1 fixture launches and reports the previous version
   (compact runs `--pack ... --headless --eval` and checks `#version`;
   reference checks `--version` and the fixture metadata).
2. Validates the v2 staged fixture (metadata, pack digest, `.oxpak` parse),
   snapshots the previous fixture, and applies an atomic directory swap using a
   hidden sibling staging path and backup rename; verifies the new tree digest
   and smoke-launches v2.
3. Re-applies the saved snapshot to roll back, proving the restored tree is
   byte-for-byte identical to the original v1 digest and launches as v1.
4. Injects a failure after the backup rename and requires the swap to restore
   the previous fixture, leave no `.oxreact-aot-update-*` entries, and still
   launch v1.
5. Corrupts a staged v2 pack (truncates it) and requires preflight validation
   to reject it without touching the installed v1 fixture; verifies staging
   cleanup.

When `--cli` is supplied, a separate temporary workspace outside the repository
generates an ephemeral ML-DSA-65 key with `oxreact update keygen --force` (the
fresh `mkdtemp` directory is private to the run; `--force` only tolerates
unrelated `.git`/`package.json` markers in system temp roots), signs the
disposable fixture with `oxreact update sign <artifact> --app ... --version ...
--target ... --key ...`, verifies the signed fragment fields against the
fixture size and SHA-256, merges it with `oxreact update manifest`, verifies
the manifest platform entry, and removes the ephemeral key workspace. This is a
functional signing rehearsal, **not** production signing.

The report (`oxreact-aot-release-rollback/1`) records every required case id
(`compact:` / `reference:` prefixes), initial/updated/restored tree digests,
`restoredMatchesPrevious`, `noStaleStaging`, `signedFixture` metadata,
`cleanup.workDirRemoved`, and the disposable workspace cleanup result.

### `release-gate.mjs`

```sh
node scripts/aot/release-gate.mjs \
  --evidence-dir target/aot-release \
  --platforms linux-x64,darwin-arm64,win32-x64 \
  --mode report \
  --out target/aot-release/gate.json
```

`--evidence-dir` is scanned for `<platform>/{evidence,smoke,rollback}.json` and
for top-level external reports (`audit.json`, `matrix.json`, `benchmark.json`,
`accessibility.json`, `signing.json`) plus optional feature reports under
`features/`. Explicit `--evidence`, `--smoke`, `--rollback`, `--audit`,
`--matrix`, `--benchmark`, `--accessibility`, `--signing`, `--feature` and
`--claim` flags override or augment discovery. Verdicts are `pass` (all required
criteria pass), `fail` (a check failed, malformed input, or a failing lane /
case / signature), or `blocked` (required evidence missing or skipped). The
report (`oxreact-aot-release-gate/1`) lists every criterion with details,
failures, missing evidence, input hashes, limitations and `sizeObjective50Met`
(reported separately from the gate). In `enforce` mode the process exits `0`
for pass, `1` for fail and `2` for blocked; `report` mode always exits `0` after
writing the report.

Criteria map to the M8 release checks:

| Criterion id | Required evidence |
| --- | --- |
| `paired-build-evidence` | One valid evidence report per required platform, distinct V8/compact binaries, valid descriptors, consistent git revision and lockfile digests. |
| `smoke-and-negatives` | Complete smoke report per platform: all positive and negative cases pass, no skipped/timeout/crash, source vs bytecode manifests match expectations, screenshot dimensions match. |
| `rollback-rehearsal` | Complete rollback report per platform: both runtime fixture cases pass, restored digests match previous, no stale staging, ephemeral signing fixture completed and key removed, disposable workspace removed. |
| `v8-exclusion` | A passing `oxreact-v8-exclusion-audit/1` report at milestone `M8` per platform compact binary digest, with Rust graph, imports/markers, link map, complete runtime load trace and helpers all clean. |
| `react-and-dom` | M8 compatibility matrix on the compact runtime matching a required platform digest: all required lanes pass, React 18.3.1 / 19.0.0 / 19.3.1 Node and runtime lanes executed and passing, tracked results unchanged. |
| `existing-applications` | Same matrix: `react-apps`, `interactive-apps`, `library-apps`, `workbench`, `frames` passing. |
| `excalidraw` | Same matrix: unmodified submodule clean at the pinned tag, packaging pass, 20/20 E2E status passing, 10/10 canonical scenes status passing. |
| `accessibility-and-input` | An explicit `--accessibility` passing report or an `accessibility` field on the matrix report. (The current matrix report does not emit this field, so this remains blocked until evidence is added or supplied.) |
| `matrix-negatives` | Same matrix: `negatives` lane passing and every AOT corruption negative executed against the live compact runtime. |
| `performance` | Paired benchmark report (`schemaVersion: 1`, baseline variant A V8 vs compact variant): `gates.verdict: "pass"`, `promotionAllowed: true`, all absolute budget entries (`startup`, `typing`, `pan`, `memoryWarm`, `packedSize`) pass, no blockers or missing evidence. |
| `relative-changes` | Same benchmark report: paired `startupCold`, `startupWarm`, `typingP95`, `panOnTime`, `memoryWarm` relative gates all pass with no blockers/missing evidence. |
| `size` | Same benchmark report: `gates.size.status: "pass"`, `wholeSmaller: true`, and `gates.size.fixtures.counter` / `virtual-list` showing a smaller complete distribution. `sizeObjective50Met` reflects `met50PctRuntimeObjective` separately. |
| `safety-and-portability` | Smoke negatives, rollback rehearsal, matrix negatives, and at least one platform smoke run with `gpuAdapter: "software"`. Malformed artifact rejection, clean shutdown, software GPU fallback and previous-version recovery are required. |
| `signed-artifacts` | A production signing report (`oxreact-aot-release-signing/1`) with `production: true`, `signed: true`, `verified: true`, `ephemeral` not true, and a verified ML-DSA-65 signature plus SHA-256 for every required platform. Missing => blocked. |
| `feature-<id>` | For each claimed feature (`--claim` or `features.json` / `feature-claims.json` claims list), a report with schema `oxreact-aot-feature-evidence/1`, matching `feature`, `ok: true`, and any `criteria` all passing. Unknown claims fail closed. Unclaimed features are reported `not-claimed`. |

The `compact-runtime` feature is the base compact runtime and its status is the
aggregate of the required criteria. `promotionAllowed` is true only when the
gate verdict is `pass`; the script never changes defaults and always reports
`replacesDefault: false`.

## Supplying external evidence for a real M8 evaluation

The workflow itself collects paired build evidence, smoke/negative tests,
rollback fixtures and ephemeral fixture signing. The heavier harnesses and
production signing are supplied as JSON reports in the evidence directory or
through the explicit flags:

- **V8 audit** (`target/aot/audit-api.md`): run
  `cargo metadata --format-version 1 --locked > .../metadata.json`, build the
  matching linker map for the exact audited binary, capture a complete runtime
  load trace (`oxreact-audit-trace/1`, including helpers and all loaded
  modules), and run
  `node scripts/aot/audit.mjs --package oxreact-compact --binary <compact> --metadata <metadata> --map <map> --trace <trace> --milestone M8 --out <evidence-dir>/linux-x64/audit.json`.
  The audit is data-only and fails closed on any missing layer; the workflow
  does not fabricate a trace or map.
- **Compatibility matrix** (`target/aot/matrix-api.md`): run
  `node scripts/aot/matrix.mjs run --preset m8 --runtime-kind compact --variant C --runtime <compact> --oxreact-bin <oxreact> --out <isolated-dir>`
  and place the resulting `report.json` as `matrix.json`. It must have
  `gates.milestone: "M8"`, `promotionAllowed: true`, and a runtime SHA-256
  matching a required platform compact build.
- **Paired benchmark** (`target/aot/benchmark-api.md`): run
  `node scripts/aot/benchmark.mjs run` with the V8 baseline (`-variant A`) and
  compact candidate on identical hardware, then place `report.json` as
  `benchmark.json`. The counter and virtual-list size deltas must be present
  under `gates.size.fixtures` for the size criterion. The current benchmark
  harness runs the Excalidraw workload; counter/virtual-list fixture evidence
  remains a blocker until supplied.
- **Accessibility/input**: provide a passing `accessibility.json` report
  (`{ "ok": true, ... }` or `status: "passing"`) or an `accessibility` field on
  the matrix report.
- **Production signing**: provide a `signing.json` report with schema
  `oxreact-aot-release-signing/1`, `production: true`, `signed: true`,
  `verified: true`, and for every required platform an artifact entry
  `{ "platform": "...", "sha256": "<64 hex>", "signature": "ml-dsa-65:...", "verified": true }`.
  This workflow never creates or stores production keys and never treats the
  ephemeral fixture signature as production signing.

## Limitations and remaining blockers

- The workflow matrix currently covers `linux-x64`, `darwin-arm64` and
  `win32-x64`; other supported architectures are not included by default (the
  gate accepts `--platforms` for a different required set).
- The manual workflow does not launch the heavy audit/matrix/benchmark harnesses
  itself: its gate job will report `blocked` in `report` mode until those
  reports and production signing evidence are provided. This is deliberate
  fail-closed behavior, not a pass by inference.
- Runtime load trace collection and linker-map generation for all platforms are
  provided by the audit/matrix/benchmark environment; the workflow does not
  generate or fill in missing trace/map data.
- The compatibility matrix does not currently emit dedicated
  accessibility/input evidence, so `accessibility-and-input` remains blocked
  unless an external report is supplied.
- The benchmark harness currently measures Excalidraw; counter and virtual
  list complete-distribution size deltas must be supplied before the `size`
  criterion can pass. The 50% stripped runtime objective is reported separately
  and does not block promotion by itself.
- Screenshot smoke checks need a usable GPU adapter. On Linux CI the workflow
  installs Mesa Lavapipe and sets `OXREACT_GPU_ADAPTER=software`; on a machine
  without a compatible Vulkan driver the reference screenshot fails truthfully
  (or `--no-gpu` marks the run incomplete and the gate blocks it).
- The rollback rehearsal operates on disposable fixture directories with
  atomic sibling rename swaps. It does not exercise the real OS installer,
  network update download path, or macOS codesign verification; those are
  covered by the updater/matrix harnesses. Ephemeral ML-DSA-65 signing proves
  the CLI sign/manifest tooling self-check, not production artifact signing or
  signed update installation.
- Offline launch is not independently certified here: the workflow does not
  create a network namespace or assert the absence of network syscalls.
- Feature gates (`precalculation`, `uiir`, `compiled-roots`) use a generic
  feature evidence schema; an optimization stays disabled unless its evidence
  is supplied and passes. The script only evaluates eligibility and never
  promotes or publishes artifacts.

## Local verification

```sh
# Unit and integration tests for the release scripts, gate and workflow contract
timeout 120 node --test tests/aot/release/*.test.mjs

# Exercise the scripts directly against locally built dist binaries
node scripts/aot/release-fixtures.mjs --cli target/dist/oxreact \
  --compact target/dist/oxreact-compact --counter-dir apps/counter \
  --counter-dist apps/counter/dist --out /tmp/oxrelease/fixtures \
  --report /tmp/oxrelease/fixtures/fixtures.json --timeout 180
node scripts/aot/release-evidence.mjs --compact target/dist/oxreact-compact \
  --reference target/dist/oxreact-runtime --platform linux-x64 \
  --pack /tmp/oxrelease/fixtures/v1.oxpak --out /tmp/oxrelease/evidence.json
node scripts/aot/release-smoke.mjs --compact target/dist/oxreact-compact \
  --reference target/dist/oxreact-runtime --fixtures /tmp/oxrelease/fixtures/fixtures.json \
  --out /tmp/oxrelease/smoke.json --timeout 90
node scripts/aot/release-rollback.mjs --compact target/dist/oxreact-compact \
  --reference target/dist/oxreact-runtime --fixtures /tmp/oxrelease/fixtures/fixtures.json \
  --cli target/dist/oxreact --out /tmp/oxrelease/rollback.json --timeout 90
node scripts/aot/release-gate.mjs --evidence-dir /tmp/oxrelease \
  --platforms linux-x64 --mode report --out /tmp/oxrelease/gate.json
```
