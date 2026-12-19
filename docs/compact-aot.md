# Experimental compact runtime

The opt-in desktop build packages React and the Oxreact DOM with QuickJS-ng.
V8 remains the default and the development engine. Compact builds never fall
back to V8. Linux is the primary validation platform. The release criteria are unmet.

## What runs today

| Milestone | Implemented | Remaining limit |
| --- | --- | --- |
| M0 | Six-fixture ledgers and paired startup, interaction, memory, pan and typing runs | Linux measurements miss performance budgets. The other platforms need paired workloads. |
| M1 | Shared document host contract and engine probes | Several realm, loader, clone and worker operations are still engine-specific. |
| M2 | Linux counter in a separate V8-free executable, with source and bytecode paths | Isolated Linux packaging and headless launch passed. The parser and original sources remain. |
| M3 | Unmodified React apps, Excalidraw traces and artifact rejection checks | Linux passed all 12 comparison lanes under the existing exceptions. Multi-window services and OS integration remain incomplete. |
| M4 | Capability analysis and audited selection of three templates | Developer tools and the optional UIIR receiver can be omitted. Web APIs remain available. |
| M5 | Control-flow analysis, partial tables, opt-in rewrite tests and bytecode comparisons | Rewrites require explicit opt-in. Dynamic expressions remain generic. |
| M6 | Validated journal templates, typed pools and equivalence checks across six recordings | Transport shrank by 44–68%. Selected plans cut validation time by 32–33% on virtual-list and 3% on Workbench. Excalidraw was flat. Matching stays off by default. |
| M7 | Standalone VM-free counter, keyed list and reducer with CLI selection | Three declared fixtures qualify. Other apps stay on React. |
| M8 | Manual CI workflow, three desktop installer rehearsals and a release gate | Offline replacement and rollback passed with disposable keys. Production signing and the network updater remain unverified. |

## Try a local preview

