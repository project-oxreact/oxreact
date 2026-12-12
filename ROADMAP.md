# Roadmap to v1.0

Oxreact 1.0 is the release where an app author can ship a desktop React app to users and upgrade the runtime without fear.

At **v0.5.0** (released 2026-12-07), the core technical bet, the desktop shell and distribution are in place: unmodified `react-dom`, Excalidraw, Monaco, xterm.js, and 18 library apps run natively across Linux, macOS, and Windows, alongside multiple native windows, same-origin iframes, menu bars, text selection and clipboard support, tray items, notifications, global shortcuts, deep links, installers for every platform, and signed application updates.

**v0.6.0** added what an app author needs once the app runs: accessibility trees for screen readers on Linux, macOS, and Windows through AccessKit, and debugging tools (the V8 inspector over the Chrome DevTools Protocol, React DevTools, diagnostic overlays, a forced-layout detector, and script-error and crash reporting).

The path from 0.6 to 1.0 closes the remaining gaps across two releases (0.7 and 0.8), followed by 1.0:

1. **Web platform completeness (0.7).** Full `contenteditable` editing hosts, container queries, floats, Web Animations API, remaining table and paint features, and worker `MessagePort` transfers.
2. **A stable contract (0.8 and 1.0).** Frozen configuration, CLI, native module APIs, Tauri compatibility shim, and pack format under semantic versioning, backed by automated hardware GPU tests on all three platforms.

This roadmap sets no calendar dates. Each release ships when its exit checks pass.

1.0 stays inside the current desktop scope: Linux, macOS, and Windows, Compat mode (`react-dom` on `oxreact-dom`), and V8. The one scope addition for 1.0 is accessibility via AccessKit, which landed in 0.6.

## Where Oxreact stands (v0.6.0)

### What is in place

Since v0.1.0, Oxreact has delivered its core rendering pipeline, native modules, compatibility test suites, a multi-window desktop shell, distribution, and, in 0.6, accessibility and developer tools. Rows that predate 0.6 keep their v0.5.0 figures:

| Area | Current state | Evidence |
| --- | --- | --- |
| Unmodified Excalidraw v0.18.1 | 20/20 end-to-end steps against Chromium on Linux (Vulkan), macOS (Metal), and Windows (Direct3D 12), headless and windowed; 10/10 canonical scenes within 0.5% tolerance | [docs/excalidraw.md](docs/excalidraw.md) |
| Library and reference apps | 18 library apps plus `apps/workbench` (Monaco + xterm.js) and `apps/frame-preview` (React portals in iframes), verified against Chromium | [`apps/`](apps/) |
| `react-dom` test suite | Unmodified suites on React 18.3.1, 19.0.0, and 19.3.1, plus a native runtime lane for parser, selector, and event-dispatch cases | [`tests/react-dom/`](tests/react-dom/) |
| Web Platform Tests | 90 DOM files, 66/66 Canvas 2D files, plus UI Events, Pointer Events, ResizeObserver, IntersectionObserver, iframe, and scrollbar subsets verified against Chromium | [`tests/wpt/`](tests/wpt/) |
| Static HTML and CSS reftests | 160/161 passing against Chromium | [`tests/results/r1/`](tests/results/r1/) |
| Generated support table | Every CSS property, at-rule, and Web API interface generated from code and enforced in CI | [docs/support.md](docs/support.md) |
| Desktop shell | Multiple native windows with `BroadcastChannel` and shared storage, same-origin iframes, menu bars on Linux, macOS, and Windows, visible styleable scrollbars, external file drops, drag images, and app icons | [CHANGELOG.md](CHANGELOG.md) |
| Desktop shell modules | Tray items, notifications, global shortcuts, deep links and file associations, single-instance apps, and saved window state on Linux, macOS, and Windows, from pages, Rust native modules, and the Tauri 2 adapters | [docs/migrating.md](docs/migrating.md) |
| Distribution | AppImage, DMG, and per-user NSIS installers from `oxreact build`; documented signing and notarization; updates signed with ML-DSA-65; native modules built without a source checkout, with generated TypeScript types; GPU backend fallback with an error dialog | [docs/distribution.md](docs/distribution.md), [docs/updater.md](docs/updater.md) |
| Accessibility | One AccessKit tree per window, built from the document mirror, with AT-SPI (Linux), NSAccessibility (macOS), and UI Automation (Windows) adapters; assistive actions run as trusted events; names, roles, states, and relationships checked against Chromium's tree on the shared fixtures; `a11y.dump` for tests. Checked with scripted drivers, not yet with screen readers on every platform | [docs/accessibility.md](docs/accessibility.md) |
| Developer tools | `oxreact dev --inspect` and `--inspect-brk` (V8 inspector over CDP, with source maps, breakpoints, CPU profiles, and heap snapshots), `--react-devtools`, `--debug-overlays`, `--forced-layout`, and `--record-journal` with `oxreact replay`; browser-style script-error events, native `on_script_error`, and crash reports | [docs/debugging.md](docs/debugging.md) |
| Editable regions (foundation) | `contentEditable`, caret placement, platform text selection, `::selection`, `caret-color`, and copy, cut, paste, and select all | [CHANGELOG.md](CHANGELOG.md) |

