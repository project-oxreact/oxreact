# Changelog

All notable changes to Oxreact are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Before 1.0, a
minor version may change behaviour that apps rely on; such changes are listed
under **Changed**.

All npm packages (`@oxreact/cli`, `@oxreact/vite-plugin`,
`@oxreact/tauri` and the `@oxreact/cli-<os>-<cpu>` binary
packages) and the Rust crates share one version number.
`@oxreact/cli-linux-arm64` is left out of releases for now; its last
version is 0.6.0.

## [Unreleased]

## [0.6.1] - 2026-12-11

0.6.1 changes nothing in the runtime, the CLI or the crates; it fixes the
release tooling. npm staged `@oxreact/cli-linux-arm64` instead of publishing
it, for 0.6.0 and again for 0.6.1, so 0.6.1 ships without a Linux arm64
package. On Linux arm64, stay on 0.6.0 (`npm install -D @oxreact/cli@0.6.0`).
On the other platforms, upgrading is optional.

### Changed

- **Linux arm64 is left out of releases for now.** The release workflow no
  longer builds `@oxreact/cli-linux-arm64`, and `@oxreact/cli@0.6.1` does not
  list it in its `optionalDependencies`.

### Fixed

- The npm publish script waits until the registry serves every package it
  published before `@oxreact/cli` (one shared 20-minute deadline, not one wait
  per package), and stops before `@oxreact/cli`, naming each missing package,
  if npm only staged one (`npm publish` can exit 0 for a staged version). It
  waits for `@oxreact/cli` and `@oxreact/tauri` the same way, and reports an
  `E409 previously staged` clearly. Before, a staged
  `@oxreact/cli-linux-arm64@0.6.0` went unnoticed and `@oxreact/cli@0.6.0`,
  which pins it, was published. The release workflow's publish job now allows
  60 minutes.
- CI builds and runs an app with native modules on every change. The
  generated `main.rs` for such apps stopped compiling during 0.6
  development, and only the release workflow noticed.

## [0.6.0] - 2026-12-11

Each native window now exposes its document and controls to the desktop
accessibility API. You can debug an app's JavaScript from
Chrome DevTools or VS Code, its components from React DevTools, and its
layout and painting with overlays. Uncaught errors reach the page the way
they do in a browser, and an app can read its own crash reports.

Tests compare selected roles, names, states, relationships and bounds with
pinned Chromium. Packaged-app drivers exercise AT-SPI on Linux,
NSAccessibility on macOS and UI Automation on Windows, and pass on all
three. Before release, the fixture apps were also checked by hand with Orca,
VoiceOver, Narrator and NVDA. The debugging tools were verified on Linux and
in CI; their manual checks on macOS and Windows were not run for this
release.

### Added

- **Desktop accessibility trees.** On activation, each native window
  publishes one tree through AccessKit using the page's DOM and layout.
  It exposes headings, controls, tables, lists and labelled regions,
  including controls inside same-origin iframes. It tracks focus, scrolling,
  live form values, live regions and ARIA relationships. Names can come from
  labels, `aria-labelledby`, `aria-label`, content or `title`. Text inputs and
  textareas expose the caret and selection across wrapped and mixed-direction
  text. Password values stay masked. Calling `showModal()` confines its document's
  tree to the topmost modal dialog. An ARIA dialog marked `aria-modal="true"`
  exposes the modal state and leaves background exclusion to the app.
  The window node exposes the native title and updates when it changes. See
  [docs/accessibility.md](docs/accessibility.md).
- **Assistive actions reach the page.** A screen reader or switch device can
  focus and activate controls, change text and numeric fields, replace
  selected text, move the caret or set a selection (in read-only fields too),
  step sliders, open and close disclosures, scroll a target into view and
  open an app context menu. Activation and editing dispatch trusted DOM
  events in the control's own document. Before dispatch, the runtime checks
  that the target still exposes the action and that its embedding frames and
  native accessibility session are still active. Menus on Linux
  expose their focused row, label, submenu and checked state.
- **`a11y.dump` for tests.** The test-control command reports names, roles,
  states, relationships, selections and bounds (in window CSS pixels) for a
  window. It can take a one-shot snapshot without an active screen reader.
