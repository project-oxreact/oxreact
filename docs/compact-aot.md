# Experimental compact runtime

The opt-in desktop build packages React and the Oxreact DOM with QuickJS-ng.
V8 remains the default and the development engine. Compact builds never fall
back to V8. Linux is the primary validation platform. The release criteria are unmet.

## What runs today

| Milestone | Implemented | Remaining limit |
| --- | --- | --- |
| M0 | Six-fixture ledgers and paired startup, interaction, memory, pan and typing runs | Linux measurements miss performance budgets. The other platforms need paired workloads. |
| M1 | Shared document host contract and engine probes | Several realm, loader, clone and worker operations are still engine-specific. |
| M2 | Linux counter in a separate V8-free executable, with source and bytecode paths | The parser and original sources remain. Clean-machine verification is outstanding. |
| M3 | Unmodified React apps, Excalidraw traces and artifact rejection checks | The remaining UI cases, multi-window services and OS integration need more work. |
| M4 | Capability analysis and audited selection of two templates | Only developer tooling is pruned. |
| M5 | Constant analysis, opt-in rewrite tests and bytecode comparisons | Rewrites require explicit opt-in. Dynamic expressions remain generic. |
| M6 | Validated journal templates, typed pools and equivalence checks across six recordings | Transport shrank by 44–68%. Planned validation sped up virtual list and slowed down Excalidraw. Matching stays off by default. |
| M7 | Standalone VM-free counter and keyed list with CLI selection | Only two declared fixtures qualify. Other apps stay on React. |
| M8 | Manual CI workflow, Linux smoke tests, rollback rehearsal and a release gate | The gate blocks promotion. Production signing, installation and updates remain unverified. |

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
Use hooks only with trusted local inputs. The Linux headless test socket
requires an explicit path and checks the connecting user's credentials.
It implements a subset of the reference driver's requests. Windowed
automation, V8 inspection, Fast Refresh and the complete source-map
debugging workflow remain on the reference host.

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
sources. Before loading a bytecode record, it checks the target, ABI,
bounds and digests and compares the bytes with a fresh local compilation.
This extra work is intentional. A checksum alone cannot establish that
the VM may safely deserialize an arbitrary byte stream. Rebuild packages
after engine changes. Do not copy bytecode from another target. The
source path helps distinguish bytecode failures from engine differences.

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

The optional catalog is a trusted, local JSON file. It has schema 1,
nonempty `revision` and `toolchain` strings and a `variants` array of
image names. Supported names are `oxreact-compact` and
`oxreact-compact-window`. Place each image and its
`<name>.audit.json` beside the catalog. The window build uses
`--no-default-features`. Both images retain the same application-facing
implementation. Only the larger one includes developer tooling.

Use the same Rust toolchain, target and lockfile for both images.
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
  --preset m8 \
  --lanes excalidraw,negatives,react-apps,interactive-apps,library-apps,workbench,frames,wpt-dom \
  --react-apps counter,todomvc --run-excalidraw-e2e --run-excalidraw-scenes \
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

## Linux comparison

Measured on Linux x86-64 with the stripped `dist` profile, Rust 1.98.1,
Node 26.13.1 and Chromium 159.0.8154.6. The V8 reference is from
`d7b2ae4`. The compact runtime for the size table is at `72efe75`. The SHA-256 of
the reference template is
`16072f84ceb2c7f54d10a80d6e8d12feb2fbfa45a70a5685be921d96b30f688f`
and the full compact template is
`f4c9d5d0578e7958f945664910607d019c082eeb96a182f0eee64ae43a2e80f7`.
These are local comparisons on a development machine. A clean-machine
reproduction and paired measurements on other targets are still required.

### Runtime and whole executable bytes

The full runtime fell from 90,403,288 to **40,941,376 bytes** (54.71%).
The window-only template was 40,541,632 bytes. With identical counter
packs, removing developer tools reduced the executable from 41,713,424
to 41,312,016 bytes. The sealed Excalidraw executable measured 79,868,256
bytes with the same pack as the developer build. This demonstrates a
tooling reduction only.

