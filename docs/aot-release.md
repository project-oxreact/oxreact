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
  missing. `enforce` requires release readiness, including the previous run.
  This workflow evaluates only the current dispatch, so use `report` to
  collect evidence and enforce the pair separately.
- `full_compatibility` runs the pinned Chromium comparisons, React
  checkouts and all 12 M8 lanes for each platform. The default is off.
  It increases the job timeout from 100 to 260 minutes. The workflow
  uploads trace, accessibility and matrix reports, plus screenshots and
  diffs from failed traces. Intermediate binaries stay local. A failed
  trace still allows the matrix to run. The matrix stops after 85 minutes,
  leaving five minutes for cleanup and a partial report before the outer
  timeout.
- `claimed_features` — optional comma-separated list of feature promotion
  claims (`precalculation`, `uiir`, `compiled-roots`). Empty evaluates the base
  compact runtime.

The `paired-builds` matrix runs on `linux-x64` (Ubuntu 24.04), `darwin-arm64`
(macOS 15) and `win32-x64` (Windows 2025). Each job:

1. Installs workspace dependencies and builds `apps/counter` with its own
   workspace script. Linux installs the Mesa Lavapipe Vulkan ICD, sets
   `OXREACT_GPU_ADAPTER=software`, and adds `strace` and `binutils` for
   `loads-linux.mjs`. macOS and Windows use the platform load collectors in
   `scripts/aot/loads-macos.mjs` and `scripts/aot/loads-windows.mjs`.
2. Builds the paired dist binaries with the required commands:
   - `cargo build --locked --profile dist -p oxreact-host --bin oxreact-runtime`
   - `cargo build --locked --profile dist -p oxreact-compact --bin oxreact-compact`
   - plus `oxreact-cli` to pack disposable fixtures and rehearse updater signing.
3. Builds the compact runtime once more with a matching linker map
   (`release-audit.mjs build-map`) before any evidence is collected, so the
   audited binary is the same binary used by smoke, rollback and the gate.
4. Runs `scripts/aot/release-fixtures.mjs`, `release-evidence.mjs`,
   `release-smoke.mjs` and `release-rollback.mjs`, writing evidence under
   `target/aot-release/<platform>/`.
5. Runs `scripts/aot/release-audit.mjs collect` to generate Cargo metadata, a
   real runtime load trace of the installed fixture launch, and the passing M8
   V8-exclusion report at `target/aot-release/<platform>/audit.json`.
6. Builds the six application fixtures against V8, compact source and
   compact bytecode and compares the resulting executables. On macOS it
   checks the embedded resource pack against the standalone archive. The
   manifests and observed results go into `apps/` in the evidence directory.
7. Checks local compiled-root selection and React fallback, then links a
   native Rust module and exercises permissions, preloads and error delivery.
   Windows also checks PowerShell argument boundaries on a live subprocess.
