# Working on Oxreact

These rules apply to everyone who changes this repository, people and
agents alike.

## What the project is

Oxreact runs unmodified React apps, react-dom included, as native apps
with no WebView. v0.1.0 turns upstream **Excalidraw v0.18.1** into a native
app on Linux, macOS and Windows without changing a line of Excalidraw's
source.

[docs/architecture.md](docs/architecture.md) is the design. Follow it. Where
it turns out to be wrong or silent, don't decide alone: open an issue that
describes the problem and the options.

The supported scope is the desktop: Linux (Wayland and X11, Vulkan), macOS
12+ (Metal) and Windows 10+ (Direct3D 12), in Compat mode (react-dom on
oxreact-dom) on V8, with accessibility through AccessKit. Direct mode,
QuickJS-ng, mobile, embedded and the web target are out of scope for now;
open an issue before working on any of them.

## Areas

The code is split into areas. Each covers a set of paths, and a commit's
area prefix names the area it changes. Keep a change within one area where
you can.

| Area | Paths |
| --- | --- |
| dom | `packages/@oxreact/dom` (the JavaScript DOM, events, CSSOM, observers, timers, History and every Web API facade, including Canvas 2D's recorder, FontFace, storage, crypto, clipboard and files, and the journal encoder); `crates/oxreact-js` (the V8 embedding, module loader, event loop, `__oxreact` bindings, structuredClone); `crates/oxreact-journal`; `crates/oxreact-net`; `crates/oxreact-native` and `crates/oxreact-native-macros` (native modules for apps) |
| engine | `crates/oxreact-mirror`, `crates/oxreact-style`, `crates/oxreact-layout`, `crates/oxreact-text`, `crates/oxreact-assets`, `crates/oxreact-a11y`, and code forked from Blitz |
| gpu | `crates/oxreact-paint`, `crates/oxreact-compositor`, `crates/oxreact-gpu` (with `shaders/*.wgsl`), `crates/oxreact-canvas`, `crates/oxreact-updater`, `crates/oxreact-host` (with the `oxreact-runtime` binary that wires the areas together) |
| tools | `crates/oxreact-cli`, `packages/oxreact`, `packages/@oxreact/vite-plugin`, the optional compatibility modules (`packages/@oxreact/tauri`, `crates/oxreact-tauri`, `crates/oxreact-tauri-macros`), `npm/` (the per-platform binary packages), `tests/`, `apps/`, `vendor/`, `.github/`, `scripts/`, `deny.toml`, the root `Cargo.toml` and `package.json`, `rust-toolchain.toml` |
| docs | `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `LICENSE`, `NOTICE`, `AGENTS.md`, `docs/`, `skills/`, `site/` (the documentation site) |

**Shared types.** `crates/oxreact-types` holds one module per seam between
areas. A change to a module affects both sides of its seam: the commit body
says how it affects the other area, and review covers both.

| Module | Area | Other side |
| --- | --- | --- |
| `journal` | dom | engine |
| `a11y` | engine | gpu |
| `fragment` | engine | gpu |
| `engine` | engine | dom |
| `render` | gpu | engine, dom |
| `host` | gpu | dom |
| `native` | dom | gpu |
| `pack` | tools | engine |
| `id`, `geometry`, `scroll`, and the rest of the crate | shared | all |

**Wiring.** When a change needs a small edit in another area to connect it
(adding a crate to `[workspace.dependencies]`, one call site, or one line in
a list), put that edit in its own small commit. A larger change to another
area is its own pull request.

**Blockers.** When another area's code blocks a change, don't work around
it inside that area. Build against a stub in your own area, and open an
issue that says exactly what you need.

## Languages and code

- **Rust** for crates: edition 2024, the toolchain pinned in
  `rust-toolchain.toml`, and `[lints] workspace = true` in every crate.
- **`unsafe`** is denied across the workspace. Only `oxreact-js` (V8) opts in
  at the crate root. `oxreact-mirror` opts in only in the module that
  implements Stylo's DOM traits. In `oxreact-host`, narrow `unsafe` opt-ins are
  limited to: the Windows named-pipe transport (`control/pipe.rs`) for Win32
  calls std does not wrap; the macOS Launch Services receiver
  (`window/apple_events.rs`) to initialize its Objective-C subclass and register
  its URL and document selectors with `NSAppleEventManager`; Windows `window/win32_menu.rs` to attach and detach
  a muda menu on the live winit HWND on its owning thread; Linux
  `drop_wayland.rs` to attach a private `wl_data_device` queue to winit's
  `wl_display` and read `wl_surface` object IDs; Windows/macOS
  `drop_cursor.rs` to query the live cursor position on an OS file drop (X11
  uses safe `x11rb`); Linux glibc `memory.rs` to call `mallopt` and
  `malloc_trim`, which std does not wrap; and `crash_signal.rs`, whose one
  `unsafe impl crash_handler::CrashEvent` hands the crashing thread's context
  to the already connected crash monitor without allocating or taking locks. In `oxreact-assets`, the only opt-in is the `ffi` module
  in `src/avif.rs`, which calls rav1d's C ABI (`dav1d_*`); the crate root stays
  denied. Every `unsafe` block or `unsafe fn` impl carries a `// SAFETY:`
  comment. Prefer a maintained safe crate, `bytemuck` and safe wgpu APIs; a
  new opt-in needs agreement in an issue first.
- **TypeScript** (strict) for packages, shipped as ESM. oxreact-dom must run
  unbundled both in Node, for its own tests, and in oxreact-js.
- **No new C or C++** beyond what a crate's build already pulls in, such as
  V8's prebuilt library.

## Licences

The project is MIT. Every new source file starts with
`SPDX-License-Identifier: MIT`.

Dependencies may come in only under MIT, Apache-2.0, BSD-2/3-Clause, ISC,
Zlib, Unicode-3.0, CC0, 0BSD or BSL-1.0, CC-BY-4.0 for data (such as
caniuse-lite), or MPL-2.0 as a dependency (Stylo and its crates). A patched MPL-2.0 file stays under MPL-2.0 and in its original
place, and the patch is recorded, as `vendor/stylo/PATCHES.md` and `NOTICE`
do for Stylo. Nothing under the GPL, LGPL or AGPL goes into a crate, a
package or a build output; a GPL tool that is only run is fine.

Test apps under `apps/` and test fixtures may also use fonts under the SIL
OFL-1.1, such as KaTeX's, never in a crate or a published package. A
package that only test apps install and that no build output contains may
come in under another permissive licence when `scripts/check-licenses.mjs`
names it, with the licence and the reason, in `APP_ONLY_EXCEPTIONS`; the
check fails if a workspace outside `apps/` comes to depend on it.

Code copied or forked into the repository keeps its original copyright
header and is recorded in `NOTICE` with its licence and exact commit.
`deny.toml` (cargo-deny) and the npm licence check in `scripts/` enforce
these rules.

## Compatibility

- **Apps stay unmodified.** Do not fork, patch or alias React, react-dom or
  any app's source, including `vendor/excalidraw`. Making them work is the
  DOM's job.
- **Feature detection tells the truth.** Do not define an API Oxreact
  does not implement. Where a stub is unavoidable, it must behave like a
  browser that lacks the feature, so the app's fallback path runs.
- **Chromium is the reference.** Behaviour and pixels are compared against
  the pinned Chromium (`scripts/chromium-path.mjs`). A deliberate difference
  needs agreement in an issue first.

## Building and testing

- `cargo build --workspace` and `cargo test --workspace` build and test all
  Rust. Tests must pass with no window system. Tests that need a GPU or a
  window are `#[ignore]`d or gated on `OXREACT_GPU_TESTS=1` or
  `OXREACT_WINDOW_TESTS=1`.
- `npm install` and `npm test` at the root install and test every package.
- `cargo run -p oxreact-cli -- <command>` runs the `oxreact` CLI: `dev`, `build`,
  `pack`, `screenshot` and `inspect`.
- `scripts/check.sh` runs everything a push must pass; it wraps
  `node scripts/check.mjs`, which Windows runs directly.
  `scripts/check-lavapipe.sh` runs the GPU tests on Mesa's software adapter.
- On macOS, `oxreact build` writes an app bundle, `dist/<name>.app`: the
  runtime in `Contents/MacOS`, the pack in `Contents/Resources/app.oxpak`,
  and an ad-hoc signature over the whole bundle. Linux and Windows get one
  binary with the pack appended.
- `scripts/npm/README.md` says how the npm packages are staged, checked
  and released.
- `node site/build.mjs` builds the documentation site from the markdown
  that `site/pages.json` lists, and fails on a broken link or anchor. A doc
  joins the site by a line in that file; `site/README.md` has the rules.
- Build output goes under `target/`, `build/` or `dist/`, never into git.

## Working rules

- **Tests with every change.** Each change comes with the test that shows
  it works: a unit or property test, a WPT case, a reftest against Chromium,
  a react-dom suite case or an app interaction script.
- **Timeouts.** Wrap anything that may not end in a timeout (`timeout`,
  or `node scripts/with-timeout.mjs <seconds> <command>` where there is no
  `timeout`, as on macOS and Windows): windows, Chromium, dev servers, GPU
  tests and watchers. Prefer headless runs, keep
  windows short-lived, and leave no process running when you stop.
- **Commits.** The message is `area: lowercase imperative summary`, where
  the area is `dom`, `engine`, `gpu`, `tools` or `docs`, followed by a body
  that says why. One topic per commit. **No `Co-Authored-By`,
  `Generated-with`, `Assisted-by` or similar trailers.**
- **Pull requests.** Rebase on `main` and run the checks your change
  touches before you open or update one. Never force-push `main`, rewrite
  its history, or delete shared branches or tags.
- **Pull request descriptions.** Say what changed and why, give the
  evidence (test output or screenshot paths), and list anything left open
  or needing a decision.