The table uses the full template with hooks enabled for automation.
A is V8, B is compact source, C is compact with verified bytecode.
Linux installed sizes here count the single executable. Gzip level 9 is
a download estimate. There is no signed installer in these measurements.

| Fixture | A | B | C | A to C reduction | A gzip | C gzip |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Empty shell | 90,408,032 | 40,944,736 | 40,944,736 | 54.71% | 36,080,144 | 16,702,123 |
| Counter | 90,599,448 | 41,136,152 | 41,713,424 | 53.96% | 36,141,099 | 16,997,711 |
| Virtual list | 90,614,136 | 41,150,840 | 41,772,856 | 53.90% | 36,145,915 | 17,018,384 |
| shadcn | 90,741,424 | 41,278,128 | 42,215,776 | 53.48% | 36,184,763 | 17,186,666 |
| Workbench | 95,757,192 | 46,293,896 | 60,174,152 | 37.16% | 37,499,462 | 22,444,865 |
| Excalidraw | 112,274,992 | 62,811,696 | 80,269,664 | 28.51% | 52,262,591 | 39,058,106 |

The shell link maps attribute 28,895,155 reference bytes to V8 and
13,278,996 to ICU. The compact map attributes zero bytes to V8 and
128,627 to ICU. Compact still spends 9,422,719 bytes on platform code,
6,389,687 on GPU code and 5,258,813 on style. The ledger classifies
675,956 bytes as shared and 6,682,076 as unknown. Attribution is
approximate, especially with LTO. Only the measured image sizes establish
the total reduction. Retaining source and bytecode adds 17,457,968 bytes
to the Excalidraw pack compared with the compact source build.

Both compact templates passed the graph, image, import, link-map and
runtime load audits. Separate sealed counter and Excalidraw launches
under headless Sway with software Vulkan each showed 42 loaded modules,
one process and no helpers. These traces cover the tested paths. They do not prove the
absence of a dependency on every platform or in every configuration.

### Compatibility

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
  A later Linux run passed 358/362 native UI files under existing
  expectations. The four remaining files exercised pointer transitions,
  layout inside an error handler, a large SVG and popover toggle events.
  The scrollbar lane matched the reference with 132/152 subtests and
  49/57 image pairs under the repository's known exceptions.
- The artifact matrix passed 17 negative cases. The release rehearsal
  passed 15 smoke checks and 26 rollback checks with disposable fixtures.
  It cannot establish production signing, installation or native updates.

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
and the worst pan failed the absolute limits. The relative startup and
warm memory comparisons also failed. The typing and pan confidence
intervals crossed the relative limits. The compact runtime was 54.27%
smaller in this run and the complete Excalidraw image fell from
112,274,992 to 80,671,072 bytes. The runtime still verifies its bytecode
against local compilation at startup. These results keep V8 as the
release path.

## Support and rollout

QuickJS-ng is the working experimental backend. The small semantic probe
found 12/12 on V8, 9/12 on QuickJS-ng and 10/12 with dedicated workers
enabled. Date/time internationalization and WebAssembly remain gaps.
The installed JavaScriptCore shell with JIT disabled passed 10/12 and
missed the worker and stack checks. That shell comparison does not
establish embedding, distribution cost or platform support.

The compact runtime supports related iframe realms, native calls and
preludes. It reserves a bounded pool of 16 contexts for synchronous frame
creation in one host turn. It still lacks full structured clone parity,
multi-window support, product crash reporting and the production updater.
Keep V8 for applications requiring these features. Recover by reinstalling the
last known-good signed release and rebuilding incompatible packages.

- [Engine boundary and V8 inventory](aot-engine.md)
- [Precalculation and rejection reasons](aot-precalculation.md)
- [UIIR shadow comparison](aot-uiir.md)
- [Compiler-owned roots](aot-roots.md)
- [Release rehearsal and evidence requirements](aot-release.md)