8. Checks developer control over inherited pipes and sealed rejection.
   Rehearses [offline desktop installation](#offline-desktop-installation-rehearsal)
   using AppImage, DMG or NSIS on the host platform.
9. Uploads the platform directory as the `aot-release-<platform>` artifact even
   if an earlier step failed (`if: always()`).

The `release-gate` job downloads the platform artifacts, arranges them as
`target/aot-release/<platform>/`, evaluates `scripts/aot/release-gate.mjs`, writes
the gate report as `aot-release-gate`, and renders a summary table in the job
summary. It does not execute any publish or signing step. Actions are pinned to
the same immutable SHAs and runners used by the existing workflows; the jobs
set `CARGO_BUILD_JOBS=2`, per-step timeouts, and use `scripts/with-timeout.mjs`
for cross-platform timeouts.

## Offline desktop installation rehearsal

```sh
timeout 1800s bash scripts/build-linux-tools.sh
timeout 1800s cargo build --locked --profile dist -p oxreact-compact
timeout 180s npm run build --workspace @oxreact/app-counter
timeout 600s node tests/aot/desktop-install.mjs target/dist/oxreact \
  target/dist/oxreact-compact apps/counter/dist target/preview/appimage.json
```

The commands above run the Linux path. The manual workflow also runs
the test on macOS and Windows. It signs two versions with a temporary
update key, verifies the manifest and staged installer before installation,
then checks the installed executable digest, version, a Counter click and
persisted storage. Five launches cover initial installation, rejection of
a truncated download, valid upgrade, rollback and reinstall.

- Linux replaces an AppImage by atomic rename and launches it in
  extract-and-run mode.
- macOS verifies and mounts a read-only DMG, copies the app with `ditto`,
  verifies its code signature and checks both the binary and the pack.
  The disposable signature covers the disk image. The production updater
  would use a separate app archive.
- Windows uses pinned NSIS, silent per-user setup and the real uninstaller
  with a unique test identifier. This test requires a disposable Actions
  runner because it creates registry entries and shortcuts.

The test removes its temporary keys and installation. It uses developer
hooks. Production keys, notarization, Authenticode, the network updater
and FUSE mounts remain outside this check. CI stores the installation
results separately from the portable rollback fixture.

## Isolated Linux packaging and launch

On x86-64 Linux with Bubblewrap, user namespaces, glibc and Fontconfig,
use the same local builds as the installer test. Run only with trusted
binaries. The controller runs Node and `ldd` on the host.

```sh
timeout 180s node tests/aot/isolated-linux.mjs target/dist/oxreact \
  target/dist/oxreact-compact apps/counter/dist target/preview/isolated.json
timeout 600s unshare --user --map-root-user --net node tests/aot/desktop-install.mjs \
  target/dist/oxreact target/dist/oxreact-compact apps/counter/dist target/preview/offline.json
```

The first command creates a fresh filesystem and network namespace per
build and per launch. Packaging sees the prebuilt Counter files, CLI,
compact template, explicitly allowed system libraries and an empty output
directory. Launch sees only the packed executable, test trace, a font and
its configuration, the allowed runtime libraries and private system mounts.
No Node, V8 runtime, Rust toolchain, source checkout or host home directory
is mounted. Two rapid clicks must produce two history entries, preserve
focus on the accessible increment button and allow a synchronous layout
read after a write. The [recorded run](../tests/aot/audit/results/isolated-linux-x64.json)
includes content digests for both variants and every mounted library.
This headless check complements the separate graph, link and load audit.

The second command isolates networking for the AppImage rehearsal including
all five launches. Both checks passed locally. Neither exercises a window
server or remote update service.

## Scripts

All scripts are ESM with `SPDX-License-Identifier: MIT` headers and import
`scripts/aot/release-lib.mjs` for process execution, bounds-checked `.oxpak`
inspection, PNG header checks, hashing, independent ML-DSA-65 signature
verification and JSON I/O. They fail closed on malformed inputs and never write
into `apps/`, `vendor/` or tracked results.

The platform build output resolution is cross-platform: Linux produces the
requested file, Windows PE outputs gain `.exe` when omitted, and macOS Mach-O
outputs are `<out>.app` bundles with the runtime in `Contents/MacOS/<name>` and
the split pack in `Contents/Resources/app.oxpak`. Updater targets use
`linux-x86_64`, `darwin-aarch64` and `windows-x86_64` naming.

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

`counter-bytecode.oxpak` is verified to contain the schema 1 QuickJS-ng
manifest with at least one module. The built counter application is resolved
from the CLI output: a single file on Linux, `.exe` on Windows, or the `.app`
bundle on macOS. For a macOS bundle the report records the bundle tree digest,
the `Contents/MacOS` executable digest and the split `Contents/Resources/app.oxpak`
digest, and requires the split pack to match the standalone `--oxpak-out` copy
byte-for-byte.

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
- On GitHub Actions, `source.workflowRun` records `id`, `number` and `workflow`
  from `GITHUB_RUN_ID`, `GITHUB_RUN_NUMBER` and `GITHUB_WORKFLOW`. All three
  platform jobs must record the same values. Local runs omit this field.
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

When `--cli` is supplied, a separate private temporary workspace outside the
repository generates two ephemeral ML-DSA-65 keys with `oxreact update keygen
--force` (the fresh `mkdtemp` directory is private to the run; `--force` only
tolerates unrelated `.git`/`package.json` markers in system temp roots), signs
disposable v1/v2 fixture artifacts with `oxreact update sign`, verifies every
fragment and manifest entry independently with Node's ML-DSA-65 verifier over
the canonical `oxreact-updater-v1` payload, merges them with `oxreact update
manifest`, and then exercises tamper failures:

- modified signed artifact bytes, truncated/modified size and digest fields,
  modified signature bytes, wrong public key, wrong application identifier,
  wrong version and wrong/cross-substituted target all fail closed;
- a tampered v2 update is rejected before installation and leaves the installed
  verified v1 fixture byte-identical with no staging leftovers;
- the verified v1 artifact installs, the verified v2 artifact updates, and
  rollback restores the byte-identical v1 fixture.

The ephemeral key directory is removed and reported; no key material is written
into any report. This is a functional signing/install/update/rollback rehearsal
on disposable fixtures, **not** production signing, an OS installer or a
network update service.

The report (`oxreact-aot-release-rollback/1`) records every required case id
(`compact:` / `reference:` prefixes), the required `signing:*` case ids
(`ephemeral-signed-release`, `tamper-artifact-rejected`,
`tamper-manifest-rejected`, `tamper-signature-rejected`, `wrong-key-rejected`,
`wrong-app-rejected`, `wrong-version-rejected`, `wrong-target-rejected`,
`signed-install-update-rollback`, `ephemeral-key-removed`),
initial/updated/restored tree digests, `restoredMatchesPrevious`,
`noStaleStaging`, `signedFixture` observed tamper/install evidence,
`cleanup.workDirRemoved`, and the disposable workspace cleanup result.

### `release-audit.mjs`

```sh
# Build the compact binary with a matching linker map.
node scripts/aot/release-audit.mjs build-map \
  --out target/aot-release/linux-x64/audit/compact.map --timeout 2400

# Capture metadata + runtime load trace, then run audit.mjs --milestone M8.
node scripts/aot/release-audit.mjs collect \
  --binary target/dist/oxreact-compact \
  --map target/aot-release/linux-x64/audit/compact.map \
  --out target/aot-release/linux-x64/audit.json \
  --pack target/aot-release/linux-x64/fixtures/v1.oxpak \
  --platform linux-x64 --timeout 120 --audit-timeout 300
```

`build-map` runs `cargo rustc --locked --profile dist -p oxreact-compact --bin
oxreact-compact -- -C link-arg=...` with platform-specific map flags and retries
the next flag variant if one is unsupported. It fails if no map is produced.
`collect` requires an existing nonempty map and binary; when `--metadata` is
omitted it writes `cargo metadata --format-version 1 --locked` next to the
report. When `--trace` is omitted it discovers the platform load collector
(`loads-linux.mjs`, `loads-macos.mjs`, `loads-windows.mjs`, or `--collector`)
and runs `node <collector> <trace> <binary> --pack <pack> --headless --width
320 --height 240 --eval ...`. The trace schema, completeness flag, root process
and main executable digest are checked before invoking `scripts/aot/audit.mjs`.
The resulting report must have schema `oxreact-v8-exclusion-audit/1`, milestone
`M8`, package `oxreact-compact`, `verdict: "pass"`, all five required evidence
layers (`rustGraph`, `imports`, `linkMap`, `runtimeTrace`, `helpers`) true,
empty violations/missing/errors, `evidence.binary.v8Detected: false` and a
binary SHA-256 matching the audited executable. Any missing collector or tool,
mismatched digest or failed layer exits nonzero.

Platform collector requirements: Linux needs `strace` and `readelf` (`binutils`);
macOS uses dyld logging and `/bin/ps`. Each standalone file receives the
normal binary audit. For system images that exist only in the dyld shared
cache, the collector checks the logged UUID against
[dyld_info](https://github.com/apple-oss-distributions/dyld/blob/main/other-tools/dyld_info.cpp)
and records a digest of its UUID, dependencies and symbol listings. The
audit repeats the inspection on the same machine. That digest covers the
tool output only. It cannot establish the contents of unexported machine
code. Windows uses PowerShell with CIM process and module queries.
Incomplete captures and unobserved helpers fail the audit.

### `release-gate.mjs`

```sh
node scripts/aot/release-gate.mjs \
  --evidence-dir target/aot-release \
  --platforms linux-x64,darwin-arm64,win32-x64 \
  --mode report \
  --out target/aot-release/gate.json
```

Place `installation.json`, `apps/fixtures.json` and `apps/packaged.json`
beside each platform's `evidence.json`. The gate requires them even when
the paired report was supplied explicitly. A missing report or older
installation report without a template digest blocks promotion.

The gate scans each platform directory for the paired build, smoke,
rollback, audit, compatibility matrix, traces, accessibility, benchmark
and signing reports. Keep feature claims in `features.json` or
`feature-claims.json` at the run root and reports in `features/`. Explicit
file options supplement the current directory only.

### Checking distribution size without timing data

The command above can verify `size` before any hardware benchmarks arrive.
Use all three platform directories in one run. The evaluator reads each
original `evidence.json`, `installation.json` and `apps/fixtures.json` with
the desktop size checker. Use the following command for a detailed breakdown.

```sh
node scripts/aot/desktop-size.mjs --evidence-dir target/aot-release \
  --explain-missing --out target/aot-release/desktop-size.json
```

The release gate recomputes the comparison from the inputs. All 54
measurements must validate, covering six apps in variants A, B and C
on Linux, macOS and Windows. They must bind to the same paired build
reports, revision and runtime templates. The release check requires the
lockfiles to match the checkout byte for byte. The standalone comparison
also understands older Windows line endings.

For each app on each platform, C must be smaller than A both on disk and
by the compressed download estimate. Installed bytes include the macOS
split pack and ancillary files such as `Info.plist`. The estimate uses
raw DEFLATE level 1 on individual files and excludes installer overhead.
Historical executable-only reports cannot establish this result.

A passing size comparison covers absent benchmark files for size alone.
Any supplied benchmark must still pass its own binding and size checks.
Timing, compatibility, installation, signing and the two-run requirement
remain independent. Missing timing reports block promotion.

### Checking two consecutive runs

Collect two consecutive full workflow dispatches from the same revision.
Keep the original platform artifacts for each dispatch in a separate
directory. For example, `run-41/linux-x64/evidence.json` and
`run-42/linux-x64/evidence.json` belong to different runs. Add the matching
hardware benchmarks and production signing reports to **each** directory.
Evaluate the pair in chronological order.

```sh
node scripts/with-timeout.mjs 120 node scripts/aot/release-gate.mjs \
  --previous-run-dir target/aot-release/run-41 \
  --evidence-dir target/aot-release/run-42 \
  --mode enforce --out target/aot-release/gate.json
```

The evaluator reruns the checks on the original files. A saved `gate.json`
cannot establish a previous run. For longer histories, repeat
`--evidence-dir` from oldest to newest or list the directories with
`--run-dir`. Only the consecutive passing runs ending at the current run
count. `--required-clean-runs` can raise the minimum above two.

| Evidence | What the gate requires for readiness |
| --- | --- |
| Coverage | Linux x64, macOS arm64 and Windows x64 all pass. A narrower `--platforms` selection is diagnostic only. Each platform reports all 18 packaged outcomes, the installation rehearsal, native and Node WPT results and the complete M8 lanes. |
| Identity | Within a run all three platform reports identify one workflow dispatch. Across runs the workflow name stays the same, the run ID increases and the workflow number advances by one. A rerun of the same dispatch or an omitted intervening dispatch breaks the sequence. |
| Candidate | The required platforms, feature claims, full Git revision, lockfile digests, compact variant and per-platform compact and V8 runtime digests agree. The matrix and benchmark identify that revision and the same compact variant. |
| Freshness | For each platform, the build, smoke, rollback, source and bytecode traces, matrix and benchmark each have a single UTC `generatedAt` timestamp that advances between runs. The gate also compares case and lane durations, trace timings and benchmark first-frame measurements. Replaying those measurements with new timestamps blocks readiness. |

The JSON report separates the current `verdict` from `releaseReadiness.status`.
A passing single run can still have `blocked` readiness. Inspect
`releaseReadiness.blockers` and `releaseReadiness.runs` for the reason.

| Outcome | `--mode enforce` exit | `--mode report` exit |
| --- | --- | --- |
| Current run passes and release is ready | 0 | 0 |
| Current run fails a required check | 1 | 0 |
| Missing evidence or insufficient clean history | 2 | 0 |

Report mode returns zero after a successful evaluation, including when
checks fail. Argument or I/O errors can still produce a nonzero exit.
`promotionAllowed` is true only for a ready release. The evaluator always
sets `replacesDefault` to false and leaves V8 as the default.

These checks detect duplicate or inconsistent records. They rely on a
trusted source for the downloaded artifacts. The evaluator cannot
authenticate workflow metadata or detect arbitrary changes to all raw
observations. Preserve the original artifacts and their provenance.

### M8 criteria

| Criterion id | Required evidence |
| --- | --- |
| `paired-build-evidence` | One valid evidence report per required platform, distinct V8/compact binaries, valid descriptors, consistent git revision and `Cargo.lock` / `package-lock.json` / `rust-toolchain.toml` digests. |
| `smoke-and-negatives` | Complete smoke report per platform bound to the compact and reference artifact digests: all positive and negative cases pass, no skipped/timeout/crash, source vs bytecode manifests match expectations, screenshot dimensions match. |
| `rollback-rehearsal` | Complete rollback report per platform bound to the artifact digests: both runtime fixture cases and every required `signing:*` case pass, restored digests match previous, no stale staging, independent signature verification and all tamper/wrong-key/wrong-app/wrong-version/wrong-target rejections pass, signed install/update/rollback restores v1, ephemeral key removed, disposable workspace removed. |
| `packaged-apps` | All 18 executable hashes match their results and the fixture templates match the paired builds. Inputs agree across variants. Screenshots meet the 0.5% limit and both compact Excalidraw variants reopen their drawing. |
| `offline-installation` | The native installer report matches the target and compact template digest. Two distinct versions pass the five-launch sequence, damaged update rejection and storage checks with disposable credentials. |
| `v8-exclusion` | A passing `oxreact-v8-exclusion-audit/1` report at milestone `M8` per required platform compact binary digest, with all required evidence layers (`rustGraph`, `imports`, `linkMap`, `runtimeTrace`, `helpers`) explicitly true, Rust graph, imports/markers, link map, complete runtime load trace and helpers all clean, `v8Detected: false` and zero findings. |
| `react-and-dom` | M8 compatibility matrix on the compact runtime matching each required platform digest: all required lanes pass, React 18.3.1 / 19.0.0 / 19.3.1 Node and runtime lanes executed and passing, tracked results unchanged. |
| `existing-applications` | Same matrix: `react-apps`, `interactive-apps`, `library-apps`, `workbench`, `frames` passing. Unrelated matrix lane failures (for example `frames`) do not cascade into other criteria; non-frame app diagnostic counts remain visible. |
| `excalidraw` | Same matrix: unmodified submodule clean at the pinned tag, packaging pass, 20/20 E2E status passing, 10/10 canonical scenes status passing. |
| `accessibility-and-input` | Platform-specific, artifact-bound passing evidence for every required platform: a bound `--accessibility` report (`platform`/`binary.sha256`/`gitRevision` matching that platform's evidence, source or bytecode compact variant, no failing categories or unsupported required checks), a platform matrix `accessibility` field, or a passing attached-report `domains.accessibilityAndInput` entry. Platform aliases such as `macos-arm64`/`windows-x64` normalize, but a report under one platform directory or bound to another platform cannot certify a different platform; missing platforms stay blocked and any failed/platform-mismatched report fails. |
| `interaction-traces` | For every required platform, passing `traces-source.json` (variant B) and `traces-bytecode.json` (variant C) reports bound to that platform's compact/reference digests and git revision, with `pixelChecks: "enabled"`, `enginesRequested` covering Chromium/V8/compact, all four required fixtures (`counter`, `conditional-counter`, `virtual-list`, `interaction-a11y`) passing with comparisons and pack assertions, and `acceptancePassed: true`. Missing source/bytecode reports or fixtures block; stale, mislabeled-platform-directory, wrong-variant, skipped-pixel, failed-fixture or failed-report evidence fails. |
| `matrix-negatives` | Same matrix: `negatives` lane passing and every AOT corruption negative executed against the live compact runtime. |
| `performance` | Paired benchmark report (`schemaVersion: 1`, baseline variant A V8 vs compact variant) bound to a required platform and the release artifact runtime digests: global variant/pairing/validity/environment/binding failures propagate to every benchmark criterion, and all absolute budget entries (`startup`, `typing`, `pan`, `memoryWarm`, `packedSize`) must pass independently. A failing relative or size domain does not mark performance failed. |
| `relative-changes` | Same benchmark report evaluated independently of the aggregate `gates.verdict`: paired `startupCold`, `startupWarm`, `typingP95`, `panOnTime`, `memoryWarm` relative entries pass; `fail` fails, while `inconclusive`/missing entries block pending rerun. Incomplete or invalid benchmark binding blocks/fails all benchmark criteria globally. |
| `size` | Complete three-platform distribution measurements as described above or paired benchmark size gates for every required platform. Each supplied benchmark requires `gates.size.status` of `pass`, `wholeSmaller` true and smaller counter, virtual-list and Excalidraw distributions. An unrelated timing failure leaves the size result intact. |
| `safety-and-portability` | Smoke negatives, rollback rehearsal, matrix negatives, and at least one platform smoke run with `gpuAdapter: "software"`. Malformed artifact rejection, clean shutdown, software GPU fallback and previous-version recovery are required. |
| `signed-artifacts` | A production signing report (`oxreact-aot-release-signing/1`) with `production: true`, `signed: true`, `verified: true`, `ephemeral` not true, and a verified ML-DSA-65 signature plus SHA-256 for every required platform. Missing => blocked. |
| `feature-<id>` | For each claimed feature (`--claim` or `features.json` / `feature-claims.json` claims list), a report with schema `oxreact-aot-feature-evidence/1`, matching `feature`, `ok: true`, and any `criteria` all passing. Unknown claims fail closed. Unclaimed features are reported `not-claimed`. |

The `compact-runtime` feature reports the aggregate result of the current
run. The gate reports the 50% runtime size objective separately in
`sizeObjective50Met`.

## Supplying external evidence for a real M8 evaluation

The workflow itself collects paired build evidence, smoke/negative tests,
rollback fixtures, ephemeral fixture signing/install/update/rollback and the
platform V8-exclusion audit. Enable full compatibility to collect the matrix
and trace reports. Supply the hardware benchmark and production signing
reports separately. Each run needs the following evidence.

- **V8 audit**: the workflow already generates
  `target/aot-release/<platform>/audit.json` with `release-audit.mjs collect`.
  For a manual run use the same script (see above) against the exact compact
  binary, matching linker map and pack; the auditor is data-only and fails
  closed on any missing layer.
- **Compatibility matrix** (`target/aot/next/matrix.md` and
  `target/aot/matrix-api.md`): run
  `node scripts/aot/matrix.mjs run --preset m8 --runtime-kind compact --variant C --runtime <compact> --oxreact-bin <oxreact> --out <isolated-dir>`
  and place the resulting `report.json` as `matrix.json` for each required
  platform. Each report must have `gates.milestone: "M8"`, a runtime SHA-256
  matching that platform compact build, and complete lane evidence. The gate
  evaluates `report.domains` and individual `report.lanes` independently, so a
  failing `frames` lane fails `existing-applications` while unrelated
  `react-and-dom`, `excalidraw` and `matrix-negatives` diagnostics remain
  accurate; `promotionAllowed` still requires every required platform matrix
  report and all gate-level blockers/missing evidence to be absent.
- **Paired benchmark** (`target/aot/next/benchmark.md` and
  `target/aot/benchmark-api.md`): run
  `node scripts/aot/benchmark.mjs run --release-evidence <evidence.json>` with
  the V8 baseline (`-variant A`) and compact candidate on identical hardware,
  then place `report.json` as `benchmark.json` for each required platform. The
  report must identify the platform and bind its baseline/candidate runtime
  digests to the platform release evidence (`releaseBinding` when present must
  be bound with no errors). Include counter, virtual-list and Excalidraw size
  deltas under `gates.size.fixtures`. When combining benchmark and measured
  desktop results, use candidate variant C for both.
- **Accessibility/input**: provide a passing `accessibility.json` report
  (`{ "ok": true, ... }`, `status: "passing"`, `verdict: "pass"`), an
  `accessibility` field on the matrix report, or a passing attached-report
  `domains.accessibilityAndInput` entry from `scripts/aot/traces.mjs`.
- **Production signing**: provide a `signing.json` report with schema
  `oxreact-aot-release-signing/1`, `production: true`, `signed: true`,
  `verified: true`, and for every required platform an artifact entry
  `{ "platform": "...", "sha256": "<64 hex>", "signature": "ml-dsa-65:...", "verified": true }`.
  This workflow never creates or stores production keys and never treats the
  ephemeral fixture signature as production signing.

## Limitations and remaining blockers

- The workflow matrix currently covers `linux-x64`, `darwin-arm64` and
  `win32-x64`; other supported architectures are not included by default (the
  gate accepts `--platforms` for scoped diagnostics).
- The full compatibility run is optional. Supply external matrix reports
  when it is disabled. Windowed hardware benchmarks and production signing
  evidence must always come from separate runs. Missing evidence blocks
  promotion even when all rehearsal jobs succeed.
- Platform audit collection requires the platform load collector tooling:
  `strace`/`readelf` on Linux, dyld library logging and `/bin/ps` on macOS, and
  PowerShell/CIM process-module queries on Windows. Missing tools or unobserved
  helpers fail closed instead of producing an incomplete passing trace.
- The compatibility matrix and benchmark harnesses must emit complete evidence
  for every required platform; the gate also checks their runtime/platform
  binding, required audit evidence layers, smoke/rollback input digests and all
  required signing/tamper cases before allowing promotion.
- Scoped platform diagnostics still need the paired benchmark for size.
  The 50% stripped runtime objective is reported separately and does not
  block promotion by itself.
- Screenshot smoke checks need a usable GPU adapter. On Linux CI the workflow
  installs Mesa Lavapipe and sets `OXREACT_GPU_ADAPTER=software`; on a machine
  without a compatible Vulkan driver the reference screenshot fails truthfully
  (or `--no-gpu` marks the run incomplete and the gate blocks it).
- The rollback rehearsal operates on disposable fixture directories (and
  `.app`-shaped bundle directories on macOS) with atomic sibling rename swaps.
  Its ephemeral ML-DSA-65 rehearsal genuinely generates keys, signs artifacts,
  builds manifests, independently verifies signatures, rejects tampered
  artifact/manifest/signature/wrong-key/wrong-app/wrong-version/wrong-target
  inputs, installs verified v1, rejects a tampered v2 without touching v1,
  updates to v2 and rolls back to byte-identical v1. It does not exercise the
  real OS installer, network update download path, or macOS codesign
  verification; those remain separate platform/integration coverage. It never
  creates, stores or publishes production signatures.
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
node scripts/aot/release-audit.mjs collect --binary target/dist/oxreact-compact \
  --map target/aot/finish/catalog/full.map \
  --metadata target/aot/finish/catalog/metadata.json \
  --trace target/aot/finish/catalog/full-23264.json \
  --pack /tmp/oxrelease/fixtures/v1.oxpak --platform linux-x64 \
  --out /tmp/oxrelease/audit.json --timeout 120
node scripts/aot/release-gate.mjs --evidence-dir /tmp/oxrelease \
  --platforms linux-x64 --mode report --out /tmp/oxrelease/gate.json
```

For a fresh local audit trace rather than an existing trace, omit `--trace`
and provide `--metadata`/`--map`; `release-audit.mjs` invokes
`scripts/aot/loads-<platform>.mjs` with the fixture pack launch arguments. The
workflow validates the YAML shape through `tests/aot/release/workflow.test.mjs`
and runs the complete script test suite below.
