<p align="center">
  <a href="https://project-oxreact.github.io/oxreact/">
    <img src="docs/media/logo.svg" width="96" height="96" alt="The Oxreact logo">
  </a>
</p>

<h1 align="center">Oxreact</h1>

<p align="center"><b>Run your React app as a native desktop app. No WebView, no bundled browser.</b></p>

<p align="center">
<a href="https://www.npmjs.com/package/@oxreact/cli"><img src="https://img.shields.io/npm/v/@oxreact/cli?style=flat&colorA=111111&colorB=0e639c&label=npm" alt="npm version"></a>
<a href="https://crates.io/crates/oxreact-native"><img src="https://img.shields.io/crates/v/oxreact-native?style=flat&colorA=111111&colorB=0e639c&label=crates.io" alt="crates.io version"></a>
<a href="https://github.com/project-oxreact/oxreact/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/project-oxreact/oxreact/ci.yml?branch=main&style=flat&colorA=111111&label=CI" alt="CI status"></a>
<a href="https://github.com/project-oxreact/oxreact/stargazers"><img src="https://img.shields.io/github/stars/project-oxreact/oxreact?style=flat&colorA=111111&colorB=0e639c&label=stars" alt="GitHub stars"></a>
<a href="scripts/npm/README.md#minimum-nodejs-version-for-users-22180"><img src="https://img.shields.io/node/v/@oxreact/cli?style=flat&colorA=111111&colorB=0e639c&label=node" alt="Node.js version"></a>
<a href="#compatibility"><img src="https://img.shields.io/badge/react-18.3%20%7C%2019-0e639c?style=flat&colorA=111111" alt="React 18.3 and 19"></a>
<a href="#platforms"><img src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-0e639c?style=flat&colorA=111111" alt="Linux, macOS and Windows"></a>
<a href="#licence"><img src="https://img.shields.io/badge/licence-MIT-0e639c?style=flat&colorA=111111" alt="MIT licence"></a>
</p>