- **Debug with Chrome DevTools and VS Code.** `oxreact dev --inspect` prints a
  `devtools://` URL (or attach VS Code), and `--inspect-brk` stops before the
  first statement. Set breakpoints in authored files, with source maps from
  Vite or a pack; inspect console objects, locals and uncaught exceptions;
  pick an iframe's context; attach to a worker; record CPU profiles and take
  heap snapshots. A paused window keeps its input in order while other
  windows keep presenting. The same flags work in a runtime built with
  developer hooks. See [docs/debugging.md](docs/debugging.md#chrome-devtools).
- **React DevTools.** `oxreact dev --react-devtools` connects the standalone
  React DevTools to the app: component tree, props, state and hooks, editing
  them, the Profiler, hover highlights and the element picker. Install
  `react-devtools-core@8` in the app and run `npx react-devtools@8`; nothing is
  added to the app unless the flag is on, and `oxreact build` never includes
  it. Only the first window is instrumented, whatever the other windows were
  opened with. "Highlight updates when components render" works;
  "reload and profile" is not available. See
  [docs/debugging.md](docs/debugging.md#react-devtools).
- **Developer overlays.** Draw the box model of the element under the pointer,
  an outline of every box, repaint flashes, scroll and effect layers, the
  tile grid, an overdraw heat map and the glyph and image atlases on top of
  the window, without changing the page's layout, hit testing or pixels
  underneath. Turn them on with `oxreact dev --debug-overlays`,
  `OXREACT_DEBUG_OVERLAYS`, Ctrl+Alt+Shift with a digit (Control+Option+Shift
  on macOS), or `oxreact screenshot --overlays`. They are a developer hook,
  so a shipped build has none.
- **Forced-layout warnings.** `oxreact dev --forced-layout` reports a layout
  read (`getBoundingClientRect()`, `offsetHeight`, `getComputedStyle`) that
  made the engine lay out because the DOM changed, with the read's stack and
  the write that caused it. A read during a function component's render is
  reported with the component's name, with React 18 and 19, in development and
  production builds, and with the React DevTools backend attached.
- **Record and replay a session.** `oxreact dev --record-journal` (or the
  runtime's `--record-journal`) writes the primary window's DOM-to-engine
  journal to a file; `oxreact replay` plays it back through the engine
  without running JavaScript, and `oxreact inspect --journal` summarizes it.
  It is meant for reproducing a rendering problem without the app.
- **Script errors behave like a browser.** `PromiseRejectionEvent`,
  `unhandledrejection` and `rejectionhandled` exist, with `onunhandledrejection`
  and `onrejectionhandled`, on the window, in same-origin iframes and in
  workers. An `ErrorEvent`'s `message` starts with `Uncaught`, as in Chromium,
  with the filename, line and column. Errors thrown in timers, animation
  frames, microtasks, observer callbacks and event listeners are reported
  where they ran, and `reportError()` with a value that is not an `Error`
  keeps its location. An error with no handler is printed with its stack.
  Libraries that report failures from these events, such as error-tracking
  SDKs, work as in a browser.
- **Native modules hear script errors.** `app.on_script_error(|app, report| ..)`
  returns a `Subscription`, and `NativeDispatcher` has a default
  `script_error` method, so a Rust module can record a failure even when the
  page itself is what broke. See
  [docs/native-modules.md](docs/native-modules.md#script-errors).
- **Crash reports.** Shipped apps can read and acknowledge reports from
  completed runs through JavaScript's `crashReporter` or Rust's
  `app.crash_reports()`. Rust panics, V8 CHECK failures and isolate heap
  exhaustion can leave a report even if stack capture never finishes. After
  the first frame, native faults can also leave a minidump or a minimal JSON
  report if the dump cannot be saved. Reports stay local unless the app sends
  them. Set `crashReports: false` to turn capture off.
  See [docs/debugging.md](docs/debugging.md#crash-reports).
- **Popover API.** The `popover` attribute (`auto`, `hint` and `manual`),
  `showPopover()`, `hidePopover()` and `togglePopover()` with their `source`
  option, `:popover-open`, `beforetoggle` and `toggle` as `ToggleEvent`, light
  dismiss and Escape, `popovertarget` invokers, and the top layer. Showing
  popovers and modal dialogs share one top layer, ordered by when each joined,
  above any `z-index`; opening a dialog closes the popovers it is not inside.
  `document.elementsFromPoint()` is new. React DevTools' "Highlight updates
  when components render" works. The web-platform-tests popover pages pass 519
  of 608 subtests, and the comparison with Chromium covers stacking, events,
  invokers, dialogs and the DevTools canvas. See
  [docs/popover.md](docs/popover.md).
- **Word selection in fields.** Extending a field's selection by word with the
  platform's shortcut keeps the anchor across wrapped text and long
  combining sequences.
- **A debugging guide.** [docs/debugging.md](docs/debugging.md) says which
  tool answers which question and how to turn each on.

### Changed

- `oxreact build` includes external source maps only when both developer
  hooks and source-map inclusion are enabled. Inline maps stay in their
  JavaScript files. The inspector prints a diagnostic when a packed source map
  refers to a missing original source.
- Built apps also disable the debugger (`--inspect`, `--inspect-brk`),
  journal recording and replay, forced-layout detection and developer overlays
  by default, as they do the 0.5 hooks. Pass `--developer-hooks` or set
  `build.developerHooks` for a build that needs them.
- An uncaught error with no listener is printed as `Uncaught Error: ...` with
  its stack, where 0.5 printed `JavaScript error: ...` without one. Scripts
  that parse the runtime's stderr need the new form.
- `HTMLDialogElement` and `PromiseRejectionEvent` are now defined, so feature
  detection takes the browser path for them; the generated support table lists
  both.

### Fixed

- Every failing callback of a batch of timers is reported where it ran. Only
  the first used to be, as a string without its location.
- Errors thrown in microtasks (`queueMicrotask`) were lost; they are reported.
- A module worker that throws at top level is reported once, with its
  location, not also as an unhandled rejection.
- A value thrown by an event listener that is not an `Error` is located at
  the `throw`, as in Chromium; it used to be located at the code that
  dispatched the event.
- Rejections are reported in the order they happened when an earlier one is
  handled in the same turn. A rejection that gains a `catch()` while another
  rejection's event runs is no longer reported, and the page's own `toString`
  on a rejection reason is never called to describe it.
- An error reported from inside an `error` listener reaches the debugger and
  native modules, though it fires no second `error` event.
- The debugger no longer keeps a record for every unhandled rejection of a
  long-lived window.

### Known limitations

- The runtime installs no callback for a V8 isolate's fatal errors or for
  the process-wide out-of-memory failure, because the V8 bindings do not
  expose those setters. A failure that only they would catch can end the
  process without a V8 report, leaving only a native-fault report when the
  crash helper is running. The fix needs V8 binding changes planned for 0.7.
- On Windows the 64 MiB limit on a minidump is checked after the helper has
  written the dump, so a dump over the limit is written in full before it is
  refused.
- Popover has no `::backdrop`, anchor positioning, `command` and `commandfor`
  invokers, `interestfor`, the `overlay` property, fullscreen elements in the
  top layer, touch light dismiss, or `popover` on SVG elements. A modal dialog
  is in the top layer but does not make the page behind it inert. Declarative
  Shadow DOM is planned for 0.7.
- A recording holds only the first window's top-level document: iframes, child
  documents and other windows are flagged in the file, assets that come from a
  dev server are not in it, and a scroll caused by a layout read (revealing
  the caret, moving focus) is not replayed. A run that is killed leaves a file
  that replays up to the cut and exits with an error.
- The developer overlays show scroll frames and effect groups as layers, draw
  no text labels, and mark tiles only on the retained-scene path. In a
  build with developer hooks, the Ctrl+Alt+Shift chord also catches
  AltGr+Shift with a digit, so those keyboard layouts cannot type that
  combination.
- React DevTools instruments the first window only, and "reload and profile"
  is unavailable.
- An HTML `select` exposes its closed value, options and keyboard selection.
  The open desktop picker remains unimplemented. Native live-region
  announcements are adapter-specific. Exact filtering by `aria-relevant`
  is unavailable in 0.6.
- Peak memory in the Excalidraw reference workload misses the 416 MiB
  budget: 441.6 MiB median including the new crash helper process (about
  16 MiB of it), against 410.9 MiB for 0.5.2 in the same interleaved run;
  the app process alone peaked at 425.0 MiB. The standalone executable is
  5.4 MiB larger. Startup and typing latency are unchanged. ROADMAP.md has
  the full figures; the memory work continues in 0.7.
- A screen reader's hit test (for example Narrator following the mouse) can
  land on content that a scroll container or frame has clipped out of view,
  because AccessKit's hit test ignores clipping.

## [0.5.2] - 2026-12-09

This release completes the rename. npm refused to publish 0.5.1's main
package as `oxreact`, as too similar to `react` and `preact`, so only
`@oxreact/vite-plugin` and the six binary packages of 0.5.1 reached npm.
Use 0.5.2.

### Changed

- The main npm package is `@oxreact/cli` (`npm install -D @oxreact/cli`);
  the command is still `oxreact`. Apps import `defineConfig` from
  `@oxreact/cli`, and `invoke` and `listen` from `@oxreact/cli/native`.
  An app moving from 0.5.0 replaces `strange-quark` with `@oxreact/cli`.
- `oxreact types` declares `@oxreact/cli/native` in
  `oxreact-native.d.ts`. Run it again after upgrading.

## [0.5.1] - 2026-12-09

The first release under the name Oxreact. It has the features of 0.5.0;
only the names change, and apps moving from 0.5.0 follow the list below.
Its main npm package was not published; see 0.5.2.

### Changed

- The project is renamed from Strange Quark to Oxreact. Releases up to
  0.5.0 were published under the old names; the entries below use the new
  ones. The old names are no longer read, so an app moving from 0.5.0
  changes:
  - npm packages: `strange-quark` to `oxreact` (published as
    `@oxreact/cli` from 0.5.2), and each
    `@strange-quark/*` package to `@oxreact/*` (`vite-plugin`, `tauri` and
    the `cli-<os>-<cpu>` binary packages);
  - crates: `squark-native` and `squark-native-macros` to `oxreact-native`
    and `oxreact-native-macros`;
  - the CLI `squark` to `oxreact`, and the runtime `squark-runtime` to
    `oxreact-runtime`;
  - the config file `squark.config.{ts,mjs,js,json}` to
    `oxreact.config.{ts,mjs,js,json}`;
  - environment variables `SQUARK_*` to `OXREACT_*`;
  - packs: `.sqpak` to `.oxpak`, with new magic numbers and
    `/__oxreact/` in place of `/__squark/`; packs built by 0.5.0 must be
    rebuilt;
  - the per-user data folder that holds `localStorage` and saved window
    state, `strange-quark` to `oxreact`;
  - the repository and documentation, now at
    <https://github.com/project-oxreact/oxreact> and
    <https://project-oxreact.github.io/oxreact/>.

## [0.5.0] - 2026-12-07

This release is about distribution: what `oxreact build` produces can go
straight to end users. Each platform gets an installer with a documented
signing path, and apps can update themselves from signed releases. Native
modules build without an Oxreact checkout. Apps get the desktop shell
features they usually need when migrating from Tauri or Electron: tray
items, notifications, global shortcuts, deep links and file associations,
single-instance locking and saved window state. When no GPU backend works,
the app explains why instead of failing silently.

It also uses less memory. On the Excalidraw reference workload on Linux
with an NVIDIA GPU, the peak is about 80 MiB lower than 0.4 (a median of
418 against 497 MiB, lower in each of eight paired runs). Most of the
saving is GPU memory, which a discrete GPU keeps outside the process; the
entries under Changed give what each change saves with Mesa's software
renderer, where GPU memory counts as process memory as it does on
integrated GPUs and Apple Silicon.

Signing with an Apple Developer ID (including notarization) and with a
CA-issued Authenticode certificate follows the documented path, but was
tested only with ad-hoc signatures and a self-signed test certificate.
Updates ran end to end on Linux; on macOS and Windows the install steps are
covered by tests, not by an end-to-end update.

### Added

- **Installers for every desktop platform.** On a matching host OS and
  architecture, `oxreact build` writes an installer to the `installers/`
  directory beside the runnable: a self-contained AppImage on Linux x64
  and arm64, a drag-to-Applications DMG on macOS, and a per-user NSIS
  installer on Windows (NSIS 3.11 is needed to build it). `--dry-run`
  shows the planned installer path and target, and `--no-installer`
  builds only the runnable. AppImages carry a desktop entry, plus MIME
  metadata for the URL schemes and file associations the app declares.
  Registering them with the Linux desktop is optional and manual. Mac
  bundles declare their URL and file handlers, and the Windows installer
  registers handlers and a Start-menu shortcut whose AppUserModelID is
  `distribution.identifier`, so the app keeps one identity through
  packaging, desktop integration and updates. See
  [docs/distribution.md](docs/distribution.md).
- **Signing and notarization.** Mac releases can be signed with a
  Developer ID, and the app and DMG notarized and stapled. A universal
  build serves both Mac updater targets from the same signed bundle.
  Windows releases can Authenticode-sign the app, the uninstaller and the
  setup. Silent Windows upgrades accept a bounded `/WAITPID=<pid>` and an
  explicit `/RELAUNCH`.
- **Application updates.** An app with an `updater` section in
  `oxreact.config` can check for, download, verify and install signed
  releases, strict SemVer upgrades only. Releases are signed with
  ML-DSA-65 (FIPS 204), and the signature covers the app identifier,
  target, version, size and SHA-256. `updater.publicKeys` accepts one to
  four keys, so a backup key kept offline can sign the release that moves
  users to a new key set (`publicKey` is the one-key shorthand). Linux
  replaces the AppImage or standalone executable and can relaunch it,
  macOS swaps the `.app` from a verified archive, and Windows runs the
  per-user installer silently. `oxreact update keygen`, `archive`, `sign`
  and `manifest` produce the release. `oxreact build --artifacts-json
  <file>` records the build's outputs for `oxreact update sign
  --from-artifacts <file>`, which signs the AppImage and the Windows setup
  directly and, on macOS, archives the signed `.app` as `.app.tar.gz` and
  signs that once per target. Pages use `native.updater` and Rust modules
  `App::updater()`. See [docs/updater.md](docs/updater.md).
- **Native modules without a checkout.** Add `oxreact-native = "0.5"` to the
  module's `Cargo.toml`, set `native.crate` to its directory and list the
  modules the app uses in `native.modules`, then run `oxreact dev` or
  `oxreact build`. The installed CLI downloads the runtime source for its
  exact version, verifies its SHA-256 and caches it for other apps; the
  module and runtime build with the release's Rust toolchain and locked
  dependencies. For offline builds, preinstall the pinned Rust toolchain,
  the platform SDK, the npm and Cargo dependencies and the matching V8
  archive, set `CARGO_NET_OFFLINE=true`, and point `OXREACT_SOURCE_ARCHIVE`
  at the release tarball or reuse the verified source cache. Runtime-source
  downloads honour `HTTPS_PROXY` and `NO_PROXY`.
- **Typed native commands and events.** `oxreact types` generates
  `oxreact-native.d.ts` for the modules and Cargo features an app enables.
  Include it in the app's `tsconfig.json` and TypeScript checks calls to
  `invoke` and `listen` from `oxreact/native`: command names,
  arguments, results and event payloads. Rust modules can register an
  `Event<P>` and check the payload when sending with `emit_typed`.
  `oxreact types --check` catches missing or stale declarations in CI.
- **Reusable native modules.** A module crate can depend on the public
  `oxreact-native` API and re-export its registrations through `modules()`.
  See [Publish a reusable module](docs/native-modules.md#publish-a-reusable-module).
- **Deep links, file associations and single-instance apps.** Declare
  `shell.urlSchemes` or `shell.fileAssociations` to receive matching URLs
  and documents in JavaScript or Rust, from the initial launch or from
  later opens (including Finder opens on macOS). A second invocation of the
  executable forwards the operands after `--` and its working directory to
  the running app, which can request focus. `shell.singleInstance` enables
  the single-instance part on its own.
- **System tray items** on macOS, Windows, and Linux desktops with a
  StatusNotifier watcher and tray host. Pages and Rust modules create tray
  items, update their icons, tooltips and menus, and handle clicks, with
  the click position where the platform provides it, and menu commands.
  Closing the owning window removes its items.
- **Desktop notifications.** The page `Notification` API and Rust
  notification handles show notifications on Linux (when a notification
  service is running), from signed app bundles on macOS once notification
  permission is granted, and as toasts under the app's Start-menu identity
  on Windows when installed with the per-user installer. While running,
  apps can handle clicks and dismissals, replace a notification by reusing
  a nonempty tag, and close it. On Linux, click events need a notification
  service that supports actions.
- **Global shortcuts.** Register a key combination and receive presses and
  releases while another app has focus. On Wayland, shortcuts need the
  desktop's GlobalShortcuts portal, which can report the trigger the user
  chose. X11, macOS and Windows register directly and report registration
  conflicts. Closing the document releases its shortcuts.
- **Saved window state.** With `shell.windowState: true`, the primary
  window comes back with its size, position, maximized and fullscreen
  state on launch, and a top-level window with an explicit label restores
  when the app opens it again, unless the app passes an explicit size.
  Windows opened with `window.open()` and other unlabelled windows are not
  saved. A missing monitor falls back to the nearest one and the window is
  kept on screen; Wayland restores size and state and leaves placement to
  the compositor. Pages use `native.windowState.save()` and `.restore()`,
  Rust modules `save_state()` and `restore_state()`.
- **Tauri 2 desktop APIs and plugins** through `@oxreact/tauri`:
  deep links (`getCurrent`, `onOpenUrl`), `@tauri-apps/api/tray`
  (`TrayIcon.new` with click actions, `setIcon`, `setTooltip` and
  `close`), notification, global-shortcut, window-state (size, position,
  maximized and fullscreen, when `shell.windowState` is on) and updater.
  Rust cores can reuse their tray menus and handle second launches with the
  sender's operands and working directory.
- **GPU backend fallback and an error dialog.** At startup the runtime
  tries backends in platform order (Windows: Direct3D 12, Vulkan, then
  WARP; Linux: Vulkan, OpenGL ES, then lavapipe; macOS: Metal) until one
  presents a first frame; on Linux and Windows the window stays hidden
  meanwhile. If none works, it writes a diagnostic report to stderr and,
  in an interactive run, shows a native error dialog with platform advice,
  the failed backends and a button that copies the details.
  `OXREACT_GPU_BACKEND` and `OXREACT_GPU_ADAPTER` override the choice. See
  [docs/configuration.md](docs/configuration.md#graphics-backends-and-fallback).
- **AVIF images** in `<img>`, CSS `background-image` and `image-set()`,
  `data:` URIs, Canvas 2D `drawImage` and `createImageBitmap`: 8-, 10- and
  12-bit, 4:0:0 to 4:4:4, straight alpha, limited and full range,
  BT.601/709/2020, and PQ/HLG converted to SDR, honouring `irot` and
  `imir`. Files with premultiplied alpha are treated as broken images.
  `<picture>` and `srcset` source selection are not supported yet, so a
  `<picture>` shows its `<img src>`.

### Changed

- **Lower memory use, mostly on the GPU side.** A window now shares one
  Vello renderer between vector paths and every canvas, instead of adding
  one for each document with a canvas; each held about 165 MiB of GPU
  buffers. wgpu is asked for smaller memory blocks, and atlas pages for
  glyphs, small images and gradients start at 1024 pixels and are dropped
  once empty. V8 starts with a 12 MiB young generation, and the layout
  and V8 worker pools take at most four and two threads instead of one
  per core. With Mesa's software renderer, GPU memory allocated during
  the Excalidraw workload falls from 833 to 325 MiB.
- **Packed apps read their files on demand.** `oxreact build` writes a
  version 2 pack: the app keeps only the pack's index in memory and reads
  each file from its executable when it is needed, after checking the
  file's SHA-256, instead of copying the whole pack into memory at
  startup (about 21 MiB for Excalidraw). A damaged file is reported when
  it is read rather than at startup. The 0.5 runtime still runs version 1
  packs, and packing for an older runtime with `--runtime` still writes
  one.
- **Idle and hidden windows give memory back.** A window that has drawn
  nothing for a minute, or that has been minimized or hidden for a few
  seconds, drops its tile cache and vector renderer and rebuilds them on
  the next frame. A quiet document lets V8 finish its delayed garbage
  collection about 1 and 9 seconds after its last task, and a hidden
  window asks V8 to reduce its memory. On Wayland, where the compositor
  does not report minimizing, only the idle rule applies. With Mesa's
  software renderer, Excalidraw's GPU allocations fall from 245 to
  116 MiB a minute after the last change on screen.
- **Built apps disable three developer and test hooks by default.** The
  test-control endpoint, the alternate pack argument and the
  `OXREACT_OPEN_EXTERNAL_COMMAND` override are off in apps made by
  `oxreact build`. Pass `--developer-hooks` or set `build.developerHooks`
  for test builds; the bare development runtime keeps them.
  Cross-packing a macOS bundle on Linux or Windows now needs `rcodesign`.
- **A smaller Linux runtime.** The x86_64 Linux runtime is linked with
  identical-code folding, which takes about 5.6 MB off it. A packed
  Excalidraw is 101.7 MiB, close to 0.4's 100.9 MiB.
- **Lower peak memory on Linux with a cold GPU driver cache.** With glibc,
  the runtime caps malloc at four arenas and returns freed memory to the
  system once input has stopped for a second. With an empty driver shader
  cache this lowers the Excalidraw peak by about 110 MiB; with a warm
  cache the difference is within measurement noise. A `MALLOC_ARENA_MAX`
  or `glibc.malloc.arena_max` tunable set by the user is left alone.

### Fixed

- **Memory no longer grows with every new inline style or replaced
  stylesheet.** Stylo's rule tree is now collected after each style
  update; before, each distinct inline style kept about 400 bytes for the
  rest of the session.
- **Removed canvases free their GPU textures.** Before, every canvas
  bitmap stayed in GPU memory until its window closed.
- **Headless runs and `oxreact screenshot` no longer keep a growing log**
  of every canvas and bitmap for the life of the process.
- **Native builds on Windows** treat a directory's short and long names as
  the same Cargo dependency; a temporary path such as `C:\Users\RUNNER~1`
  could cause a package collision.

## [0.4.0] - 2026-12-04

0.4.0 is for apps with more than one view: several native windows that
message each other and share storage, same-origin iframes, menu bars on
every platform, visible and styleable scrollbars, files dropped from other
apps, and text that can be selected, copied, cut and pasted. Each is
compared with Chromium on the same platform, and the release passed its
manual checks on Linux, macOS and Windows.

### Added

- **Several native windows.** `window.open("/editor", "editor")` opens an
  app route in its own window, with its own document and JavaScript
  globals, and reuses the named window while it is open; `"_blank"` opens
  a fresh one. Windows share one GPU device, and closing the first window
  leaves the others running. A window handle exposes `postMessage()`,
  `focus()`, `close()` and `closed`, but not the other window's
  `document`. External HTTP and HTTPS links open in the system browser.
- **Messages and storage across windows.** A child replies to its opener
  with `event.source.postMessage()`, and same-origin windows exchange
  messages on a named `BroadcastChannel`, transferring `ArrayBuffer`s.
  They share `localStorage` and IndexedDB, and a child opened by another
  window starts with a copy of its opener's `sessionStorage`.
- **Native and Tauri windows by label.** Rust modules create windows with
  `app.create_window(...)`. Tauri apps use `new WebviewWindow(...)` and
  `WebviewWindow.getByLabel(...)`. The first window is labelled `"main"`,
  or `primaryWindowLabel` (the Tauri helper's `label` option).
- **Menus for every window.** `app.window().set_menu(...)` from Rust or
  `native.window.setMenu(template)` from the page sets a window's menu.
  On Windows each window gets its own menu bar. On macOS the application
  menu is back, the other menus follow the key window, New Window works
  after the last window closes, and any window can veto Quit. On Linux
  each window draws its own menu bar above the page: Alt or F10 opens it,
  the arrow keys move through nested menus, and Escape or an outside
  click closes it and returns the keyboard to the field that had it,
  even inside an iframe. Two-window tests on Wayland, X11 and hidden
  Win32 windows check that each selection reaches only its own window.
- **Same-origin iframes.** Embed another page of the app with `src` or
  inline HTML with `srcdoc` (which wins over `src`). A new frame has a
  readable `about:blank` document at once, and a saved `contentWindow`
  keeps its identity across navigation. Each frame has its own DOM and
  custom element registry; frames exchange messages with
  `postMessage()`, share `sessionStorage` within a window, and nest,
  scroll, clip and stack as in Chromium. Tab and Shift+Tab move through
  frames, and typing, IME composition and pointer input reach the
  focused child. A parent `IntersectionObserver` with the default root
  observes elements inside a child. Removing or navigating a frame
  releases its JavaScript documents: 1,200 attach, navigate and remove
  cycles left one live context. On Linux, the iframe pixel comparisons
  match Chromium (three of four pixel for pixel, the fourth 226 pixels
  off along a rounded, transformed clip), and the pinned iframe Web
  Platform Tests pass 142 of 194 assertions natively and 187 in Chromium.
  Sandboxed frames and external URLs load an empty document and expose
  `null` through `contentDocument`.
- **A React frame preview app.** `apps/frame-preview` renders into an
  iframe with `createPortal`, switches to `srcDoc`, then opens a packaged
  page. All nine checkpoints match Chromium on Linux.
- **Visible, styleable scrollbars.** `scrollbar-width` (`auto`, `thin`,
  `none`), `scrollbar-color`, `scrollbar-gutter` (`stable`,
  `stable both-edges`) and the `::-webkit-scrollbar` pseudo-elements
  (`-thumb`, `-track`, `-button`, `-corner`) style them. Thumb, track and
  arrow colours match Chromium at two display scales on Linux; dragging
  the thumb and clicking the track scroll as far as in Chromium. A
  selector list containing `::-webkit-scrollbar-track-piece` is dropped
  as a whole.
- **Files dropped from other apps.** Dragging files from the desktop or a
  file manager fires `dragenter`, `dragover`, `dragleave` and `drop`, with
  `DataTransfer.types` of `["Files"]` and guessed MIME types during hover,
  and `File` objects in `DataTransfer.files` on drop. Files are read only
  when dropped, and only if a `dragover` listener called
  `preventDefault()`, as in Chromium. Drops reach iframes in child
  coordinates, with Chromium's event order when the pointer moves between
  frames. The position follows the pointer during the drag; on X11, macOS
  and Windows, where winit reports no motion between enter and drop, the
  runtime reads the cursor every frame while a drag hovers. Text, URLs,
  directories and dragging out to other apps are not supported yet.
- **Painted drag images.** Dragging a `draggable` element shows a
  translucent image of it under the pointer, at the point where it was
  grabbed, and `DataTransfer.setDragImage()` with an element, `<img>` or
  `<canvas>` replaces it. Drags that start inside an iframe paint at the
  right place in the window. Moving the image does not repaint the page.
  Screenshot tests check its pixels, and its events match the pinned
  Chromium.
- **App and window icons.** `icon` in `oxreact.config` takes a PNG (512×512
  or larger) or a ready-made `.icns` or `.ico`, and `window.icon` can
  override the window and taskbar icon. `oxreact build` puts the icon in
  the macOS app bundle and in the Windows executable's resources, and
  writes `<name>.png` and a `<name>.desktop` entry beside the Linux
  binary. The runtime also sets it on each window on Windows and X11; on
  macOS and Wayland the bundle and the desktop entry provide it.
- **Editable regions and the text selection.** `contentEditable`,
  `isContentEditable`, `:read-write` and `:read-only` work, and clicking
  or tabbing into an editing host places the caret. Mouse selection
  (drag, double-click a word, triple-click a paragraph, Shift-click),
  Shift+arrow extension and `Selection.modify()` move as Chromium does
  for the platform, including the preferred column on Up and Down.
  `::selection` and `caret-color` paint, only the focused document's
  caret blinks, and an unfocused frame or window shows the inactive
  selection colours. Selection pixels match Chromium on Linux and macOS.
  A selection never crosses an editing host's edge, and a mouse or script
  selection in a host focuses it, as in Chromium. Typing, deletion,
  formatting and IME composition inside editing hosts come in a later
  release.
- **Copy, cut, paste and select all.** Cmd+C or Ctrl+C and
  `execCommand("copy")` copy a selection in the page or an editing host
  as `text/plain` and `text/html`, on the system clipboard too, with
  Windows line endings on Windows as Chromium writes them. Cut and paste
  work in editing hosts with Chromium's `beforeinput` and `input` events;
  pasted HTML loses its scripts and event handlers. Cmd+A or Ctrl+A and
  `execCommand("selectAll")` select an editing host's contents, or the
  page. On macOS, Ctrl+A and Ctrl+E move to the ends of the paragraph.
  Same-origin iframes use their window's clipboard.
- **Focus across frames.** `iframe.contentWindow.focus()` and
  `window.focus()` move the keyboard between frames with Chromium's
  `blur`, `focusout` and `focus` order.
- **Test control for windows and drops.** Test control lists windows,
  drives input and captures frames by window ID, requests a close for one
  window, and sends file drops (`input.drop`; `dropHover()`,
  `dropFiles()` and `dropLeave()` in `OxreactDriver`).

### Changed

- **Scrollbars are visible by default.** Classic scrollbars take up space
  on Linux and Windows; on macOS the system setting chooses classic bars
  or overlay bars that fade after scrolling. Set
  `OXREACT_VISIBLE_SCROLLBARS=0` to hide them as before. Excalidraw and
  the 18 library apps match Chromium at every checkpoint either way.
- **Named access on `window`.** `window.preview` finds a child frame named
  `preview`, then elements with that `id` or `name` (a live
  `HTMLCollection` when there are several), after the window's own
  properties.
- **`DataTransfer.setDragImage()` paints** the image it is given. It was
  recorded but not drawn.
- **`localStorage.setItem()` writes one key** instead of copying the
  store. A burst of 1,000 writes takes 26 ms on Linux, down from 245 ms.
- **Linux builds with an `icon`** write `<name>.png` and `<name>.desktop`
  beside the binary, and later packs of `dist/` leave them out.
- **`Selection.toString()` returns the rendered text,** with line breaks
  for `<br>`, blocks and paragraphs and tabs between table cells, as in
  Chromium. `Range.toString()` stays the nodes' own text.
- **Text fields are as wide as Chromium's** at every display scale and
  for `sans-serif`, `serif` and `monospace`. A default `<input>` was 7px
  wider on a Windows display at 200%.
- **Inset, outset, groove and ridge borders shade as in Chromium.** The
  default iframe border is a grey bevel instead of solid black.
- **Windows scrollbar arrows** are rounded triangles, like Chromium's.
- **On Windows, a drag past an editing host's top or bottom** keeps the
  pointer's horizontal position, as Chromium does there; macOS and Linux
  move to the host's start or end.

### Fixed

- Replacing selected text, `splitText()` and `normalize()` fire
  `selectionchange` when they move the selection; inserting or removing
  nodes moves it silently, as in Chromium.
- `DataTransferItem.getAsFile()` and `getAsString()` return nothing
  during `dragenter` and `dragover`, as the drag data store is protected
  until `drop`.
- An iframe with an invalid `src` has a readable `about:blank` document,
  whose URL becomes `about:blank#blocked` after `load`, as in Chromium.
- Garbage collection could release the first child inserted into a
  document created by script (with `DOMParser`, `createHTMLDocument` or
  `new Document()`) while it was still attached, terminating the runtime.
- On Windows, text typed by auto-type tools, password managers and remote
  input (`SendInput` Unicode packets) was dropped.
- On Windows, the wheel and clicks were ignored after the pointer left the
  window and came back to the same pixel, as after a title bar click,
  until it moved.
- End on a soft-wrapped line stopped before the wrapping space, and Right
  at the wrap seemed to do nothing. Both now move as in Chromium.
- On macOS, Shift with Option or Cmd arrows extends a selection as
  Chromium does there: line and document moves grow it towards the arrow,
  and word moves stop at the anchor.
- An absolutely positioned inline after a trailing `<br>` got no box.
- Moving to the start or end of a paragraph went past `<br>` and line
  breaks to the ends of the whole block.

## [0.3.0] - 2026-12-01

0.3.0 puts a test behind every compatibility claim: an app for each
library the README names, react-dom's own suite on three React versions,
and a support table generated from the code. Frames that change nothing
are no longer rendered again, which cuts idle CPU, memory and typing
latency. Its GPU, window and native-module tests pass on Linux, macOS and
Windows.

### Added

- **Library apps.** One app per library the README names, each with an
  interaction script that runs unchanged in Oxreact and the pinned
  Chromium: Redux Toolkit, Zustand, Jotai, TanStack Query, SWR, React
  Router, TanStack Router, Formik, Floating UI, CSS Modules, marked with
  DOMPurify, emotion and styled-components (`apps/lib-*`). Every DOM
  checkpoint matches and every screenshot is within the app tolerance, on
  Mesa's lavapipe and on a Radeon GPU. CI gates on them, and on the shadcn
  app, which covers Tailwind, Radix, shadcn/ui and React Hook Form.
- **A KaTeX app.** `apps/lib-katex` renders a gallery of formulas with
  `renderToString` and a live preview with `katex.render`, using KaTeX's
  own fonts. Every DOM checkpoint matches Chromium; its screenshots, 0.56
  to 0.57% off, are reported but not enforced while glyph positions still
  differ.
- **A reference app for Monaco and xterm.js.** `apps/workbench` edits
  files in Monaco (completion, hover, find, the context menu in its shadow
  root, the diff editor) and runs a small shell in an xterm.js terminal.
  All 20 DOM checkpoints match Chromium; its screenshots are reported but
  not enforced while glyph positions still differ.
- **react-dom's suite on React 18.3.1 and 19.3.1**, beside 19.0.0, each
  from an unmodified checkout pinned to its tag: 476 of 517 cases pass on
  18.3.1, 520 of 561 on 19.0.0 and 525 of 567 on 19.3.1, and every
  exclusion names its missing feature (`tests/react-dom`). The Node lane
  runs about nine times faster than before.
- **A runtime lane for the excluded react-dom cases.** The cases that need
  the document engine's parser and selector bridges, or native event
  dispatch, run in oxreact-js's document runner: all 41 pass on 19.0.0, all
  42 on 19.3.1, and 33 of 36 on 18.3.1 (`tests/react-dom/runtime`).
- **Web Platform Tests for UI Events, Pointer Events, ResizeObserver and
  IntersectionObserver**: 349 upstream files at the pinned revision, all
  verified in Chromium, with testdriver.js input performed through test
  control in the runtime. 13 of 15 files pass in the Node lane and 92 of
  267 in the runtime, every other file with its expected failures named by
  missing feature (`tests/wpt/ui`). Pen and touch cases run in Chromium
  only.
- **A support table generated from the code** ([docs/support.md](docs/support.md)),
  published on the site: every CSS property Stylo knows, classified by the
  same tables the CSS warnings use, the at-rules Stylo keeps and drops, and
  the Web API names oxreact-dom defines against the pinned Chromium's.
  `cargo test` and `npm test` fail when it is out of date.
- **Memory and typing-latency measurements.** `scripts/measure-excalidraw.sh
  --memory` records Excalidraw's peak resident memory over a reference
  workload, and `--typing` the time from a keydown to the presented frame
  that shows it, in Excalidraw's text tool and a plain textarea. Both fold
  into the release verdict. With `OXREACT_FRAME_TIMELINE`, the frame
  timeline records each input and whether a frame drew new pixels.
- **Windows DLL imports in the packaging check.** It reads the import and
  delay-load tables and passes only when every DLL is part of Windows
  (`node tests/excalidraw/src/windows-dlls.mjs <file.exe>`).
- `@oxreact/tauri` is on npm, published with the other packages, so a
  Tauri app adds it like any other dependency instead of from a checkout.
- The compat drivers can right-click (`contextClick`).
- A documentation website, built with Hugo from the repository's markdown on
  every push to `main` and published on GitHub Pages. It has a search, and
  fails its build on a broken link or anchor (`site/`).
- [Migrating an existing app](docs/migrating.md), a guide to the migration
  skill for the person running it.

### Changed

- **Less rendering work for unchanged frames.** Idle windows reuse the
  encoded scene and skip presenting it again while animation callbacks
  stay paced to the display. Canvas drawing and batches that leave rendered
  state unchanged skip style and layout. Unchanged fragment trees reuse
  their paint. Content that stays at `opacity: 0` skips paint and still
  receives pointer events. With 1,000 Excalidraw elements, idle CPU fell
  from 8.2% to 0.4% of one core on Linux (Radeon RX 9060 XT, nested Hyprland
  at 60 Hz) and from 46.4% to 3.6% on macOS (Apple M4 Pro, Metal). On the
  Mac, Excalidraw's peak RSS fell from 639 to 443 MiB and its p95
  keydown-to-present latency fell from 96.8 to 21.7 ms.
- **Windows:** executables link the C runtime statically, so an app no
  longer needs the Visual C++ redistributable (`VCRUNTIME140.dll`), which
  the 0.2.0 executables imported. `oxreact build` applies the same setting
  to runtimes it builds for native modules.
- Host input runs a microtask checkpoint after each listener, as browsers
  do, so a promise resolved in one click listener settles before the next
  listener runs.
- A focused element that is disabled, hidden or made inert loses focus at
  the next rendering update, with `blur` and `focusout`, as HTML's focus
  fixup rule says. The body becomes the active element.
- `CSS.supports()` and `@supports` answer `false` for a declaration that
  layout or paint ignores, such as `float: left`, `clip: rect(…)`,
  `border-image: …` or `display: table-caption`, so an app takes its
  fallback path. They used to answer from Stylo's parser alone. A value
  that asks for what the engine does anyway, such as `float: none`, is
  still supported. Chromium answers `true` for these declarations.
- CSS warnings judge a property alias as the property it names, so
  `-webkit-backface-visibility`, `-webkit-border-image`,
  `-webkit-background-clip: text`, `-webkit-filter: url()` and
  `-webkit-clip-path: url()` are now reported.

### Fixed

- `navigator.onLine` is `true` in the document, as it already was in
  workers. It was `undefined`, which apps read as offline.
- `fetch` sends `FormData` and `URLSearchParams` bodies with the right
  content type, and `Request`, `Response` and `Body.formData()` read both
  form encodings.
- The `align` attribute of table cells, rows and row groups aligns their
  text, as marked's tables need, and `th` inherits an ancestor's alignment.
- `Object.prototype.toString` names every DOM interface, as React's
  unknown-element warning expects.
- Windows, documents and SVG elements have the global event handler
  properties (`window.onload`, `"onpointerdown" in window`).
- `PointerEvent` has its tilt, twist, angle and predicted-event members,
  and an empty IntersectionObserver `rootMargin` means no margin.
- `document.execCommand('copy')` and `'cut'` work during a user gesture,
  so Monaco's context menu offers Cut and Copy.
- `.class` and `#id` selectors match inside detached subtrees.
- Gradients fill the area before their first stop with that stop's colour,
  and a pixel on a hard stop takes the colour after it.
- The Excalidraw native smoke test reported current memory as peak; it now
  reads the peak.
- Setting a border longhand through `element.style`, such as
  `style.borderBottomWidth`, took no effect.
- A style attribute that `element.style` creates is added to the attribute
  list when something reads it, as in Chromium, so attributes set in
  between serialize before it.
- `innerHTML` of parsed MathML and SVG wrote `:xmlns="…"` for the `xmlns`
  attribute.
- `getComputedStyle` spells `font-family` names as Chromium does, quoting
  names with spaces, and writes used lengths with six significant digits
  (`18px`, not `17.999998px`).
- A negative inline margin pulls the content after it back, as KaTeX's
  root indices need; it was treated as zero.
- Computed font sizes keep their exact value, as in Chromium, instead of
  snapping to 1/60 px (`16.94px`, not `16.9333px`). The vendored Stylo
  carries this as a recorded patch.
- On macOS, Times, Helvetica and Courier get the same ascent adjustment
  as in Chromium, so line heights, baselines, form controls and Canvas
  font boxes match. The library apps and the workbench now match all 160
  DOM checkpoints on Metal. Parley's engine crate is vendored with the
  adjustment in `vendor/parley_engine` (see [NOTICE](NOTICE)).
- On macOS, animations that present every frame ran at about 70 frames
  per second on a 120 Hz display, including in 0.2.0. They now run at
  the display rate.

## [0.2.0] - 2026-11-28

0.2.0 brings the platform features that desktop apps built on React need
beyond a single document: a Rust backend linked into the app, window menus,
Web Workers, Shadow DOM, CSS tables, Range and Selection, and better font
matching. It was checked on a full desktop IDE (React 19, Monaco, xterm.js,
KaTeX and a Tauri 2 Rust backend) as well as on Excalidraw, and its GPU,
window and native-module tests pass on Linux, macOS and Windows.

### Added

- **Native modules.** An app can link its own Rust into its runtime. Mark
  functions with `#[oxreact_native::export]`, group them in
  `oxreact_native::Module`s, and name the crate in `oxreact.config.ts` under
  `native.crate`. `oxreact build` and `oxreact dev` then build an app runtime
  from an Oxreact source checkout (`native.oxreactSource` or
  `OXREACT_SOURCE_DIR`, with that checkout's toolchain and lockfile).
  JavaScript calls commands by name and listens to events the module emits.
  A module runs only if `native.modules` lists it. Sync commands run on a
  blocking thread and async ones on the runtime the network stack already
  owns. Modules can keep managed state, run setup and exit hooks, handle
  close requests, open file dialogs and URLs, and set the window's title,
  zoom and menu. `oxreact pack --native-module <name>` enables a module for a
  prebuilt runtime.
- **Tauri 2 compatibility, as an optional module.** The `oxreact-tauri` crate
  gives a Tauri backend's commands the API they were written against
  (commands, state, events, menu builders, and the dialog and opener
  plugins), and `@oxreact/tauri` provides `window.__TAURI_INTERNALS__`
  over native modules, so a Tauri frontend runs without source changes. Apps
  that don't use it never install or link it. `@oxreact/tauri` is not
  on npm yet; use it from a source checkout, which native modules need
  anyway.
- **Preludes.** `preludes` in `oxreact.config.ts` runs classic scripts, from
  the project or from an installed package, before the app's own, with
  optional globals.
- **Window menus.** A module (`app.window().set_menu(...)`) or the page
  (`window.setMenu(template)` on the native API, in Electron's template
  shape) sets the window's menu: commands, `&` mnemonics, accelerators in
  Electron's and Tauri's syntax (`CmdOrCtrl+Shift+F`), check items,
  submenus, separators and standard roles. Accelerators accept Electron's and Tauri's key names,
  including `Plus` and `CmdOrCtrl++`. An accelerator runs only if the page
  did not cancel the keydown, as Chromium handles non-reserved shortcuts.
- **Web Workers.** Dedicated workers run on their own V8 isolates and
  threads, with `postMessage`, structured clone, `importScripts` and module
  workers.
- **Shadow DOM.** Open and closed shadow roots, slots and slot assignment,
  event retargeting, `:host` and `::slotted`, styled and laid out in the flat
  tree. Constructable stylesheets can be adopted by documents and shadow
  roots.
- **Custom elements.** Autonomous custom elements with their lifecycle
  callbacks and `observedAttributes`.
- **Range and Selection.** Live `Range` and `StaticRange`, the Selection API
  and `selectionchange`, range rects (`getClientRects`,
  `getBoundingClientRect`) and caret hit testing (`caretPositionFromPoint`)
  answered from layout.
- **HTML drag and drop** within the page, driven by pointer input, with
  `DragEvent`, `DataTransfer` and the `ondrag*` handlers.
- **CSS tables.** Tables lay out with the CSS table model (anonymous boxes,
  column widths, `vertical-align` in cells, inline-table baselines) instead
  of a grid approximation.
- **Fonts.** `@font-face` rules match by their weight, style and stretch
  descriptors and by `unicode-range`; `font-variation-settings` and
  `font-optical-sizing` apply variation axes; font-relative units (`ex`,
  `ch`, `cap`, `ic`) resolve against the primary font's metrics; bold and
  italic are synthesized as Chromium does when a family lacks the face.
- **CSS.** `contain` (size and paint containment), `backdrop-filter` and
  `overscroll-behavior` are parsed, and stylesheets linked after startup
  load and fire `load` and `error`.
- **DOM and Web APIs.** Per-tag HTML element interfaces, `Attr` nodes in a
  live `NamedNodeMap`, `document.implementation`, `NodeIterator`, parsing
  into inert documents, `UIEvent` and the `MouseEvent` position members,
  `contextmenu` and `auxclick` for non-primary buttons, Chromium's
  `KeyboardEvent.keyCode`, `document.hasFocus()` and the Page Visibility
  API (the page is hidden while its window is occluded on macOS or
  minimized on Windows), `requestIdleCallback`, User Timing marks and measures, and a
  streaming `TextDecoder` that honours `fatal` and rejects unknown labels.
- **Console output in development.** `console.log` and friends print to
  stderr, with browser-style formatting, in `oxreact dev`, test-control runs
  and when `OXREACT_CONSOLE=1` is set. Shipped apps keep a silent console.
- **CSS warnings** in debug builds now also list declarations Stylo drops
  because the property is behind a preference (such as `scrollbar-width`
  or `writing-mode`) and rules that use `::-webkit-scrollbar`.
- **Tests.** WPT cases for custom elements, Range, Selection, Shadow DOM,
  tables, attributes, traversal and UI event constructors; reftests against
  Chromium for tables, Shadow DOM, `@font-face` matching, `unicode-range`,
  variation axes, containment, `backdrop-filter` and synthetic styles; and
  an end-to-end native module test (`tests/native`).

### Changed

- `SecurityError` and `NetworkError` carry their legacy `DOMException`
  codes.
- Assignments to `element.style` set its `cssText`, as in browsers.
- The `oxreact` package's `bin` path is written the way npm
  publishes it (`dist/cli.js`), so publishing no longer warns.
- **macOS:** Cmd+Q, Cmd+H and Cmd+M now reach the page first, then the
  app's menu, and Quit goes through close-request handling, so a native
  module can keep the window open (for example, to ask about unsaved
  files). To get there, apps no longer show winit's default app menu, so
  the menu bar has no app menu until OS menu bars arrive.

### Fixed

- **macOS and Windows:** characters typed with Option (macOS) or AltGr
  (Windows), such as `@`, `€`, `{` or `\` on many European layouts, are
  inserted into inputs and text areas and fire `keypress`, as in Chromium.
  Ctrl and Command shortcuts still insert nothing.
- **macOS:** Control-click fires `contextmenu`, as in Chromium.
- **macOS and Windows:** the right Meta key (Command, or the Windows key)
  reports `keyCode` 93 on macOS and 92 on Windows, as in Chromium.
- **macOS and Windows:** `@font-face` `local()` finds faces inside font
  collections (`.ttc`), which most macOS and Windows system fonts are.
- `window.resizable: false` in `oxreact.config.ts` is applied. It was
  accepted before but ignored, so windows were always resizable.
- `oxreact build` shows the app build's output (such as `vite build`'s
  progress) as it runs, instead of only on failure.

### Known limitations

- Menus have no visible menu bar yet. They work through their accelerators
  on every platform; a drawn bar on Linux and the OS menu bars on macOS and
  Windows come later.
- Drag and drop works within the page only: no drops from other apps and no
  drag images.
- No shared workers, and `MessagePort`s can't be sent to workers.
- Native modules need an Oxreact source checkout to build the app
  runtime.
- iframes are designed but not built.

## [0.1.0] - 2026-11-27

The first public release, for Linux (x64, arm64), macOS (arm64, x64) and
Windows (x64, arm64).

### Added

- The `oxreact` CLI: `build` packs a React app's build output into one native
  binary (an app bundle on macOS), `dev` runs a Vite dev server with live
  reload in a native window, and `pack`, `inspect` and `screenshot` work on
  packs directly.
- `oxreact` on npm, with the CLI and a prebuilt runtime for each
  platform, and `@oxreact/vite-plugin` for `oxreact dev`.
- Compat mode: unmodified `react-dom` on oxreact-dom, a DOM written in
  JavaScript, running in V8. DOM changes stream as journal records into a
  Rust document that Stylo styles, Taffy and Parley lay out, and wgpu and
  Vello draw on their own thread.
- Upstream Excalidraw v0.18.1 built into a native app without source
  changes, passing the same 20-step end-to-end flow as Chromium on Linux
  (Vulkan), macOS (Metal) and Windows (Direct3D 12).
- Canvas 2D, fonts and `FontFace`, storage, clipboard, file dialogs, text
  input and IME, CSS animations and transitions, scrolling, and the network
  allowlist (`network.allow`).
- `--third-party-notices` on every runtime and app, and
  `THIRD_PARTY_NOTICES.txt` in every binary package.

[Unreleased]: https://github.com/project-oxreact/oxreact/compare/v0.6.1...HEAD
[0.6.1]: https://github.com/project-oxreact/oxreact/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/project-oxreact/oxreact/compare/v0.5.2...v0.6.0
[0.5.2]: https://github.com/project-oxreact/oxreact/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/project-oxreact/oxreact/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/project-oxreact/oxreact/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/project-oxreact/oxreact/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/project-oxreact/oxreact/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/project-oxreact/oxreact/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/project-oxreact/oxreact/releases/tag/v0.1.0