Start from a [prepared source checkout](../README.md#building-from-source).
The CLI and runtime need matching versions. Run these commands from the
repository root on Linux.

```sh
timeout 1800s cargo build --locked --profile dist -p oxreact-cli -p oxreact-compact
mkdir -p target/preview
timeout 300s target/dist/oxreact build apps/counter --no-installer \
  --runtime compact --explain --developer-hooks \
  --out "$PWD/target/preview/counter" --oxpak-out "$PWD/target/preview/counter.oxpak"
target/dist/oxreact inspect --dump-pack target/preview/counter.oxpak --json
timeout 30s target/preview/counter --headless --eval 'document.body.innerText'
timeout 30s target/preview/counter
```

Omit `--developer-hooks` to seal a normal app. With hooks enabled, the
application accepts local evaluation, trace files and alternate packs.
Use hooks only with trusted local inputs. Headless automation with
`--headless --test-control -` reads newline-delimited JSON-RPC requests
from the parent process over standard input and writes replies to standard
output. Pass `stdioControl: true` to `OxreactDriver.launch`. The compact
matrix requests this transport on macOS and Windows. On Linux, set
`OXREACT_CONTROL_STDIO=1` when running the compact matrix to exercise it.
The Linux socket transport requires an explicit path and verifies the
connecting user's credentials. For windowed control, enable developer
hooks and pass `--test-control -` without `--headless`. Both transports
support a subset of the reference driver's requests. V8 inspection and
Fast Refresh remain on the reference host.

| Command or flag | Behavior |
| --- | --- |
| `oxreact analyze <web-dist>` | Read the built web files, follow executable inputs and print schema 1 JSON. No app scripts run. |
| `build --runtime compact` | Require a compatible local QuickJS-ng template. Package eligible external modules as verified bytecode. |
| `--compact-source` | Keep the compact host and omit app bytecode for comparison. |
| `--strict-aot` | Report unresolved inputs. Even for a closed graph, building fails because the current runtime retains a parser. |
| `--experimental-precalculation` | Fold eligible closed expressions in packed modules and rebuild every URL alias. Reject a larger artifact or changed import table. |
| `--experimental-compiled-roots` | Try a declared VM-free local preview with `--developer-hooks --no-installer`. See [compiled roots](aot-roots.md). |
| `--no-precalculation` | Explicitly disable precalculation and UIIR. The default build leaves both off. |
| `--explain` | Write `target/oxreact/build-report.json` under the app project. |

The CLI looks beside itself for `oxreact-compact`. Set
`OXREACT_COMPACT_BIN` for an explicit template or `OXREACT_COMPACT_CATALOG`
for a local catalog. Choose one. Set `OXREACT_AOT_DIR` to relocate the
report and bytecode cache outside the web build. Never put the cache or
the report in the directory being packed.

### Native modules and desktop services

Applications with a configured Rust crate use a separate generated
`target/oxreact-compact-runtime` workspace. A matching runtime source
tree and Rust toolchain are required for these builds. For local testing,
point `OXREACT_SOURCE_DIR` at the checkout. The CLI checks the resolved
dependency graph for V8 and the V8 host. It also preserves prelude order
and enables only the modules listed by the app. The runtime validates
the pack before starting the native dispatcher.

Run `node tests/aot/native.mjs target/dist/oxreact target/aot/native-app`
to build a disposable application in all three compact modes. The fixture
checks prelude execution, a native command, denied access to a disabled
module and delivery of a canceled promise rejection to Rust.

Native-linked compact apps configure the local Rust panic reporter before
module setup. Use `app.crash_reports().pending()` to inspect records from
earlier runs and `acknowledge` to remove a reviewed record. Reports live
under the compact data directory, keyed by distribution identifier or
app name. Set `crashReports: false` in the app configuration to disable
recording. The native fixture triggers a recoverable panic, reads and
acknowledges it on the next launch, verifies removal on the third and
repeats with recording disabled. The standalone template does not enable
this reporter. OS fault monitoring and minidumps remain unsupported.

Desktop builds use the shared clipboard, file picker and external URL
backends. Linux test control uses an isolated clipboard and queued file
paths. A passing scripted run says nothing about permissions or portal
configuration on a particular desktop. A window accepts focus, title, zoom,
fullscreen, close and exit requests. Relaunch and production menu integration
remain unsupported.

## Reading a build report

Schema 1 identifies the compiler, input digest, module graph, unlinked
chunks and diagnostics. Use `edges` and `reasons` to trace retained APIs.
`capabilities` describes conservative **requirements**. It can include
features the experimental host still lacks. A computed property access
can retain whole families of APIs. Consult the measured compatibility results before choosing this preview.

`precalculation` describes analysis opportunities. `passes` records what
actually ran. `selectedRuntime` gives the template hash, byte count,
engine descriptor and execution mode. `runtimeSelection` records the
chosen image, developer tooling, selection reason and catalog verification.
The planner alone cannot verify an image. A direct template override has
no catalog verification even if its ABI marker matches. Compare
`artifactBytes`, `packBytes` and `outputBytes` separately. `compilerUs`
includes planning and bytecode preparation, excluding the web bundler.

The manifest in `/__oxreact_aot/` binds each module URL to source,
imports, artifact bytes and engine identity. Classic and inline scripts
can still run from source. The VM retains the parser and original
sources. Before loading an app bytecode record, it checks the target, ABI,
bounds and digests and compares the bytes with a fresh local compilation.
This extra work is intentional. A checksum alone cannot establish that
the VM may safely deserialize an arbitrary byte stream. Rebuild packages
after engine changes. Do not copy bytecode from another target. The
source path helps distinguish bytecode failures from engine differences.

The native build compiles built-in DOM modules once and embeds their
sources and bytecode in the executable. Only this private, immutable
table can skip recompilation. The loader checks the compiler descriptor
and validates the full table on first use. A cross build without a
matching native compiler supports source mode only. Application modules,
including lazy imports and workers, still require local verification.

### Map packaged stack frames back to source

Enable external source maps in the web bundler and retain the exact web
output and matching `--explain` report for each release. Capture the stack
from an application error, then run this command with those local files.

```sh
node scripts/aot/symbolicate.mjs apps/counter/dist \
  apps/counter/target/oxreact/build-report.json stack.txt
```

The tool checks each bundle and its adjacent `.map` against the report's
SHA-256 digests. It accepts ordinary version 3 maps, leaves unknown frames
unchanged and never downloads files. Compact precalculation preserves
source positions. Use the V8 development build for interactive debugging.

## Packaging and exclusion checks

The optional catalog is a trusted, local JSON file with nonempty
`revision` and `toolchain` strings and a `variants` array of image names.
Schema 1 supports `oxreact-compact` and `oxreact-compact-window`. Schema 2
also supports `oxreact-compact-uiir` and requires a boolean
`requireUiirReceiver`. Setting it to true requires developer hooks and a
receiver build. A trusted journal plan is still required to enable reuse.
See the [catalog example](../crates/oxreact-compiler/README.md).

Place each image and its `<name>.audit.json` beside the catalog. Use the
same Rust toolchain, target and lockfile for all images. Match Cargo
metadata to each build. For the window image use
`--manifest-path crates/oxreact-compact/Cargo.toml --no-default-features`.
For the receiver use `--features oxreact-compact/uiir`.

For each variant, link with a distinct map, copy the resulting binary
before building the next variant and capture a Linux load trace with
`strace`. The following commands audit the developer template after the counter
build above, using an ELF linker that supports `-Map`.

```sh
set -e
out="$PWD/target/preview/audit"
mkdir -p "$out"
timeout 1800s cargo rustc --locked --profile dist -p oxreact-compact \
  --bin oxreact-compact -- -C link-arg=-Wl,-Map="$out/full.map"
cp target/dist/oxreact-compact "$out/oxreact-compact"
cargo metadata --locked --format-version 1 > "$out/metadata.json"
timeout 90s node scripts/aot/loads-linux.mjs "$out/loads.json" \
  "$out/oxreact-compact" --pack target/preview/counter.oxpak --headless
node scripts/aot/audit.mjs --package oxreact-compact --milestone M4 \
  --metadata "$out/metadata.json" --binary "$out/oxreact-compact" \
  --map "$out/full.map" --trace "$out/loads.json" \
  --out "$out/oxreact-compact.audit.json"
```

Audit the actual packaged window separately on a desktop with a bounded
launch and close. The Linux collector covers threads of one process and
rejects unexpected helpers. A notices-only trace checks a template's
startup dependencies but cannot cover lazy loads in the renderer.
The catalog checks the selected image against its digest and fails on
missing audit layers. It does not authenticate the catalog publisher.
Only use a catalog from a trusted build.

## Reproduce comparisons

Build the V8 reference separately and point `OXREACT_RUNTIME_BIN` at it.
The fixture script prints its output directory on the first line. It
uses one web build per application for A (V8), B (compact source) and
C (compact bytecode where eligible). The empty shell has no app module
to compile. Use `--reuse-excalidraw` only with a prepared, unchanged
Excalidraw web build at the pinned submodule revision.

```sh
export OXREACT_COMPACT_BIN="$PWD/target/dist/oxreact-compact"
export OXREACT_BIN="$PWD/target/dist/oxreact"
export OXREACT_COMPACT_WORKERS=1
timeout 1200s node scripts/aot/fixtures.mjs --variants ABC --developer-hooks \
  --reuse-excalidraw >target/preview/fixtures.log
fixtures=$(head -1 target/preview/fixtures.log)
timeout 600s node tests/aot/packaged.mjs "$fixtures"
timeout 600s node scripts/aot/traces.mjs run --fixtures all \
  --engines chromium,v8,compact --variant C --compact-mode bytecode \
  --compact-bin "$OXREACT_COMPACT_BIN" --out target/preview/traces-C
timeout 1800s node scripts/aot/matrix.mjs run --runtime-kind compact \
  --runtime "$OXREACT_COMPACT_BIN" --oxreact-bin "$OXREACT_BIN" --variant C \
  --preset m8 --wpt-ui-jobs 4 --wpt-ui-shard-size 14 --wpt-ui-with-node \
  --timeout-ms 370000 --compare-committed-v8 \
  --accessibility target/preview/traces-C/accessibility.json \
  --out target/preview/matrix
```

For the B trace change the variant, mode and output directory together.
Use `tests/react-dom/runtime/run.mjs --react all --compact` with Node
for the upstream runtime cases. The native WPT and frame harnesses run
individual source packs on the selected binary. Run those lanes
separately from app bytecode comparisons. Use `scripts/aot/ledger.mjs`
for size attribution and `scripts/aot/benchmark.mjs` for timed pairs.
Each supports `--help`. Keep skipped, timed-out and unmeasured cases
visible in the results. A smoke pass cannot authorize promotion.

### Windowed benchmark displays

Windowed Linux workloads use a private nested Hyprland display for
interaction, memory, pan and typing. On macOS and Windows the same drivers
use the existing desktop. They select inherited control pipes for compact
and a local socket or named pipe for V8. Run these workloads on an idle
desktop with a hardware adapter. Keep the window on the same monitor
throughout a comparison. The benchmark never changes the desktop mode.

For a native 60 Hz display pass `--pan-hz 60 --typing-hz 60` to
`scripts/aot/benchmark.mjs run`. The default pan mode requests 180 Hz.
Interaction and memory require a nominal 60 Hz. Each native window logs
its monitor's launch refresh rate in millihertz. A missing or mismatched
mode invalidates the measurement. A 59.94 Hz mode counts as nominal
60 Hz. Startup samples record the observed rate and flag changes within
a series. The measurement describes the monitor at window creation.
It cannot detect a later monitor move or a change in variable refresh rate.

## Linux comparison

Measured on Linux x86-64 with the stripped `dist` profile, Rust 1.98.1,
Node 26.13.1 and Chromium 159.0.8154.6. The V8 reference is from
`d7b2ae4`. The compact runtime for the size table includes the clock fix in `1d03612`. The SHA-256 of
the reference template is
`16072f84ceb2c7f54d10a80d6e8d12feb2fbfa45a70a5685be921d96b30f688f`
and the full compact template is
`ee7582609383b047003a6f40ee4c5e537072b2dff789ceb5c84f3d6fa3b25abd`.
These are local comparisons on a development machine. A clean-machine
reproduction and paired measurements on other targets are still required.

### Runtime and whole executable bytes

The full runtime fell from 90,403,288 to **43,023,408 bytes** (52.41%).
Rebuilding the compact template produced an identical SHA-256. The
window-only template was 42,435,632 bytes. With identical counter packs,
removing developer tools reduced the executable from 43,794,192 to
43,208,464 bytes. This demonstrates a tooling reduction only.

The table uses the full template with hooks enabled for automation.
A is V8, B is compact source, C is compact with verified bytecode.
Linux installed sizes here count the single executable. Gzip level 9 is
a download estimate. There is no signed installer in these measurements.

| Fixture | A | B | C | A to C reduction | A gzip | C gzip |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Empty shell | 90,408,032 | 43,025,504 | 43,025,504 | 52.41% | 36,080,144 | 17,526,971 |
| Counter | 90,599,448 | 43,216,920 | 43,794,192 | 51.66% | 36,141,099 | 17,822,260 |
| Virtual list | 90,614,136 | 43,231,608 | 43,853,624 | 51.60% | 36,145,915 | 17,843,113 |
| shadcn | 90,741,424 | 43,358,896 | 44,296,544 | 51.18% | 36,184,763 | 18,011,306 |
| Workbench | 95,757,192 | 48,374,664 | 62,254,920 | 34.99% | 37,499,462 | 23,269,664 |
| Excalidraw | 112,274,992 | 64,892,464 | 82,350,432 | 26.65% | 52,262,591 | 39,881,771 |

The shell link maps attribute 28,895,155 reference bytes to V8 and
13,278,996 to ICU. The compact map attributes zero bytes to V8 and
128,627 to ICU. Compact still spends 10,443,310 bytes on platform code,
6,400,657 on GPU code and 5,258,813 on style. The ledger classifies
689,119 bytes as shared and 7,325,255 as unknown. Attribution is
approximate, especially with LTO. Only the measured image sizes establish
the total reduction. Retaining source and bytecode adds 17,457,968 bytes
to the Excalidraw pack compared with the compact source build.

Both compact templates passed the graph, image, import, link-map and
runtime load audits. A sealed counter launch under
headless Sway with software Vulkan showed 42 loaded modules,
one process and no helpers. These traces cover the tested paths. They do not prove the
absence of a dependency on every platform or in every configuration.

### Compatibility

The 12 Linux lanes of the M8 preset passed on this binary. Comparison
against the committed V8 baselines reported no new regressions. This
result includes existing exceptions and does not authorize a release.

- All 18 packaged smoke runs completed across six fixtures and three
  modes. Counter, conditional counter, virtual list and the interaction
  fixture passed 225 checks per engine in each compact mode. These trace
  comparisons use the updated V8 test host for live viewport changes.
  The size and startup comparisons use the original pinned V8 image.
- The unchanged Excalidraw submodule at
  `a2ec2889babf7d2295469c6d90ebe77fae57df84` matched all 20 Chromium
  interaction checkpoints. All 10 canonical scenes passed at the existing
  0.5% threshold, with a worst difference of 0.456%.
- The compact bytecode comparison passed Counter, TodoMVC, virtual list,
  shadcn, 14 library apps (131 checkpoints) and Workbench (20 checkpoints).
  The repository's report-only screenshot exceptions remain in effect.
  Workbench needs matching fonts. A separate run with isolated Liberation
  fonts changed terminal widths and matched only nine checkpoints.
- On `a94f410`, both runtime lanes passed 41/41 cases for React 19.0.0, 35/36 for
  18.3.1 and 42/42 for 19.3.1. The same React 18.3.1 text-component
  error-reporting case failed on both. This is a runtime subset of the
  upstream inventory.
- All 1,184 DOM WPT subtests passed. The native canvas lane passed all
  69 subtests across 66 files after sharing the bitmap decoder.
  Frame preview passed all nine checkpoints with system fonts, along
  with iframe reftests, menu and focus checks. Using isolated fonts
  changed the packaged screenshot.
  All 362 native UI files met their expectations, with 1,089 of 1,428
  individual subtests passing outright. Eight subtests in custom element
  registry and promise job tests that fail on V8 now have to pass on
  compact. The original V8 expectations are unchanged.
  The scrollbar lane matched the reference with 132/152 subtests and
  49/57 image pairs under the repository's known exceptions.
- The artifact matrix passed 17 negative cases. The release rehearsal
  passed 15 smoke checks and 26 rollback checks with disposable fixtures.
  A separate offline installation test launched Counter five times
  through the AppImage launcher. A damaged update was rejected, a valid
  upgrade, rollback and reinstall succeeded, and storage survived.
  [Isolated packaging and execution](aot-release.md#isolated-linux-packaging-and-launch)
  also passed twice on Linux with identical reports. The pipe-enabled
  developer template measured 43,048,752 bytes, an increase of 25,344
  bytes from the comparison build. The V8 audit found 13 loaded modules
  including the application, with no helpers. Neither rehearsal establishes
  production signing or network update behavior.

### Opt-in precalculation

Two builds from independent caches produced byte-identical packs for
each of the five nonempty fixtures. With the experimental flag, shadcn
applied 11 folds and saved 88 pack bytes. Excalidraw applied 1,668 folds
and saved 10,352 pack bytes. The other three apps kept generic code.
All packaged smoke comparisons passed with the same screenshot threshold.
This is limited evidence for a size reduction. No speedup is established.

### Measuring desktop process-tree RSS

Run the native rehearsal on the desktop being measured, from the repository
root with the usual Node dependencies installed.

```sh
node scripts/with-timeout.mjs 45 node --test tests/aot/benchmark/portable-rss.test.mjs
```

The live test faults in pages in a root, child and grandchild and checks both
descendant PIDs in the sampled results. It also checks a one-shot tree read.
Inspect the printed sample count, child bytes and peak source. A rehearsal
does not certify the application. Use the paired hardware run below with
`--workloads memory-warm,memory-cold --memory-pairs 10` for the memory
workloads alone. Use platform-native executable paths and omit the Linux
`--systemd-scope` flag on macOS and Windows. Cold results are report-only.
Headless diagnostics and Linux lavapipe remain excluded from promotion.

| Desktop | Prerequisites and accounting |
| --- | --- |
| Linux | Readable `/proc` task children and status files. Take the greater of the sampled tree and root VmHWM plus the largest simultaneous child sum. |
| macOS | System `/bin/ps` with PID, parent PID, RSS, state and start time visible. Convert RSS from KiB to bytes and use the largest sampled tree sum. No lifetime high-water correction is available from this collector. |
| Windows | Windows PowerShell 5.1, CimCmdlets access to local `Win32_Process`, and permission to read the root .NET Process counters. Use `WorkingSetSize` in bytes and the greater of the sampled tree and root `PeakWorkingSet64` plus the largest simultaneous child sum. |

The memory driver starts observing when the launch driver returns the runtime
PID. In a windowed run the shell has already mounted. Each snapshot sums the
root and all reachable live descendants. Shared pages may count in multiple
processes. A child that exits or loses its parent before a snapshot can be
missed, as can a brief spike between readings or before observation starts.
The root lifetime counter can cover earlier spikes on Linux and Windows.
Combining root and child maxima can overestimate a simultaneous peak. Compare
builds on the same desktop. Keep heap and GPU allocation diagnostics separate.

Both portable collectors target a 100 ms interval, run outside the measured
tree and allow one outstanding read. Each phase also requests a fresh sample.
A query has a five-second deadline. The Windows observer reuses one local
PowerShell process and shuts down on EOF. The driver's `summary.json`
records `samples`, `observedChildPids` and `residency`, including the collector,
largest completion gap, skipped intervals, peak source and the measured tree
and child peaks with their PIDs and times relative to sampler start. Slow
queries can widen the effective interval. Process creation times help detect
PID reuse, with second precision on macOS. A failed observer, lost runtime,
unreadable required counters or inconsistent evidence invalidates the run.

### Canvas history and process memory

The Linux headless diagnostic drives Excalidraw through drawing, ten
canonical scenes and a pan over 1,000 elements. Repeat with a fresh
output directory each time. Use the fixtures and environment from above.

```sh
for variant in A C; do
  timeout 240s node scripts/aot/benchmark-memory-driver.mjs \
    "$fixtures/excalidraw/$variant/excalidraw" \
    "target/preview/memory-$variant" --headless-rss
done
```

Peak process-tree RSS in MiB, sampled every 100 ms with the root
process high-water mark included, varied between runs.

| Build | First run | Repeat |
| --- | ---: | ---: |
| V8 at `d7b2ae4` | 500.1 | 370.3 |
| Compact bytecode at `a94f410` | 2,691.6 | — |
| Compact bytecode at `72efe75` | 428.4 | 395.3 |

A native heap profile attributed over 2 GiB to canvas pixels read back
from the GPU. The compact compositor retained old versions after replacing
the frame that could display them. It now retires buffers at the adopted
frame's resource sequence. A synchronous read may advance the GPU past
that sequence without invalidating the currently displayed frame.
The compact host also batches adjacent writes when the compositor can
consume the entire frame and submits GPU-backed headless frames before
acknowledging presentation.

These diagnostic runs straddle the 416 MiB target. They are excluded
from the windowed memory gate. The measured reduction resolves the
large buildup, but the sample count and run conditions cannot establish
a memory advantage over V8.

### Startup and promotion

To reproduce the full interleaved workload on a Linux hardware adapter,
use the fixtures above in a desktop session with a systemd user scope.
The benchmark writes the raw samples and report even for a failed gate.
Use a fresh output directory on each run.

```bash
pairs=()
for app in counter virtual-list excalidraw; do
  pairs+=(--fixture-baseline "$app=$fixtures/$app/A/$app")
  pairs+=(--fixture-candidate "$app=$fixtures/$app/C/$app")
done
timeout 3900s node scripts/aot/benchmark.mjs run \
  --baseline "$fixtures/excalidraw/A/excalidraw" \
  --baseline-runtime "$OXREACT_RUNTIME_BIN" --baseline-variant A \
  --candidate "$fixtures/excalidraw/C/excalidraw" \
  --candidate-runtime "$OXREACT_COMPACT_BIN" --candidate-variant C \
  "${pairs[@]}" --systemd-scope --adapter hardware --workloads all \
  --pairs 10 --interaction-pairs 10 --memory-pairs 10 \
  --pan-runs 10 --typing-runs 10 --out target/preview/workloads
```

The first three rows use `a94f410`, before the canvas lifetime fix.
The final row uses `72efe75` after the compatibility runs finished.
Each row is a separate interleaved Excalidraw run with 10 cold and 10
warm pairs, measuring time to first presentation on the hardware adapter.
Other test jobs were active during some runs. The second bytecode run
checks the direction of the result after the noisier first run.

| Comparison | V8 cold median | Compact cold median | V8 warm median | Compact warm median |
| --- | ---: | ---: | ---: | ---: |
| Source | 319.64 ms | 849.05 ms | 148.25 ms | 398.67 ms |
| Bytecode | 352.50 ms | 1,182.31 ms | 130.67 ms | 595.03 ms |
| Bytecode repeat | 308.60 ms | 1,025.42 ms | 125.02 ms | 580.49 ms |
| Bytecode after canvas fix | 307.50 ms | 1,008.68 ms | 125.14 ms | 586.64 ms |

The 5% relative startup budget failed in every comparison. Median peak
process-tree RSS during the final cold run was 404.9 MiB for compact
and 265.6 MiB for V8. Startup RSS is distinct from the full workload
memory gate.

### Paired desktop workloads

A separate hardware run with a 41,344,336-byte compact template used
the same pinned V8 runtime. The packaged Excalidraw images had SHA-256
prefixes `c402625faebf` (A) and `1ca3f06c900a` (C). This intermediate
build predates further desktop and compiler changes. These measurements
describe those binaries only. Concurrent development may add noise.

| Workload | Samples per engine | V8 | Compact bytecode |
| --- | ---: | ---: | ---: |
| Cold first presentation, median | 10 | 336.20 ms | 1,039.84 ms |
| Warm first presentation, median | 10 | 136.21 ms | 558.57 ms |
| Cold first working interaction, median | 5 | 774.19 ms | 1,176.15 ms |
| Warm first working interaction, median | 5 | 309.01 ms | 731.12 ms |
| Cold peak process-tree RSS, median | 10 | 414.5 MiB | 557.5 MiB |
| Warm peak process-tree RSS, median | 10 | 360.2 MiB | 388.6 MiB |
| Pan on-time frames, worst run | 3 | 99.67% | 88.00% |
| Excalidraw input to presentation, p95 | 300 keys | 33.1 ms | 35.2 ms |

First presentation and typing met the absolute time limits. Cold memory
exceeded the 416 MiB reference and is reported separately. The worst
pan failed the absolute limit. The relative startup and
warm memory comparisons also failed. The typing and pan confidence
intervals crossed the relative limits. The compact runtime was 54.27%
smaller in this run and the complete Excalidraw image fell from
112,274,992 to 80,671,072 bytes. The runtime still verifies its bytecode
against local compilation at startup. These results keep V8 as the
release path.

### Repeat on a larger host build

A later hardware run used a 43,019,184-byte compact template, before the
observer clock correction in the size table. The [per-pair samples](../tests/aot/benchmark/results/linux-x64.json)
identify the executable and runtime digests, machine, fonts, trial order
and individual key latencies. Development continued during this run. The
two executables were fixed for the duration of the measurements.

| Workload | Samples per engine | V8 | Compact bytecode |
| --- | ---: | ---: | ---: |
| Cold first presentation, median | 10 | 346.64 ms | 1,071.82 ms |
| Warm first presentation, median | 10 | 141.01 ms | 577.21 ms |
| Cold first working interaction, median | 5 | 862.02 ms | 1,256.72 ms |
| Warm first working interaction, median | 5 | 314.54 ms | 745.57 ms |
| Cold peak process-tree RSS, median | 10 | 417.2 MiB | 564.7 MiB |
| Warm peak process-tree RSS, median | 10 | 355.4 MiB | 386.0 MiB |
| Pan on-time frames, worst run | 3 | 99.67% | 98.67% |
| Excalidraw input to presentation, p95 | 300 keys | 32.1 ms | 32.2 ms |

The repeat cleared the absolute pan threshold but its relative confidence
interval crossed the one-percentage-point limit. The typing interval also
crossed its relative limit. Cold startup was 209% slower, warm startup
309% slower and warm memory 8.61% higher. Both cold memory measurements
exceeded the 416 MiB reference. Cold memory is report-only. The pinned V8
host predates the per-frame GPU upload counters, so those comparisons
require a separate instrumented reference. Keep promotion blocked.

### Instrumented Linux comparison

The [paired samples with GPU counters](../tests/aot/benchmark/results/linux-x64-instrumented.json)
use a 90,509,784-byte V8 reference and a 43,023,408-byte compact runtime
on the same hardware. The harness matched the executable and runtime
digests to the paired build evidence. All six complete applications
shrank. Excalidraw went from 112,381,488 to 82,350,432 bytes.
The Windows and macOS CI checks do not measure these hardware workloads.

| Workload | Samples per engine | Instrumented V8 | Compact bytecode |
| --- | ---: | ---: | ---: |
| Cold first presentation, median | 10 | 331.65 ms | 990.39 ms |
| Warm first presentation, median | 10 | 139.16 ms | 539.81 ms |
| Cold first working interaction, median | 5 | 830.03 ms | 1,224.74 ms |
| Warm first working interaction, median | 5 | 309.27 ms | 736.84 ms |
| Cold peak process-tree RSS, median | 10 | 429.1 MiB | 565.6 MiB |
| Warm peak process-tree RSS, median | 10 | 353.7 MiB | 385.5 MiB |
| Pan on-time frames, worst run | 3 | 100% | 95% |
| Excalidraw input to presentation, p95 | 300 keys | 36.1 ms | 28.5 ms |
| Pan upload bytes per frame, p95 | 3 runs | 77,008 | 77,008 |
| Excalidraw typing upload bytes per frame, p95 | 3 runs | 150,320 | 150,086 |

GPU counters measure buffer and texture payloads submitted by Oxreact.
They exclude driver allocations and physical bus traffic. The three pan
runs per engine covered 900 V8 and 898 compact frames in total.
The compact host missed 18 frame deadlines. Its three paired changes in
on-time frames were −0.33, −5.00 and −0.67 percentage points. Three pairs
cannot establish a 95% interval for the population median. Typing
dispersion was also too high for a relative verdict. The reproduction
command now requests ten independent pairs for each workload.
Both startup medians and the 9% increase in warm peak memory failed
the relative gates. All absolute gates passed, with cold peak RSS
above the reference and recorded separately. This snapshot predates the
subsequent controller, realm and embedded-module changes.

### Integrated Linux rehearsal

At `4010764` all 18 packaged launches passed, including the Workbench
diff and the Excalidraw drawing and reopen checks. Both compact modes
passed the Chromium and V8 interaction traces. The three audited templates
used the same Counter pack. Their measured sizes include the optional
receiver only where indicated.

| Template | Runtime bytes | Counter bytes |
| --- | ---: | ---: |
| Window only | 42,486,736 | 43,257,616 |
| Developer tools | 43,106,128 | 43,876,112 |
| Developer tools and UIIR receiver | 43,233,008 | 44,003,088 |

The window-only package launched in an isolated Wayland session. Its
audit saw one process and zero helpers. The two developer images ran the
Counter trace. Selecting the receiver does not install a journal plan.
In the separate [UIIR replay](aot-uiir.md), the guarded decoder matched
plain journal records and mirror state across 2,819 frames.

The [stack-policy tests](aot-stack-policy.md) reproduce a difference in
strict function visibility. QuickJS-ng can hand a callee a caller that V8
hides. The compact CLI keeps closed-call propagation disabled to preserve
the result of calls with arguments the compiler could not see.

### Linux image lifetime and compatibility

At `28e6092` all 12 compatibility lanes passed on Linux x64. The compact
host now keeps an image with pending load or error handlers alive until
the request finishes or is retired. Previously, collection of a detached
image left a placeholder in Excalidraw. In scene 08 the difference fell
from 59,167 pixels to 2,780 out of 1,024,000. All 20 interaction checkpoints
and 10 scenes passed unchanged. The largest difference was 4,672 pixels
in scene 10, or 0.45625% against the 0.5% limit.

The source and bytecode runs each passed 225 assertions per engine on
Chromium, V8 and QuickJS-ng. The React inventory recorded 1,521 passes
and 119 existing exclusions. DOM passed all 1,184 checks and canvas
passed all 69. Native UI met expectations in 362 files, with 4,254 of
4,631 subtests passing outright. This run includes the two popover
invoker suites as required passes on compact. Scrollbars passed 132 of
152 checks and 49 of 57 image pairs. All 308 tracked result files
remained unchanged.

### Ten paired Linux hardware runs

The [hardware samples from `28e6092`](../tests/aot/benchmark/results/linux-x64-28e6092.json)
match the release evidence for the V8 and compact executable and runtime
digests. The stripped runtime shrank from 90,542,552 to 43,106,128 bytes
(52.39%). Packaged Excalidraw shrank from 112,414,256 to 82,432,352 bytes
(26.67%). All six complete packages were smaller.

| Excalidraw workload | V8 source | Compact bytecode |
| --- | ---: | ---: |
| Cold first presentation, median | 315.33 ms | 948.46 ms |
| Warm first presentation, median | 132.32 ms | 519.82 ms |
| Cold first working interaction, median | 766.42 ms | 1,112.45 ms |
| Warm first working interaction, median | 300.29 ms | 669.80 ms |
| Cold peak process-tree RSS, median | 454.6 MiB | 513.7 MiB |
| Warm peak process-tree RSS, median | 401.4 MiB | 347.0 MiB |
| Pan frames on time, worst run | 99.67% | 94.33% |
| Pan frames on time, median | 100% | 98.67% |
| Input to presentation, p95 of 1,000 keys | 33.8 ms | 32.5 ms |

Warm memory passed both gates. The approximate 95% paired bootstrap
interval for the change in medians was −17.05% to −12.24%. Cold RSS
exceeded 416 MiB for both engines and remains report-only. Both compact
startup medians were below 1,500 ms and exceeded the relative 5% budget.
Warm document startup through first commit took 383.49 ms on compact
and 105.61 ms on V8. Startup stages can overlap.

Compact missed 81 pan deadlines across ten runs, compared with one on V8.
The worst run missed the absolute 95% target. The paired interval of
−5.67 to −0.50 percentage points crossed the relative one-point limit.
Both typing p95 values passed the 50 ms threshold. Key latency varied too
much for a conclusive relative result. These failures and uncertainties
keep promotion blocked.

### Startup, pan and memory after scheduling changes

Two more runs used ten pairs per workload on the same Linux x64 host
with a GeForce RTX 5070. The [first run](../tests/aot/benchmark/results/linux-x64-7d14844.json)
at `7d14844` used a bounded queue of two verification workers, overlapped
verification with renderer setup and delivered pending input before the
next tick. The [repeat](../tests/aot/benchmark/results/linux-x64-1dd78c1.json)
at `1dd78c1` used the stricter harness committed as `b7e72d7`. The
runtime and application digests matched their respective build reports.
Both checkouts contained the local roadmap. The repeat also contained
the three harness changes while collecting samples.

| Excalidraw workload | First V8 | First compact | Repeat V8 | Repeat compact |
| --- | ---: | ---: | ---: | ---: |
| Cold first presentation, median | 309.06 ms | 721.82 ms | 309.68 ms | 721.96 ms |
| Warm first presentation, median | 125.57 ms | 334.73 ms | 127.75 ms | 334.27 ms |
| Cold working interaction, median | 777.53 ms | 880.01 ms | 755.14 ms | 880.31 ms |
| Warm working interaction, median | 296.72 ms | 453.10 ms | 298.22 ms | 466.35 ms |
| Cold peak tree RSS, median | 467.1 MiB | 515.5 MiB | 466.4 MiB | 517.9 MiB |
| Warm peak tree RSS, median | 411.3 MiB | 337.9 MiB | 410.0 MiB | 343.4 MiB |
| On-time pan frames, worst run | 99.33% | 99.33% | 99.67% | 99.00% |
| On-time pan frames, median | 100% | 99.50% | 100% | 99.67% |
| Input to presentation, p95 of 1,000 keys | 35.2 ms | 19.7 ms | 36.3 ms | 19.5 ms |

The first run used automatic adapter selection for compact startup. Its
working interaction check verified the click effect but could overlook a
presentation timeout. The repeat requested hardware for all 40 startup
samples and received a numeric frame acknowledgement for all 40 clicks.
A missing device-selection log leaves the observed adapter type unknown.
The repeat measured a 90,563,032 to 43,168,208 byte runtime reduction
and a 112,434,736 to 82,497,888 byte packaged Excalidraw reduction.

The repeat passed the absolute budgets and the relative pan and warm
memory checks. Compact missed 15 of 3,000 pan deadlines against two
for V8. Both exceeded 416 MiB in the separate cold memory measurement.
Typing dispersion left the relative check inconclusive. Cold and warm
startup exceeded the 5% relative budget by wide margins.

First presentation and working interaction capture different costs.
On the first run, median cold time in the first renderer latch was
0.31 ms for V8 and 271.33 ms for compact. Separate memory traces placed
the large GPU cost on V8's second submission and compact's first.
These traces do not establish which pixels appeared at startup. Even
subtracting the entire compact latch from each cold startup sample
would leave a 449.18 ms median against a 324.51 ms limit. Warm compact
verification and document startup took 148.16 and 152.15 ms respectively,
each above the 131.84 ms limit. The comparison retains all these costs.

### Application-specific native verification experiment

An isolated build based on `b7e72d7` compiled the unchanged Excalidraw
modules into a private native table. It checked the pack against that
table and gave the VM only the immutable compiler output. Ordinary
prebuilt runtimes continue recompiling and comparing external bytecode
locally.

The [software rendering samples](../tests/aot/benchmark/results/native-app-pinning-b7e72d7.json)
use Linux x64, Vulkan llvmpipe and a 1280 × 800 viewport. Each cache
condition has twelve matched sets of three launches. The variants are
the earlier `1dd78c1` executable (`merged`), the isolated control
(`base`) and its application-specific build (`pinned`). All six launch
orders occurred twice. Pair zero contains three warmup runs, excluded
from the medians. Times are milliseconds and peak RSS is in MiB.
All 75 first screenshots had the same SHA-256.

| Median | Control cold | Pinned cold | Control warm | Pinned warm |
| --- | ---: | ---: | ---: | ---: |
| Application verification | 148.01 | 27.65 | 155.59 | 29.25 |
| Document open through first commit | 285.83 | 168.23 | 295.63 | 173.39 |
| Whole software-rendered process | 2,649.59 | 2,565.59 | 607.48 | 477.19 |

The specialized executable grew from 82,497,888 to 107,991,392 bytes
because it kept the 39,326,016-byte pack and added native copies of its
compiled modules. It would also require a native build per application.
The design remains outside the runtime catalog. This headless experiment
measures the cost of verification. A windowed hardware run would be
needed to establish any effect on first presentation.

### Desktop CI rehearsal

The [first full three-platform run](https://github.com/project-oxreact/oxreact/actions/runs/50489802904)
passed the V8 exclusion audits and disposable installer checks for Linux
x64, macOS arm64 and Windows x64. The installed Counter kept its data
through failed update, upgrade, rollback and reinstall. The run failed
the release criteria. Windows software rendering timed out on Workbench
and Excalidraw. Chromium image comparisons diverged on each platform.
The macOS and Windows matrix jobs timed out before saving a report.

All six fixtures were smaller in C than in A on all three platforms.
The [size report](../tests/aot/ledger/desktop-size.report.json) covers 54
builds, including apps that failed to launch. These Excalidraw totals
include the executable and pack. The macOS pack ships separately, and
the totals exclude unmeasured bundle metadata.

| Platform | V8 source (A), bytes | Compact bytecode (C), bytes | Reduction |
| --- | ---: | ---: | ---: |
| Linux x64 | 112,373,296 | 82,231,648 | 26.82% |
| macOS arm64 | 99,637,600 | 72,084,464 | 27.65% |
| Windows x64 | 109,551,152 | 79,294,816 | 27.62% |

Current fixture manifests also record every installed file, including
macOS bundle metadata and the split pack. The compressed download estimate
adds the raw DEFLATE level 1 sizes of individual files. It excludes
archive headers, installer logic and transport overhead. Keep it separate
from actual installer sizes and the gzip-9 ledger. To compare three
downloaded platform directories, each containing `evidence.json`,
`installation.json` and `apps/fixtures.json`, run

```sh
node scripts/aot/desktop-size.mjs --evidence-dir target/aot-release \
  --out target/aot-release/desktop-size.json
```

The report recognizes the earlier Windows CRLF lockfile for comparison.
Release verification requires byte equality. Checkouts now pin LF.

The headless Windows comparisons now use the Vulkan software renderer in
the workspace's pinned Playwright Chromium build. A [Windows probe](https://github.com/project-oxreact/oxreact/actions/runs/50509106090)
checked the temporary driver registration, launched the earlier Counter
binary by digest, captured a screenshot and verified cleanup. The driver
is selected after the native audit. No Chromium files are added to the app.
See the [font diagnostics](aot-fonts.md) for face and rasterization checks.
Linux comparisons select Liberation Sans and slight hinting for consistent
metrics. The local frame-preview check then matched all nine checkpoints
and its screenshot differed on 1,045 of 480,000 pixels (0.218%).

### Complete desktop distributions

The [second three-platform run](https://github.com/project-oxreact/oxreact/actions/runs/50512456292)
at `87fe3c6` completed all 18 packaged launches per platform and the
Windows WARP replay. All three V8 exclusion audits passed. The Linux
AppImage, macOS disk image and Windows per-user NSIS tests installed,
upgraded, rolled back and reinstalled Counter using disposable keys.
The [distribution report](../tests/aot/ledger/desktop-size-87fe3c6.report.json)
covers 54 packages across six fixtures. Each fixture was smaller in C
than in A on every platform, both installed and in the compression proxy.

| Excalidraw | Installed A, bytes | Installed C, bytes | DEFLATE proxy A, bytes | DEFLATE proxy C, bytes |
| --- | ---: | ---: | ---: | ---: |
| Linux x64 | 112,401,968 | 82,288,992 | 55,607,454 | 42,261,920 |
| macOS arm64 | 100,387,071 | 72,850,895 | 50,073,531 | 38,476,559 |
| Windows x64 | 109,575,728 | 79,364,448 | 53,618,571 | 40,294,212 |

The macOS compact total includes 732,799 bytes of ancillary files. The
runtime alone shrank by 52.55% on Linux, 57.86% on macOS and 54.35% on
Windows. These measurements describe the tested binaries. To reproduce
the historical report, pass `--repo-root` with a checkout of `87fe3c6`
to the command above. The release gate always uses current lockfiles.

All three compatibility matrices completed. They reported stale expected
failures, a collected image and visual differences with Chromium. A
[subsequent macOS check](https://github.com/project-oxreact/oxreact/actions/runs/50519174243)
passed both native font tests, the Canvas coverage test and 225 assertions
per engine in both modes. This check covers the four trace fixtures.
The full application matrix is a separate requirement.

### Native interaction and scene checks

The [full rehearsal](https://github.com/project-oxreact/oxreact/actions/runs/50524830441)
passed all Linux lanes, both Windows DX12 WARP replays, both trace
modes on each desktop, and the installer, rollback and V8 exclusion
checks. All six installed fixtures shrank on every platform. Runtime
reductions were 52.48% on Linux, 57.78% on macOS and 54.28% on Windows.
Windows still failed fixed-position scrollbar geometry, shadcn and five
Excalidraw scenes.

The [focused macOS follow-up](https://github.com/project-oxreact/oxreact/actions/runs/50530999071)
passed shadcn's nine DOM checks and three screenshots, frame-menu and
focus checks, the fixed-position scrollbar pair and both trace modes.
The three shadcn screenshots differed by 340, 384 and 447 pixels against
the 2,400-pixel limit. All 20 unmodified Excalidraw interactions passed.
Separate Canvas2D and Core Graphics glyph coverage improved the
[scene results](../tests/aot/benchmark/results/macos-scenes-50530999071.json)
from three to five passes against the ten canonical references. In that
file, `gate` compares compact with the pinned reference, `host` compares
compact with macOS Chromium, and `browser` compares the two browsers.
Eight scenes matched macOS Chromium within tolerance. macOS Chromium
itself exceeded the canonical 5,120-pixel limit on the text-only scene
with 7,455 differing pixels. The release check still uses all ten
canonical references with the original tolerance.

### Structured clone and dedicated workers

The experimental runtime shares one data format across windows, workers and
IndexedDB. In-process clones copy buffers directly. Worker and storage records
use JSON with numbered references and base64 bytes. Only the receiving realm
constructs objects. A sender validates the transfer list before visiting
properties and snapshots transferred bytes after getters have run. A clone
failure or a refused worker queue entry leaves attached buffers with the
sender. The worker queue still has a 64 MiB encoded byte budget.

A Linux headless run with an empty pack gave these results on 29 checks.
The probes cover same-origin frames, aliases and cycles, getters, transfer
order, boxed primitives, errors, Blob and File, unsupported values, and a
dedicated worker that echoes a graph and reports detachment.

| Host | Checks passed |
| --- | ---: |
| Chromium 159.0.8154.6 | 29 |
| V8 before the worker entry fix | 27 |
| V8 after the worker entry fix | 29 |
| Compact before this change | 12 |
| Compact with the shared codec | 29 |

The default probe revokes the Blob URL immediately after worker
construction. Earlier V8 builds attempted to fetch it on the worker
thread and missed both replies. Retaining the URL restored all 29 checks.
V8 now captures just the authorized entry bytes during construction.
Later imports and new workers consult the live registry. All 29 checks
passed in three immediate-revocation trials and with `--retain-url`.
The probe uses synthetic data and prints only check names and booleans.

To repeat with the developer tools enabled, set `CLI`, `REFERENCE` and
`COMPACT` to the three executables and use the repository's pinned Chromium.
The V8 reference uses a local test-control socket. Compact uses stdio.

```sh
mkdir -p target/clone-web
printf '<!doctype html><body></body>\n' >target/clone-web/index.html
timeout 15s "$CLI" pack target/clone-web --out target/clone.oxpak
probe=crates/oxreact-compact/tests/clone-proof.mjs
timeout 40s node "$probe" chromium
timeout 40s node "$probe" reference "$REFERENCE" target/clone.oxpak
timeout 40s node "$probe" compact "$COMPACT" target/clone.oxpak
timeout 40s node "$probe" reference "$REFERENCE" target/clone.oxpak --retain-url
```

This is a focused comparison. MessagePort transfer, shared memory and
resizable buffer semantics remain outside the measured support. Copies of
resizable buffers have fixed lengths. Unusual prototype changes can defeat
built-in recognition. Error stack strings and diagnostic messages vary with
the VM. Encoding rejects a new object beyond 512 nested objects or earlier
if the VM reaches its stack limit. Decoding links records iteratively and
accepts the existing compact storage format. The wire format is private
and offers no interchange with V8 snapshots.

## Support and rollout

QuickJS-ng is the working experimental backend. The small semantic probe
found 12/12 on V8, 9/12 on QuickJS-ng and 10/12 with dedicated workers
enabled. Date/time internationalization and WebAssembly remain gaps.
The installed JavaScriptCore shell with JIT disabled passed 10/12 and
missed the worker and stack checks. That shell comparison does not
establish embedding, distribution cost or platform support.

The [ICU4X date and time probe](aot-intl.md) matched 245 of 282 cases
against Chromium, Node and Oxreact's V8 reference. The stripped Linux
prototype added 536,272 bytes over the decimal-only control. Its Gregorian
UTC coverage leaves enough differences to keep the API disabled.

A [standalone WebAssembly probe](aot-wasm.md) matched 27 observations
against V8 in Node and Oxreact. The stripped Linux interpreter build added
1,279,616 bytes over the matching probe control. It covers a restricted
set of i32 calls and private memory. The compact app runtime still ships
without WebAssembly.

The compact runtime supports related iframe realms, native calls and
preludes. It allocates frame contexts on demand under the runtime lock.
Each document tree supports up to 64 live or pending frames. The next
creation throws a RangeError until a frame detaches. The private QuickJS
constructor requires review when upgrading rquickjs. The compact runtime
still lacks full structured clone parity,
multi-window support, native fault monitoring and the production updater.
Keep V8 for applications requiring these features. Recover by reinstalling the
last known-good signed release and rebuilding incompatible packages.

- [Engine boundary and V8 inventory](aot-engine.md)
- [Precalculation and rejection reasons](aot-precalculation.md)
- [UIIR shadow comparison](aot-uiir.md)
- [Compiler-owned roots](aot-roots.md)
- [Release rehearsal and evidence requirements](aot-release.md)
