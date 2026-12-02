# Excalidraw compatibility and measurements

Upstream **Excalidraw v0.18.1** (`a2ec2889`, zero source patches to
`vendor/excalidraw`, built with `VITE_APP_DISABLE_SENTRY=true`,
`VITE_APP_ENABLE_PWA=false`, `VITE_APP_ENABLE_TRACKING=false`, collaboration
disabled) is Strange Quark's large unmodified application test target.

![Upstream Excalidraw v0.18.1 built with Strange Quark, running in a native window with its title bar on Linux: drawing a rectangle, an ellipse, an arrow and a freehand line, typing labels, switching to dark mode and scrolling the canvas](media/excalidraw-demo.gif)

*Upstream Excalidraw v0.18.1, unmodified, packed into one native binary by
`squark build` and running in a desktop window on Linux (Wayland, Vulkan).*

## Linux (x86_64)

Every number below comes from
[`tests/results/excalidraw/summary.json`](../tests/results/excalidraw/summary.json) on Linux x86_64
(AMD Radeon RX 9060 XT / RADV and Mesa lavapipe):

| Check | Result | Evidence |
| --- | --- | --- |
| Packaging & no patches | **Passing** — single stripped x86-64 ELF (`dist/excalidraw`), **95.77 MiB** (`100,425,074` bytes; `35.6 MB` `xz -9`, `37.9 MB` `zstd -19`, limit 150 MiB), 12 system libraries only, `vendor/excalidraw` clean, isolated headless launch verified | [`tests/results/excalidraw/packaging.json`](../tests/results/excalidraw/packaging.json) |
| Startup (windowed, empty scene) | **Passing** — **87.5 ms** median over 5 runs (`86.8–169 ms`) from process start to first presented frame on the stripped `dist` runtime, RX 9060 XT (`CPUWeight=10000`, load `7.1`, limit `< 1,500 ms`) | [`tests/results/excalidraw/startup.json`](../tests/results/excalidraw/startup.json) |
| End-to-end flow (20 steps) | **Passing (gating)** — Chromium **20/20**; native **20/20** headless on lavapipe (**20/20** DOM checkpoints matched) and **20/20** windowed on RADV (**20/20** DOM checkpoints matched) across drawing (rectangle, ellipse, arrow, freedraw, text), WYSIWYG edit + IME composition, undo/redo, zoom/pan, dark mode, library sidebar, `.excalidraw` save/open, PNG/SVG export, clipboard image paste, and restart persistence | [`tests/results/excalidraw/e2e.json`](../tests/results/excalidraw/e2e.json), [`tests/results/excalidraw/e2e-windowed.json`](../tests/results/excalidraw/e2e-windowed.json) |
| Canonical scenes (10 fixtures) | **Passing** — Chromium baselines **10/10**; native **10/10** on lavapipe (**0.174%–0.456%** diff ratio, max `0.456%` on `10-mixed`) and **10/10** on RX 9060 XT / RADV (**0.176%–0.458%** diff ratio, max `0.458%` on `10-mixed`), all within the app screenshot tolerance (`maxChannelDelta: 8`, `maxDiffRatio: 0.005`) | [`tests/results/excalidraw/scenes/summary.json`](../tests/results/excalidraw/scenes/summary.json), [`tests/results/excalidraw/scenes/summary-auto.json`](../tests/results/excalidraw/scenes/summary-auto.json) |
| 1,000-element pan (60 Hz) | **Passing (gating)** — **300/300** on-time fresh commit slots in each of 3 valid nested-Hyprland runs (target ≥ 95%); every run `wheelEvents = pageWheelEvents = canvasWheelEvents = 300` and `scrollY: 310 → -754` as scripted, `1280×800`, RX 9060 XT / RADV, `CPUWeight=10000`, load `5.9–7.5`. Earlier runs at load 57–61 scored 100%, 100% and 99.7% | [`tests/results/excalidraw/pan.json`](../tests/results/excalidraw/pan.json) |
| Peak memory | **Passing**: **308.1 MiB** median peak resident memory over 3 windowed runs of a fixed workload (startup, the e2e flow's drawing steps, the 10 canonical scenes, then the 1,000-element scene panned), read from `/proc` `VmHWM`, RX 9060 XT / RADV, load `0.1–0.3` (limit `416 MiB`) | [`tests/results/excalidraw/memory.json`](../tests/results/excalidraw/memory.json) |
| Typing latency (60 Hz) | **Passing**: keydown to the presented frame that shows it, 300 keys over 3 windowed runs: Excalidraw's text tool p50 **25.2 ms**, p95 **31.6 ms**; a plain `<textarea>` p50 **15.1 ms**, p95 **15.5 ms** (limit p95 `50 ms`, three refreshes) | [`tests/results/excalidraw/typing.json`](../tests/results/excalidraw/typing.json) |
| Suite & lavapipe checks | **Passing** — `scripts/check.sh` and `scripts/check-lavapipe.sh` passed on the commit these results were recorded at, in the history before this repository was published | [`tests/results/excalidraw/summary.json`](../tests/results/excalidraw/summary.json) |

The release verdict in [`tests/results/excalidraw/summary.json`](../tests/results/excalidraw/summary.json)
is **`passing`** (`blockers: []`), with every native check required to pass.

## macOS (Apple Silicon)

The same Excalidraw build runs on macOS. These numbers come from an Apple M4
Pro (Metal 4) on macOS 26, with the stripped `dist` runtime. They are
recorded separately from the Linux verdict above:

| Check | Result | Evidence |
| --- | --- | --- |
| Packaging & no patches | **Passing**: app bundle `dist/excalidraw.app` with a Mach-O arm64 executable, **85.1 MiB** runtime plus pack (`89,237,826` bytes, limit 150 MiB). Passes `codesign --verify --strict` and links macOS system frameworks only. `vendor/excalidraw` clean; isolated launch verified | [`tests/results/excalidraw/packaging-macos.json`](../tests/results/excalidraw/packaging-macos.json) |
| End-to-end flow (20 steps) | **Passing**: Chromium **20/20**. Native **20/20** headless and **20/20** in real windows on Metal, with **20/20** DOM checkpoints matched in each | [`tests/results/excalidraw/e2e-macos.json`](../tests/results/excalidraw/e2e-macos.json), [`tests/results/excalidraw/e2e-windowed-macos.json`](../tests/results/excalidraw/e2e-windowed-macos.json) |
| Native smoke | **Passing**: the packed app mounts, renders and reports its scene | [`tests/results/platform/excalidraw-native-macos.json`](../tests/results/platform/excalidraw-native-macos.json) |

## Windows (x64)

The same build also runs on Windows. These numbers come from an NVIDIA
GeForce RTX 4060 Ti through Direct3D 12 on Windows x64, with the stripped
`dist` runtime. Like the macOS numbers, they are recorded separately from the
Linux verdict:

| Check | Result | Evidence |
| --- | --- | --- |
| Packaging & no patches | **Passing**: one PE32+ x86-64 GUI executable, `dist\excalidraw.exe`, **90.8 MiB** (`95,169,906` bytes, limit 150 MiB). `vendor/excalidraw` clean; isolated launch verified. The packaging check reads its DLL imports: the 0.2.0 executables needed the Visual C++ runtime (`VCRUNTIME140.dll`), which 0.3.0 links statically | [`tests/results/excalidraw/packaging-windows.json`](../tests/results/excalidraw/packaging-windows.json) |
| End-to-end flow (20 steps) | **Passing**: Chromium **20/20**. Native **20/20** headless and **20/20** in real windows on Direct3D 12, with **20/20** DOM checkpoints matched in each | [`tests/results/excalidraw/e2e-windows.json`](../tests/results/excalidraw/e2e-windows.json), [`tests/results/excalidraw/e2e-windowed-windows.json`](../tests/results/excalidraw/e2e-windowed-windows.json) |

## 0.3.0 idle rendering improvements

In v0.3.0, unchanged frames reuse the encoded scene and skip presenting again
while keeping `requestAnimationFrame` paced to the display. With 1,000
Excalidraw elements, idle CPU fell from **8.2% to 0.4%** of one core on Linux
(Radeon RX 9060 XT, nested Hyprland at 60 Hz) and from **46.4% to 3.6%** on
macOS (Apple M4 Pro, Metal); on macOS, Excalidraw's peak RSS also fell from
639 to 443 MiB and its p95 keydown-to-present latency fell from 96.8 to
21.7 ms (see [Changelog](../CHANGELOG.md#030---2026-12-01)).