*Oxreact was called Strange Quark up to 0.5.0; the
[0.5.1](CHANGELOG.md#051---2026-12-09) and [0.5.2](CHANGELOG.md#052---2026-12-09)
release notes list what the rename changes.*

> Oxreact has no browser inside. Your app's JavaScript runs on real
> `react-dom` in V8, and Oxreact styles, lays out and draws the page itself
> with [Stylo](https://github.com/servo/stylo),
> [Taffy](https://github.com/DioxusLabs/taffy),
> [Parley](https://github.com/linebender/parley), [wgpu](https://wgpu.rs)
> and [Vello](https://github.com/linebender/vello): one process, one binary.
> [Docs](https://project-oxreact.github.io/oxreact/)

![Oxreact Workbench in its own desktop window on Linux, title bar and window buttons included: switching tabs, Ctrl+Space completion, TypeScript hover, Ctrl+F find, xterm.js terminal commands, and side-by-side Monaco diff view](docs/media/workbench-demo.gif)

*`apps/workbench`: an unmodified React 19 + Vite app running Monaco Editor and
xterm.js natively in Oxreact, recorded in real time in its window on Linux
(Hyprland) with the 0.5.2 release runtime. The sample project is in memory
and the shell is an in-process demo, not a real PTY.*

**Contents:** [Why](#why) · [Install](#install) · [Try it](#try-it) ·
[Results](#results) · [How it works](#how-it-works) ·
[Compatibility](#compatibility) · [Platforms](#platforms) ·
[Commands](#commands) · [Distributing your app](#distributing-your-app) ·
[Building from source](#building-from-source) · [Security](#security) ·
[Documentation](#documentation) · [Licence](#licence) ·
[Community](#community)

## Why

Electron ships a whole browser with every app, and Tauri's look and Web APIs
change with each operating system's WebView. Oxreact keeps the React app and
replaces the browser.

- **Your app, unmodified.** The Vite, webpack, Parcel or Rsbuild React app
  you already have runs as it is: its components and npm libraries, on real
  `react-dom` 18.3 or 19. Oxreact does not change your source or your build
  config.
- **The same renderer everywhere.** Layout and drawing are native and the
  same on Linux, macOS and Windows, not whatever WebView the system has.
- **One binary.** `oxreact build` writes one executable (an `.app` on macOS,
  an `.exe` on Windows) and an installer: an AppImage, a DMG or a per-user
  NSIS installer.
- **A desktop app, not a web page.** Several windows, menu bars, tray items,
  notifications, global shortcuts, deep links, file associations and signed
  updates, and Rust native modules when you need the file system, a PTY or
  SQLite.
- **Usable with a screen reader.** Each window publishes an accessibility
  tree through AccessKit: AT-SPI on Linux, NSAccessibility on macOS and UI
  Automation on Windows. Names, roles and states are checked against
  Chromium's tree.
- **Debuggable.** Chrome DevTools or VS Code for your JavaScript, React
  DevTools for your components, and overlays for layout and painting. See
  [Debugging](docs/debugging.md).
- **Checked against Chromium.** Every library app in [`apps/`](apps/) runs
  the same interaction script in Oxreact and in the pinned Chromium, and the
  DOM must match at every checkpoint. See [Results](#results).

| Approach | Engine | Process model | Trade-off |
| --- | --- | --- | --- |
| **Electron** | Bundled Chromium + Node.js | Multi-process (main, renderer, GPU, utility) | Full browser compatibility, large runtime and memory footprint |
| **Tauri** | OS WebView (WebKit / WebView2) + Rust | Host process + OS WebView processes | Tiny binary, but layout and Web APIs vary across OS WebView versions |
| **Electrobun** | OS WebView / CEF + Bun | Host process + WebView processes | Fast JS runtime, still renders through a WebView or bundled browser |
| **Oxreact** | V8 + native Stylo / Taffy / Parley / wgpu / Vello | **One process, no WebView, no bundled browser** | Consistent native renderer across Linux, macOS, and Windows; supports client-rendered React SPAs rather than the full web platform |

## Install

Paste this into your coding agent, in your React app:

```text
Make this React app a native desktop app with Oxreact: run npm install -D @oxreact/cli, then npx oxreact build, and fix what the build reports until the app in dist/ starts.
```

Or install it yourself, inside your project:

```sh
npm install -D @oxreact/cli            # the CLI and the prebuilt runtime for your platform
npm install -D @oxreact/vite-plugin    # only for oxreact dev, with Vite 6, 7 or 8
```

**Requirements:** Node.js **>= 22.18.0**. `@oxreact/cli` fetches the runtime for
your platform through an optional dependency (`@oxreact/cli-<os>-<cpu>`).
Node 26 is only needed to [build Oxreact from source](#building-from-source).

**Agents:** the [`oxreact-migrate`](skills/oxreact-migrate/SKILL.md) skill
moves a Next.js, Remix, TanStack Start, Electron, Tauri or Electrobun app to
Oxreact and reports whether it works, with measurements. See
[Migrating an existing app](docs/migrating.md).

## Try it

No React app at hand? This creates one with Vite and builds it as a
native app:

```sh
npm create vite@latest oxreact-demo -- --template react-ts --no-interactive
cd oxreact-demo
npm install -D @oxreact/cli
npx oxreact build
./dist/oxreact-demo   # open dist/oxreact-demo.app on macOS, dist\oxreact-demo.exe on Windows
```

In your own app, after [installing](#install):

```sh
npx oxreact build
./dist/<app>          # dist/<app>.app on macOS, dist\<app>.exe on Windows
```

`build` runs your app's build, packs the output onto the runtime and writes
one executable, plus an installer for the platform it runs on in
`dist/installers/`. For live reload with React Fast Refresh in a Vite app:

```sh
npx oxreact dev
```

Settings are optional and live in `oxreact.config.ts`
([full configuration and CLI reference](docs/configuration.md)):

```ts
// oxreact.config.ts
import { defineConfig } from "@oxreact/cli";

export default defineConfig({
  name: "my-app",
  window: { title: "My App", width: 1280, height: 800 },
  build: {
    command: "npm run build",  // detected if omitted
    distDir: "dist",           // dist/ or build/
    env: { VITE_API_URL: "https://api.example.com" },
  },
  network: {
    allow: ["api.example.com"],  // hosts fetch and WebSocket may reach
  },
});
```

## Results

Unmodified apps and libraries, run in Oxreact and in the pinned Chromium.
Every row links to the full measurements.

| What runs | Behaviour | Speed and size |
| --- | --- | --- |
| [Excalidraw v0.18.1](docs/excalidraw.md), upstream with zero source patches | 20/20 end-to-end checkpoints match Chromium on Linux (Vulkan), macOS (Metal) and Windows (Direct3D 12); 10/10 scene screenshots within 0.5% (max 0.458%) | **87.5 ms** median windowed startup and **308.1 MiB** peak RSS on Linux (RX 9060 XT); **300/300** on-time 60 Hz frames panning 1,000 elements; **25.2 ms** p50 typing latency; one file of **95.8 MiB** on Linux, **85.1 MiB** (signed `.app`) on macOS, **90.8 MiB** (`.exe`) on Windows |
| [Library apps](#compatibility) for state, routing, styling, UI primitives, forms, virtualization and editors | DOM identical to Chromium at every checkpoint; screenshots within 0.5% (`workbench` and `lib-katex` reported, not gated) | |
| [`react-dom`'s own test suite](tests/react-dom/) | Runs unmodified on React 18.3.1, 19.0.0 and 19.3.1 | |
| [`oxreact dev` on `apps/shadcn`](tests/results/interactive-apps/dev-loop.json) | React Fast Refresh keeps state | Save to presented frame: **p50 37.24 ms** (min 17.2 ms, max 51.25 ms) |
| [Idle Excalidraw, 1,000 elements](CHANGELOG.md#030---2026-12-01) | Unchanged frames reuse the encoded scene; `requestAnimationFrame` stays paced to the display | Idle CPU from **8.2% to 0.4%** of a core on Linux (RX 9060 XT, 60 Hz) and from **46.4% to 3.6%** on macOS (Apple M4 Pro) |

Oxreact is not a browser. It runs client-rendered React apps, not the whole
web platform; [Compatibility](#compatibility) lists what it does not
support yet.

## How it works

**React stays as published.** Upstream `react` and `react-dom` run
unmodified in V8 against a DOM written in JavaScript. A library that works on
`react-dom` in Chrome and uses only the APIs Oxreact implements works without
patches or aliases.

**Writes batch, reads are synchronous.** A DOM mutation appends a record to a
journal and never leaves JavaScript. The journal streams into a Rust document,
which Stylo styles and Taffy and Parley lay out. Reads that need style or
layout flush the journal first, so JavaScript always sees current values.

**Native drawing.** wgpu and Vello draw each frame on a render thread, on
Vulkan, Metal or Direct3D 12, with fallbacks to OpenGL ES, lavapipe or WARP.

**One binary.** `oxreact build` packs your app's built files into an
`.oxpak` and appends it to the prebuilt runtime for the platform: one
executable, or a signed `.app` bundle on macOS.

**Calling Rust.** Need file system access, a real PTY, SQLite, or an existing
Rust backend? Expose Rust functions with `#[oxreact_native::export]` as a
native module, linked into your app's runtime and called from JavaScript by
name. Tauri 2 apps can opt into `@oxreact/tauri` and `oxreact-tauri` to keep
their commands and events unchanged. See [Native modules](docs/native-modules.md).

**Feature detection tells the truth.** APIs Oxreact does not implement stay
undefined, and `CSS.supports()` / `@supports` answer `false` for ignored CSS
properties and values, so apps take their fallback paths cleanly.

The [Architecture](docs/architecture.md) document covers each module.

## Compatibility

| Works with | Doesn't support yet |
| --- | --- |
| Client-rendered **React 18.3 / 19** SPAs (Vite, webpack, Parcel, Rsbuild) | **Meta-frameworks** with a server: Next.js (including static export), Remix, React Router framework mode, TanStack Start |
| Unmodified `react-dom` and common state, routing, styling, UI, form, and Canvas 2D npm libraries | **React Native** (Oxreact targets `react-dom`) |
| Live reload + React Fast Refresh (`oxreact dev` with Vite 6, 7, and 8) | **WebGL / three.js** (a native GPU view is planned instead) |
| Optional Rust **native modules** (file system, PTY, SQLite, or a Tauri 2 backend), several app windows, and menu bars on Linux, macOS and Windows | **`contenteditable` rich-text editors** (Lexical, Slate, ProseMirror, TipTap) and service workers |
| Same-origin iframes for React portals, inline previews and packaged HTML pages | External pages and sandboxed iframe content |
| **Screen readers** through AccessKit: AT-SPI on Linux, NSAccessibility on macOS, UI Automation on Windows | Checks with Orca, VoiceOver, NVDA, JAWS and Narrator (the trees are checked with scripted drivers and against Chromium so far) |

Each library below is exercised by an app in [`apps/`](apps/) whose interaction
script runs unchanged in Oxreact and in the pinned Chromium. DOM state at
every checkpoint must match Chromium exactly, and CI gates on every app below
within a 0.5% screenshot tolerance (except `workbench` and `lib-katex`, whose
screenshots still differ slightly in glyph positions and are reported rather
than gated).

| Kind | Libraries | Checked by |
| --- | --- | --- |
| State and data | Redux Toolkit, Zustand, Jotai, TanStack Query, SWR | `lib-redux`, `lib-zustand`, `lib-jotai`, `lib-tanstack-query`, `lib-swr` |
| Routing (library mode) | React Router, TanStack Router | `lib-react-router`, `lib-tanstack-router` |
| Styling | Tailwind CSS v4, CSS Modules, emotion, styled-components | `shadcn`, `lib-css-modules`, `lib-emotion`, `lib-styled-components` |
| UI primitives | Radix UI, shadcn/ui, Floating UI | `shadcn`, `lib-floating-ui` |
| Forms | React Hook Form, Formik | `shadcn`, `lib-formik` |
| Virtualization | TanStack Virtual (10,000 rows) | `virtual-list` |
| Canvas | Canvas 2D | Excalidraw end-to-end flow |
| Editors and content | Monaco Editor, xterm.js, KaTeX, marked, DOMPurify | `workbench`, `lib-katex`, `lib-markdown` |

The generated [support table](docs/support.md) lists every CSS property,
at-rule, and Web API interface against the pinned Chromium.

<details>
<summary>Screenshot: Workspace Settings (Tailwind v4, Radix UI, React Hook Form)</summary>

![Workspace Settings app built with Tailwind CSS v4, Radix UI, and React Hook Form running natively in Oxreact](docs/media/shadcn-settings.png)

*`apps/shadcn`: Tailwind CSS v4, Radix UI (Tabs, Dialog, Popover, DropdownMenu), and React Hook Form running natively in Oxreact.*

</details>

### What works

- **Client-rendered React 18.3 and 19 apps** on real `react-dom` (tested
  against `react-dom`'s own suite on 18.3.1, 19.0.0, and 19.3.1).
- **Modern styling and interaction:** CSS layout, Flexbox, Grid, tables, CSS
  animations/transitions, CSS-in-JS, custom elements and Shadow DOM,
  constructable stylesheets, `@font-face`, AVIF images, text editing and IME, wheel/keyboard
  scrolling, visible scrollbars styled with `scrollbar-color` or
  `::-webkit-scrollbar`, mouse and keyboard text selection with copy, cut,
  paste and select all, HTML drag and drop with painted drag images, and
  `oxreact dev` HMR.
- **Desktop integration:** several windows that message each other and share
  storage, same-origin iframes, menu bars on every platform, files dropped from
  other apps, app and window icons from `oxreact.config`, tray items,
  notifications, global shortcuts, deep links and file associations,
  single-instance apps and saved window state.
- **Accessibility:** one AccessKit tree per window for AT-SPI,
  NSAccessibility and UI Automation, covering headings, controls, tables,
  lists, editable text and its caret, and same-origin iframes; assistive
  actions reach the page as trusted events; `a11y.dump` reports the tree for
  tests. See [Accessibility](docs/accessibility.md).
- **Developer tools:** `oxreact dev` can attach Chrome DevTools or VS Code to
  your JavaScript, React DevTools to your components, and draw overlays or
  report forced layouts; sessions can be recorded and replayed. See
  [Debugging](docs/debugging.md).
- **Distribution:** an installer for each platform (AppImage, DMG, per-user
  NSIS installer), a documented signing and notarization path, and updates
  from releases signed with the app's own keys.
- **Web platform APIs:** `fetch`, `WebSocket`, `EventSource`, dedicated Web
  Workers, Canvas 2D, `localStorage`, `indexedDB`, `crypto` / `SubtleCrypto`,
  clipboard, file dialogs, `Range`/`Selection`, `ResizeObserver`,
  `IntersectionObserver`, and `MutationObserver`.
- **Real desktop apps:** Excalidraw v0.18.1 unmodified, Monaco + xterm.js
  workbenches, and desktop IDEs backed by Rust native modules (including a real
  PTY, git, search, and tab drag and drop).

## Platforms

| Platform | GPU | `oxreact build` output | Status |
| --- | --- | --- | --- |
| Linux x64 and arm64, glibc 2.35+ (Wayland and X11) | Vulkan, falling back to OpenGL ES, then lavapipe | `dist/<name>` and an AppImage | Excalidraw and GPU/library suites pass on x64; CI runs GPU tests on Mesa lavapipe on every push. arm64 binaries are built for release (not yet hardware-tested) |
| macOS 12+ (Apple Silicon and Intel) | Metal | `dist/<name>.app`, signed ad hoc, and a DMG | Excalidraw, GPU, window, native-module, and library DOM checks pass on Apple Silicon |
| Windows 10+ (x64 and arm64) | Direct3D 12, falling back to Vulkan, then WARP | `dist\<name>.exe` and a per-user installer | Excalidraw passes on x64 (RTX 4060 Ti). Static CRT linking (no Visual C++ redistributable required); tests, native modules, and `oxreact dev` also pass on arm64 |
| Android, iOS, embedded Linux | | | Planned |

On Linux, glibc 2.35+ means Ubuntu 22.04, Debian 12, Fedora 36, or newer. On
macOS, `dist/<name>.app` passes `codesign --verify --strict` and can be
re-signed and notarized with your own identity (`open dist/<name>.app`).

## Commands

| Command | What it does |
| --- | --- |
| `oxreact build [dir]` | Run the app's build and pack the output into a native app, with an installer for this platform |
| `oxreact dev [dir]` | Start Vite with `@oxreact/vite-plugin` and open the app in a native window, with live reload and React Fast Refresh |
| `oxreact pack <web-dir>` | Pack a built directory without running a build: an `.oxpak` (`--out`) or a standalone app (`--binary`) |
| `oxreact types [dir]` | Generate `oxreact-native.d.ts` for the app's native modules (`--check` fails when it is stale) |
| `oxreact update keygen` / `archive` / `sign` / `manifest` | Make an update signing key, sign release files and write the update manifest |
| `oxreact dev --inspect[=HOST:PORT]` | Debug the app's JavaScript from Chrome DevTools or VS Code on loopback (default port 9229); `--inspect-brk` also stops before the first statement |
| `oxreact dev --react-devtools[=HOST:PORT]` | Connect the standalone React DevTools (`npx react-devtools`, same version as `react-devtools-core` in the app) to the first window; dev only |
| `oxreact dev --debug-overlays=<list>` | Draw developer overlays (`layout`, `layout-all`, `paint-flash`, `layers`, `tiles`, `overdraw`, `atlas`, or `all`) over the window |
| `oxreact dev --forced-layout` | Warn when a layout read forces the engine to lay out because the DOM just changed, with both code sites |
| `oxreact dev --record-journal <file>` | Record the session's journal and frames to a file for `oxreact replay` |
| `oxreact replay <file>` | Play a recording back through the engine without running JavaScript; `--out` writes the last frame and `--frames-dir` every frame as PNGs |
| `oxreact screenshot <input> --out <png>` | Render an HTML file, a directory, an `.oxpak` or a packed app headlessly to a PNG (`--overlays` draws developer overlays) |
| `oxreact inspect --dump-pack <file>` | List and validate what is in an `.oxpak` or a packed app |
| `oxreact inspect --journal <file>` | Summarize a journal recording |

Run them through your project (`npx oxreact ...`) so they find the installed
runtime. Every command prints its options with `--help`, and the
[CLI reference](docs/configuration.md#the-oxreact-cli) lists them all.

For local engine comparisons, see the [experimental compact runtime](docs/compact-aot.md).
The default build still uses V8.

## Distributing your app

Built apps contain the Oxreact runtime, which includes third-party
software (V8, Stylo, and others) whose licences require shipping their notices
alongside your binary:

```sh
./dist/my-app --third-party-notices > THIRD_PARTY_NOTICES.txt                         # Linux
dist/my-app.app/Contents/MacOS/my-app --third-party-notices > THIRD_PARTY_NOTICES.txt  # macOS
.\dist\my-app.exe --third-party-notices > THIRD_PARTY_NOTICES.txt                      # Windows (PowerShell)
```

The same file is in [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt) and in
each `@oxreact/cli-<os>-<cpu>` package.

`oxreact build` also writes an installer for the platform it runs on to
`dist/installers/`, and apps can update themselves from releases you sign. See
[Distribution](docs/distribution.md) and [Application updates](docs/updater.md).

## Building from source

Use these steps to develop Oxreact itself. App authors can install the
npm CLI and build Rust modules using the matching release source. See the
[native module prerequisites](docs/native-modules.md#what-you-need).

For a framework checkout, install the following tools:

- **Linux** with a Vulkan driver, `pkg-config`, and fontconfig headers
  (`libfontconfig1-dev` on Debian/Ubuntu); **macOS 12+** with Xcode command
  line tools (`xcode-select --install`); or **Windows 10+** with Visual Studio
  Build Tools ("Desktop development with C++");
- **Rust** via [rustup](https://rustup.rs) (installs the pinned toolchain in
  `rust-toolchain.toml`);
- **Node.js 26**.

```sh
git clone https://github.com/project-oxreact/oxreact.git
cd oxreact
git submodule update --init   # only needed for the Excalidraw target
npm install
npm run build --workspaces --if-present
cargo build --workspace
node node_modules/playwright-core/cli.js install chromium
scripts/check.sh              # node scripts/check.mjs on Windows
```

Build the stripped release runtime (`target/dist/`) with:

```sh
cargo build --profile dist -p oxreact-host --bin oxreact-runtime -p oxreact-cli --bin oxreact
```

## Security

An app's JavaScript is trusted code: Oxreact exposes only the web APIs it
implements, but it is not a sandbox for hostile code the way a browser tab
is, so don't load untrusted remote scripts into an app. `network.allow` keeps
`fetch` and `WebSocket` to the hosts you list. `oxreact build` turns off the
developer and test hooks in the apps it builds unless you ask for them with
`--developer-hooks`.

Report vulnerabilities privately, as [SECURITY.md](SECURITY.md) describes.

## Documentation

Full docs are published at
[project-oxreact.github.io/oxreact](https://project-oxreact.github.io/oxreact/):

- [Configuration and CLI reference](docs/configuration.md) — `oxreact.config.ts`, commands, flags, and environment variables.
- [Support table](docs/support.md) — every CSS property, at-rule, and Web API interface generated from the code.
- [Accessibility](docs/accessibility.md) — the accessibility tree, platform adapters, assistive actions, and `a11y.dump`.
- [Debugging](docs/debugging.md) — Chrome DevTools and VS Code, React DevTools, overlays, forced-layout warnings, and error reporting.
- [Native modules](docs/native-modules.md) — calling Rust from JavaScript, menus, window control, and Tauri 2 compatibility.
- [Migrating an existing app](docs/migrating.md) — porting a Next.js, Remix, TanStack Start, Electron, Tauri, or Electrobun app.
- [Architecture](docs/architecture.md) — module-by-module design.
- [Excalidraw measurements](docs/excalidraw.md) — full Linux, macOS, and Windows test tables and evidence links.
- [Roadmap](ROADMAP.md): milestones, budgets, and open design decisions on the way to v1.0.
- [Changelog](CHANGELOG.md) — release notes by version.
- [Releasing](scripts/npm/README.md) — staging and publishing the npm packages.

## Licence

MIT. See [LICENSE](LICENSE). Third-party code in this repository is listed in
[NOTICE](NOTICE), and third-party software in shipped binaries in
[THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).

## Community

Questions and ideas in [Discussions](https://github.com/project-oxreact/oxreact/discussions),
bugs and requests in [issues](https://github.com/project-oxreact/oxreact/issues).
[CONTRIBUTING.md](CONTRIBUTING.md) has the contributor quickstart, test
commands and AI contribution policy, and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
the community standards. Repository conventions for people and agents live in
[AGENTS.md](AGENTS.md).