### What remains before 1.0

- **Signing with real publisher identities.** Developer ID signing and notarization on macOS and Authenticode signing with a CA-issued certificate are implemented and documented, but so far tested only with ad-hoc signatures and a self-signed test certificate. Application updates have run end to end on Linux; on macOS and Windows the install steps are covered by tests but not by an end-to-end update.
- **Screen-reader passes on every release.** 0.6.0 was checked by hand with Orca, VoiceOver, Narrator, and NVDA on top of the scripted drivers and the comparisons with Chromium's tree. JAWS has not been tried, and the 1.0 exit test needs a pass on each platform again.
- **Debugging tools on macOS and Windows.** The inspector, React DevTools, and overlays are verified on Linux and in CI. Their manual checks on macOS and Windows were not run for 0.6.0 and move to the 0.7 release checklist.
- **Full rich-text editing.** v0.4.0 shipped selection and clipboard support in editing hosts, while typing, deletion, formatting, and IME composition inside `contenteditable` remain before Lexical, Slate, ProseMirror, and TipTap can run.
- **Automated hardware CI.** Per-push CI runs GPU tests on Mesa's software adapter (lavapipe) on Linux x64, with real-GPU runs on Linux, macOS, and Windows still executed manually at release time. Linux arm64 binaries are not yet hardware-tested, and are left out of releases for now (0.6.0 is the last one on npm). Going forward, the slow jobs and the macOS jobs move from GitHub Actions to self-hosted [Raspberry CI](https://github.com/project-oxreact/raspberry-ci) on the project's own Linux, macOS, and Windows machines; GitHub Actions keeps the fast per-push checks.
- **Stable API contract.** Minor releases before 1.0 may still introduce breaking changes to config, CLI, native module APIs, and the pack format.

## What 1.0 promises

1.0 makes four promises, each backed by an exit test. Before 1.0, minor releases may change behavior that apps depend on; 1.0 is first a stability promise, and the other three make that promise worth keeping.

| Promise | What app authors get | Exit test |
| --- | --- | --- |
| **Compatible** | A client-rendered React 18.3 or 19.x app using tier 1 APIs behaves as it does in the pinned Chromium | Every tier 1 row in [docs/architecture.md](docs/architecture.md) and every named library has a CI test against Chromium. The `react-dom` suite runs on 18.3 and the newest 19.x, with excluded cases closed or covered in the runtime lane |
| **Shippable** | An app end users can install, update, and use, including with a screen reader | Installers and documented signing/notarization paths on three platforms from `oxreact build`. Visible menus, scrollbars, and multiple windows. A screen-reader pass on each platform. A fallback when the primary GPU driver fails |
| **Stable** | Upgrading within 1.x does not break an app | `oxreact.config`, the CLI, the Rust and JavaScript native module APIs, the Tauri shim, and the pack format are documented, versioned, and frozen. At least one release candidate ships with no breaking changes |
| **Proven** | Consistent results on every supported platform and architecture | Each release is gated by GPU and window tests on real Vulkan, Metal, and Direct3D 12 hardware, including arm64 coverage on each platform |

### Performance and size budgets

Oxreact gates releases on five budgets, measured against unmodified Excalidraw v0.18.1 (full details in [docs/excalidraw.md](docs/excalidraw.md)):

