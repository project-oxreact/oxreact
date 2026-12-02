# Contributing to Strange Quark

Thanks for helping make Strange Quark better! Whether you're fixing a CSS or
DOM gap, adding a library test app, improving docs, or reporting a bug, this
guide gets you from clone to pull request.

By participating, you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Quickstart

### 1. Prerequisites

To build Strange Quark from source, you need:

- **Rust** via [rustup](https://rustup.rs) (automatically picks up the toolchain
  pinned in `rust-toolchain.toml`).
- **Node.js 26** (users of the published npm package only need Node >= 22.18.0;
  Node 26 is only required for developing Strange Quark itself).
- **Platform build tools:**
  - **Linux:** a Vulkan driver (or Mesa lavapipe for headless software rendering),
    `pkg-config`, and fontconfig headers (`libfontconfig1-dev` on Debian/Ubuntu).
  - **macOS 12+:** Xcode command line tools (`xcode-select --install`).
  - **Windows 10+:** Visual Studio Build Tools with the "Desktop development
    with C++" workload.

### 2. Clone, install, and build

```sh
git clone https://github.com/project-strange-quark/strange-quark.git
cd strange-quark
npm install
npm run build --workspaces --if-present
cargo build --workspace
node node_modules/playwright-core/cli.js install chromium
```

Only run `git submodule update --init` if you are working on the Excalidraw
showcase tests.

### 3. Run targeted checks while iterating

You don't need to run the entire suite after every edit:

- **JavaScript DOM tests:** `npm test --workspace @strange-quark/dom`
- **A single Rust crate:** `cargo test -p squark-layout` (or `squark-style`,
  `squark-js`, etc.)
- **Compare a demo/library app against Chromium:**
  ```sh
  node tests/compat/src/compare-apps.mjs --apps shadcn --gpu-adapter software
  ```
- **Documentation site (including link and anchor checks):**
  ```sh
  node site/build.mjs
  ```

Before opening a pull request, run the full check suite:

```sh
scripts/check.sh          # Linux and macOS
node scripts/check.mjs    # Windows
```

## Finding something to work on

- Browse open [`good first issue`](https://github.com/project-strange-quark/strange-quark/issues?q=is%3Aopen+label%3A%22good+first+issue%22)
  tickets for self-contained DOM, CSS, and tooling tasks with pointers to the
  exact files and tests.
- Check the generated [support table](docs/support.md) to see which CSS
  properties and Web APIs are not implemented yet.
- The current scope is desktop apps (Linux, macOS, Windows) in Compat mode
  (`react-dom` on `squark-dom`) on V8. If you want to work on something outside
  that scope (mobile, Direct mode, QuickJS-ng, etc.), open an issue first to
  discuss it.

## How the repository is organized

Changes are grouped into five areas (use the area as your commit prefix):

| Area | Owns |
| --- | --- |
| `dom` | `packages/@strange-quark/dom`, `crates/squark-js`, `squark-journal`, `squark-net`, `squark-native*` |
| `engine` | `crates/squark-mirror`, `squark-style`, `squark-layout`, `squark-text`, `squark-assets` |
| `gpu` | `crates/squark-paint`, `squark-compositor`, `squark-gpu`, `squark-canvas`, `squark-host` |
| `tools` | `crates/squark-cli`, `packages/strange-quark`, `packages/@strange-quark/vite-plugin`, `packages/@strange-quark/tauri`, `apps/`, `tests/`, `scripts/`, `.github/` |
| `docs` | `README.md`, `CONTRIBUTING.md`, `docs/`, `site/`, `skills/` |

The design behind each layer lives in [docs/architecture.md](docs/architecture.md).

## Pull request checklist

- **Tests included.** Add a unit test, WPT case, reftest against Chromium,
  `react-dom` suite case, or app interaction script that demonstrates the fix.
- **Chromium is the reference.** Match Chromium's DOM, CSS, and pixel behavior
  unless an issue explicitly agrees on a deliberate difference.
- **Honest feature detection.** Never stub an unimplemented Web API in a way
  that makes feature detection lie (`'Foo' in window` should stay `false` until
  `Foo` actually works).
- **Support table kept in sync.** If your change alters supported CSS
  properties or `window` Web APIs, regenerate [docs/support.md](docs/support.md)
  (see the commands at the bottom of that file).
- **Clean commits.** Format commit messages as `area: lowercase imperative summary`
  with a body explaining why, one topic per commit.
- **Licences.** Start every new source file with `SPDX-License-Identifier: MIT`,
  and keep new dependencies within the permissive licences enforced by
  `deny.toml` and `scripts/check-licenses.mjs`.
- **Checks pass.** `scripts/check.sh` (`node scripts/check.mjs` on Windows)
  passes on a branch rebased on `main`.

## AI-assisted contributions

We don't care whether a change was written by hand, with autocomplete, or with
an AI agent. We review the change, not the tool that produced it, and every
contribution is held to the same bar:

- **You own what you submit.** Understand the code, answer review questions,
  and address feedback.
- **It meets the same standards.** It passes all checks and comes with tests.
- **You have the right to contribute it** under the MIT licence.

You don't need to disclose AI usage, and please do not add `Co-Authored-By`,
`Generated-with`, `Assisted-by`, or similar trailers to commit messages.

## Further reading

- [AGENTS.md](AGENTS.md) — full repository conventions, seam rules, and
  `unsafe`/licence policies (applies to humans and coding agents alike).
- [docs/architecture.md](docs/architecture.md) — module-by-module design.
- [SECURITY.md](SECURITY.md) — how to report security issues privately.