| Metric | Budget | Current (v0.6.0) |
| --- | --- | --- |
| Windowed startup to first frame (Linux) | Under 1,500 ms | 380.9 ms median cold start (0.5.2: 377.8 ms in the same run) |
| Packed app size | Under 150 MiB | 107.1 MiB Linux x86_64, 5.4 MiB more than 0.5.2 (macOS and Windows not re-measured; 85.1 and 90.8 MiB at v0.4.0) |
| 1,000-element pan at 60 Hz | At least 95% frames on time | Not re-measured for 0.6.0 (v0.5.0: 300/300 frames on time) |
| Peak resident memory (reference workload, Linux) | At most 416 MiB | **Over budget:** 441.6 MiB median including the crash helper process; 425.0 MiB for the app process alone (0.5.2: 410.9 MiB in the same run) |
| Input-to-frame typing latency at 60 Hz (Linux) | p95 at most 50 ms | 33.2 ms median per-run p95 in the Excalidraw text tool (0.5.2: 33.3 ms) |

v0.6.0 was measured with the dist-profile runtime at `39ff33b` against 0.5.2's `ef95f89`, in ten interleaved pairs on the same Linux x86_64 machine with an NVIDIA RTX 5070, using the unmodified Excalidraw v0.18.1 web build. Later 0.6.0 commits change only the CLI's native-module template and the documentation. Startup is a cold start with fresh app and driver caches. Peak memory is the larger of the app process's own peak and the sampled total of its process tree, which in 0.6 includes the crash helper started beside each app (about 16 MiB, counting the binary pages it shares with the app in both processes). As in 0.5, the same binary's peak drifts by tens of MiB from hour to hour on this driver, so the memory gate is the interleaved comparison with the previous release. 0.6.0 fails it: its tree peak was higher than 0.5.2's in all ten pairs, and the app process alone was higher in seven. 0.6.0 shipped with the regression documented; finding the app process's growth and the helper's real cost is 0.7 work. v0.5.0's figures came from the same machine (132.2 ms startup, 418.3 MiB peak against v0.4.0's 497.2 MiB over eight warm pairs).

### What 1.0 does not promise

1.0 does not promise a browser sandbox, a general-purpose web browser, or parity with Electron's entire shell API. Application JavaScript stays trusted code, as documented in [SECURITY.md](SECURITY.md). Operating-system integrations beyond the core desktop set in 0.5 belong in native modules.

## Milestones

| Release | Focus | Status | Exit gate |
| --- | --- | --- | --- |
| **0.1** | Core runtime and Excalidraw v0.18.1 | Shipped | Excalidraw passes 20-step flow on Linux, macOS, and Windows |
| **0.2** | Native modules, Tauri shim, workers, Shadow DOM, tables | Shipped | Native-module, worker, Shadow DOM, and table suites pass on all platforms |
| **0.3** | Compatibility evidence, React 18.3/19.x, budgets, docs site | Shipped | All named library apps, `react-dom` on 3 versions, UI/observer WPTs, and budgets pass |
| **0.4** | Multiple windows, iframes, menus, scrollbars, drops, selection | Shipped | Multi-window, iframe, menu bar, scrollbar, drop, and selection checks pass vs Chromium |
| **0.5** | Distribution, installers, shell modules, GPU fallback | Shipped | Signed/installable builds from `oxreact build`, checkout-free native modules, and GPU fallback |
| **0.6** | Accessibility and developer tools | Shipped | Screen-reader pass on all three OSes; V8 CDP debugging and React DevTools working |
| **0.7** | Web platform completeness and rich-text editing | Planned | Tier 2 layout/paint/API additions and `contenteditable` go/no-go check |
| **0.8** | Beta, API freeze, security review, hardware CI | Planned | Frozen public contracts, support policy, security review, and automated GPU CI green |
| **1.0** | Stable release | Planned | Release candidate from 0.8 passes all four exit tests with no breaking changes |

### Shipped: 0.1 to 0.6.0

Full release notes live in [CHANGELOG.md](CHANGELOG.md):

- **0.1.0 (2026-11-27):** Initial public release of the `oxreact` CLI, prebuilt runtimes on npm, Compat mode on V8 with Stylo/Taffy/Parley/wgpu/Vello, and unmodified Excalidraw v0.18.1 passing across Linux, macOS, and Windows.
- **0.2.0 (2026-11-28):** Native Rust modules (`oxreact-native`), optional Tauri 2 compatibility (`oxreact-tauri`, `@oxreact/tauri`), dedicated Web Workers, Shadow DOM, custom elements, CSS tables, Range and Selection, and in-page drag and drop.
- **0.3.0 (2026-12-01):** Compatibility apps for every library listed in the README, `apps/workbench` (Monaco + xterm.js), `react-dom` suites on React 18.3.1, 19.0.0, and 19.3.1 (plus the native runtime lane), UI/Pointer/Observer WPT subsets, generated support tables, idle-frame rendering optimizations, memory and typing-latency budgets, static Windows CRT linking, `@oxreact/tauri` on npm, and the documentation website.
- **0.4.0 (2026-12-04):** Multiple native windows with `BroadcastChannel` and shared storage, same-origin iframes (`apps/frame-preview`), menu bars on Linux, macOS, and Windows, visible styleable scrollbars, external file drops and painted drag images, app and window icons, and the editable-region selection and clipboard foundation.
- **0.5.0 (2026-12-07):** Installers for every platform (AppImage, DMG, per-user NSIS), a documented signing and notarization path, signed application updates, native modules without a source checkout with generated TypeScript types, tray items, notifications, global shortcuts, deep links and file associations, single-instance apps, saved window state, Tauri 2 adapters for those plugins, GPU backend fallback with an error dialog, developer hooks disabled in built apps, AVIF decoding, and much lower memory use (one Vello renderer per window, smaller GPU allocations, a pack read on demand, and idle and hidden windows giving memory back).
- **0.5.1 (2026-12-09):** The project is renamed from Strange Quark to Oxreact: packages, crates, the CLI, the config file, environment variables, the pack format's names and the repository. No other changes.
- **0.5.2 (2026-12-09):** The main npm package is `@oxreact/cli`, because npm refused the name `oxreact`, and `oxreact types` declares `@oxreact/cli/native`.
- **0.6.0 (2026-12-11):** Screen-reader support through AccessKit (AT-SPI, NSAccessibility, and UI Automation) with assistive actions delivered as trusted events and `a11y.dump` for tests; debugging with Chrome DevTools or VS Code (`oxreact dev --inspect`), React DevTools (`--react-devtools`), developer overlays (`--debug-overlays`), forced-layout warnings (`--forced-layout`), and session recording and replay (`--record-journal`, `oxreact replay`); browser-style unhandled-rejection and error events, native `on_script_error`, and crash reports.

### 0.6 Accessibility and developer tools

A screen reader can navigate an app, and a developer can inspect and debug one. What landed:

- An AccessKit accessibility tree built from the document mirror, with platform adapters for UI Automation (Windows), NSAccessibility (macOS), and AT-SPI (Linux), translating assistive actions back into DOM events.
- The V8 inspector exposed over the Chrome DevTools Protocol (CDP), supporting source maps, breakpoints, CPU profiles, and heap snapshots.
- React DevTools integration via `react-devtools-core`.
- Built-in developer overlays, a forced-layout detector, and a journal tap for inspecting DOM-to-engine traffic, with `oxreact replay` to play a recording back without JavaScript.
- Hooks for uncaught JavaScript errors and unhandled rejections, and crash reports for native failures, so apps can report failures.

What did not land:

- Parts of the Popover API: `::backdrop` and inertness behind a modal dialog, `command` and `commandfor`, `interestfor`, anchor positioning, the `overlay` property, fullscreen elements in the top layer, and touch light dismiss. The API itself and React DevTools' "highlight updates" option work; [docs/popover.md](docs/popover.md) lists the gaps.
- A JAWS pass. Orca, VoiceOver, Narrator, and NVDA were checked by hand before release.
- Manual checks of the debugging tools on macOS and Windows; they are verified on Linux and in CI.
- In React DevTools, "reload and profile" is not available, and only the first window is instrumented.

### 0.7 Web platform completeness

High-value tier 2 web platform features move to tier 1.

- Full `contenteditable` editing host, building on the selection and clipboard foundation from 0.4.0 to add typing, deletion, formatting, and IME composition, verified with Lexical, ProseMirror, TipTap, and Slate. This is the largest single piece of work left on the roadmap and carries an explicit go/no-go decision at the 0.7 gate.
- CSS container queries, floats, and remaining CSS table features: collapsed borders, captions, and `<col>` widths.
- The Web Animations API (used by animation libraries such as Motion for accelerated values).
- Additional CSS paint and typography features: `mask-image`, `border-image`, `background-blend-mode`, `hyphens`, and `text-wrap`.
- Declarative Shadow DOM, `moveBefore`, and transferring `MessagePort`s to workers.
- Basic `<audio>` playback for UI and notification sounds (subject to the open audio decision below).
- Peak memory back within the 416 MiB budget: 0.6.0's reference workload peaks 31 MiB above 0.5.2's, about half of it in the crash helper process.

### 0.8 Beta

The public surface freezes, hardware CI gates releases, and external apps test the beta line.

- `oxreact.config`, the CLI, the Rust and JavaScript native module APIs, the Tauri compatibility shim, and the pack format are frozen, and the pack format gains an explicit version check.
- A written support policy covering supported React versions, V8 and reference Chromium update cadence, and how long 1.x receives security fixes.
- A security review covering test control, pack loading, the `network.allow` allowlist, and the updater.
- Upstreaming local patches in `vendor/stylo` ([vendor/stylo/PATCHES.md](vendor/stylo/PATCHES.md)) and `vendor/parley_engine` ([vendor/parley_engine/PATCHES.md](vendor/parley_engine/PATCHES.md)) where possible, reducing or removing vendored forks.
- Automated nightly and release GPU and window CI on real Vulkan, Metal, and Direct3D 12 hardware, including Linux arm64 and Windows arm64 coverage.
- Complete documentation pass, updating [docs/architecture.md](docs/architecture.md) so every section reflects what is shipped.

### 1.0 Stable

A release candidate ships from the 0.8 line. Once a release candidate requires no breaking changes and passes all four 1.0 exit tests and budgets, it becomes 1.0.

## Planned work by area

Work from 0.5 through 0.8 spans all five repository areas so they can progress in parallel:

| Area | 0.5 | 0.6 | 0.7 to 0.8 |
| --- | --- | --- | --- |
| **dom** | Checkout-free native module API and generated TypeScript types. Updater, tray, notification, global shortcut, deep-link, single-instance, and window-state modules | V8 inspector in `oxreact-js`. Browser-style script-error and unhandled-rejection reporting, and `on_script_error` for native modules. Crash reports. Assistive actions delivered as trusted events | DOM half of full `contenteditable` (editing commands, typing/deletion, IME, `beforeinput`). Web Animations API. Declarative Shadow DOM, `moveBefore`, worker `MessagePort` transfer. Native API freeze |
| **engine** | AVIF decoding in `oxreact-assets` | Accessibility tree built from the document mirror | Container queries, floats, and remaining table layout. Caret and editing geometry for full `contenteditable`. `hyphens` and `text-wrap` |
| **gpu** | GPU backend fallback and startup error dialog. Shell integration hooks for tray, shortcuts, and window state. Lower GPU memory: one Vello renderer per window, smaller allocation blocks and atlas pages, idle and hidden trims | AccessKit adapters on the main thread. Debug overlays. Journal recording and replay | Paint support for `mask-image`, `border-image`, and `background-blend-mode`. Device-loss recovery. Budgets enforced on real hardware |
| **tools** | Installers, signing, and notarization in `oxreact build`. Release-build flag gating developer/test hooks. A version 2 pack format, read on demand with a SHA-256 per file | `oxreact dev` flags for the inspector, React DevTools, overlays, forced-layout warnings, and recording; `oxreact replay`; `a11y.dump` checks | Screen-reader test scripts and passes on each platform. Rich-text editor apps in the compatibility suite. Pack format freeze. Automated hardware GPU CI (including arm64). Release candidate process. Upstreaming vendored patches |
| **docs** | Distribution, signing, and native-module publishing guides | Accessibility guide and debugging guide | Written support and stability policy. Architecture doc updated to reflect 1.0 |

One upcoming feature crosses major area boundaries and will have a dedicated design issue before implementation starts:

- **Full `contenteditable`** spans `dom`, `engine`, and `oxreact-text` across input handling, DOM mutations, layout/caret geometry, and IME composition.

Accessibility did the same in 0.6: it added a shared seam in `oxreact-types` between `engine` (document mirror) and `gpu` (main-thread platform adapters).

## Out of scope for 1.0

1.0 is a desktop release. Keeping the items below outside 1.0 prevents scope creep and keeps the path to stability focused.

| Item | Target | Why it waits |
| --- | --- | --- |
| Android and iOS | 1.x or 2.0 | Text input needs per-platform mobile bridges, and iOS requires a JIT-less JavaScript engine |
| QuickJS-ng backend | With mobile and embedded | Serves small and JIT-less targets that 1.0 does not cover |
| Embedded Linux and web target | Later | Not needed by desktop apps |
| Direct mode and `@oxreact/reconciler` | 1.x | Serves apps authored specifically for Oxreact; 1.0 focuses on existing React apps |
| `<GpuView>` and `navigator.gpu` | 1.x | Useful for custom GPU content, but no 1.0 reference app depends on it |
| `<video>` | 1.x | Requires platform media decoders across three operating systems |
| Scroll-driven animations, view transitions, anchor positioning, subgrid | 1.x | Ordinary apps already ship fallback paths for these |
| Shared workers | 1.x | Rare in single-app desktop workloads |
| WebGL | Not planned | Planned native GPU integration (`<GpuView>` / WebGPU) replaces it |
| Server rendering and meta-frameworks | Not planned | There is no server inside a native desktop process |
| Service workers, cookies, CORS, `document.write`, XPath | Not planned | Outside the local native app model documented in [docs/architecture.md](docs/architecture.md) |

Every deferred feature continues to report itself honestly at 1.0: unsupported Web APIs remain `undefined` and unsupported CSS features return `false` from `CSS.supports()` so apps take their fallback paths cleanly.

## Risks and open design decisions

Full `contenteditable` carries the highest schedule impact: it is a large, cross-area effort that requires careful upfront design. Accessibility, the other large one, is built; what is left is proving it with real screen readers.

| Risk | Level | Mitigation |
| --- | --- | --- |
| Full `contenteditable` takes longer than any other item | High | Build incrementally on the 0.4.0 selection/clipboard foundation and evaluate go/no-go at the 0.7 gate. On no-go, rich-text editing stays tier 2 and 1.0 documents that plainly |
| Accessibility is checked only with scripted drivers, not yet with real screen readers | Medium | Run a screen-reader pass on each platform (Orca, VoiceOver, NVDA, JAWS, Narrator) before 0.8 and fix what it finds, with `a11y.dump` checks in CI against Chromium's tree in the meantime |
| Hosted CI runners lack real GPUs | Medium | Keep per-push CI on software rendering (lavapipe/WARP) and add dedicated Linux, macOS, and Windows hardware runners (including arm64) for nightly and release gates |
| Exact-pinned upstreams churn (`stylo 0.24.0` with 5 local patches, `parley 0.13.0` with vendored `parley_engine`, `wgpu 30.0.2`, `vello 0.12.0`, `winit 0.30.13`, `v8 158.0.0`) | Medium | Update one dependency at a time in dedicated commits, upstream local patches where accepted, and publish a V8 security-update policy by 0.8 |
| Packed app size (85 to 101 MiB) is larger than a system-WebView app | Medium | Hold the 150 MiB limit and trim V8's ICU data where practical; substantially smaller binaries wait for QuickJS-ng |
| Desktop shell API scope grows without bound | Medium | Keep the 0.5 module list tight; everything outside it lives in app or community native modules |
| Memory or latency regresses as multi-window, accessibility, and rich text land | Medium | Enforce the 416 MiB peak memory and 50 ms p95 typing-latency budgets on every release |

### Open design decisions

Each decision below will be discussed and resolved in a GitHub issue before implementation starts. Feedback and proposals from app authors and contributors are welcome.

- **Bringing accessibility into 1.0 scope.** Decided: AccessKit is in scope, and shipped in 0.6 so 1.0 apps are usable with screen readers on every platform. The manual screen-reader passes are on the 0.6 release checklist.
- **Keeping full `contenteditable` in 1.0.** Current proposal: target 0.7 with an explicit go/no-go gate, since notes, chat, and document apps frequently rely on rich-text editors.
- **Building native modules without a source checkout.** Current proposal: publish `oxreact-native` and `oxreact-native-macros` to crates.io and have `oxreact build` fetch the matching runtime source, rather than publishing every internal crate while local Stylo and Parley patches remain.
- **Developer hooks in shipped apps.** Today every built runtime accepts `--test-control`, a pack path as its first argument, and `OXREACT_OPEN_EXTERNAL_COMMAND` (see [SECURITY.md](SECURITY.md)). Current proposal: disable these by default in release builds unless explicitly requested from `oxreact build`, since a signed app that runs arbitrary packs weakens its signature.
- **GPU fallback order.** Current proposal: try secondary hardware backends (Vulkan on Windows, GLES on Linux) before falling back to software rendering or an error dialog.
- **Audio playback.** `<audio>` and `<video>` are both tier 2. Current proposal: ship basic `<audio>` playback in 0.7 for notification and UI sounds, and defer `<video>` until after 1.0.
- **Installer formats.** One primary installer format per platform is enough for 1.0 (for example, AppImage, Flatpak, or `.deb` on Linux; `.dmg` or `.pkg` on macOS; MSI or NSIS on Windows). The exact format per OS is open for input.

## Contributing

If you want to help shape or build any milestone above, see [CONTRIBUTING.md](CONTRIBUTING.md) and open or comment on an issue before starting large or cross-area work.
