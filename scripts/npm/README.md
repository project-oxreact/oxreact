# Cutting an npm release for Oxreact

This directory contains the release tooling for publishing `@oxreact/cli`, `@oxreact/vite-plugin`, the optional `@oxreact/tauri` compatibility module, and the per-platform native binary packages (`@oxreact/cli-<os>-<cpu>`). Five of the six are released; `@oxreact/cli-linux-arm64` is left out for now (see [Linux arm64 is left out for now](#linux-arm64-is-left-out-for-now)).

## Package layout

| Package | Path | Contents |
| --- | --- | --- |
| `@oxreact/cli` | `packages/oxreact` | `defineConfig` / config loader (`dist/`) + `oxreact` CLI shim (`dist/cli.js`), with exact-version `optionalDependencies` on the released platform packages |
| `@oxreact/vite-plugin` | `packages/@oxreact/vite-plugin` | Vite plugin and `oxreact dev` launcher (`dist/`) |
| `@oxreact/tauri` | `packages/@oxreact/tauri` | Optional Tauri 2 frontend shim: the `tauri()` oxreact.config helper (`dist/config.js`), the shim module (`dist/index.js`) and the classic script `oxreact build` loads from `node_modules` (`dist/tauri.classic.js`). Not a dependency of the other packages |
| `@oxreact/cli-darwin-arm64` | `npm/cli-darwin-arm64` | `bin/oxreact`, `bin/oxreact-runtime` (`aarch64-apple-darwin`) |
| `@oxreact/cli-darwin-x64` | `npm/cli-darwin-x64` | `bin/oxreact`, `bin/oxreact-runtime` (`x86_64-apple-darwin`) |
| `@oxreact/cli-linux-x64` | `npm/cli-linux-x64` | `bin/oxreact`, `bin/oxreact-runtime`, `bin/oxreact-appimage` (`x86_64-unknown-linux-gnu`, `libc: ["glibc"]`) |
| `@oxreact/cli-linux-arm64` | `npm/cli-linux-arm64` | Not released for now. `bin/oxreact`, `bin/oxreact-runtime`, `bin/oxreact-appimage` (`aarch64-unknown-linux-gnu`, `libc: ["glibc"]`) |
| `@oxreact/cli-win32-x64` | `npm/cli-win32-x64` | `bin/oxreact.exe`, `bin/oxreact-runtime.exe` (`x86_64-pc-windows-msvc`) |
| `@oxreact/cli-win32-arm64` | `npm/cli-win32-arm64` | `bin/oxreact.exe`, `bin/oxreact-runtime.exe` (`aarch64-pc-windows-msvc`) |

The main package is scoped because npm refuses the unscoped name `oxreact`
as too similar to `react` and `preact`. Its command is still `oxreact`.

Platform package templates live under `npm/` (outside the root `workspaces` globs) so `npm ci` at the monorepo root does not try to resolve `os`/`cpu`-filtered binary packages. Likewise, `@oxreact/cli`'s `optionalDependencies` on the released platform packages are injected into the staged `package.json` by `scripts/npm/stage.mjs` (into `target/npm/stage/`) rather than committed in `packages/oxreact/package.json`, so `npm ci` in a clean checkout succeeds before a new version is published on npm.

## Minimum Node.js version for users (`>=22.18.0`)

Published packages declare `"engines": { "node": ">=22.18.0" }` (whereas developing the monorepo itself uses Node 26):

- `oxreact build` and `@oxreact/cli`'s `resolveConfig()` import `oxreact.config.ts` directly with Node's native TypeScript type stripping and no extra flags; unflagged type stripping landed in Node 22.18.0 (LTS) and 23.6.0+.
- Every peer-supported Vite major (Vite 6, and Vite 7 and 8, which require `^20.19.0 || >=22.12.0`) works on Node `>=22.18.0`.
- The compiled TypeScript output targets `ES2024`, fully supported by Node 22+.

## Release workflow

`.github/workflows/release.yml` runs the steps below in CI. Pushing a `v*`
tag that matches the packages' version builds the five released targets,
checks that the Linux binaries need glibc 2.35 at most, smoke-tests the npm
install on each runner that can run its own build, checks that
`THIRD_PARTY_NOTICES.txt` is current, stages and verifies the eight released
packages, and publishes them with provenance through
`scripts/npm/publish.mjs`. That script publishes the
platform packages first and `@oxreact/tauri`, which nothing depends
on, last, skips any version npm already has, so a release that
failed part-way can run again, and sends a prerelease version (one with a
`-`, such as `0.2.0-rc.1`) to the `next` dist-tag instead of `latest`. A
manual run of the workflow does everything except publish, ending with
`npm publish --dry-run`, unless its `publish` input is ticked.
`scripts/npm/collect-artifacts.mjs` puts each runner's binaries where
`stage.mjs` looks for them.

The source job builds the release tarball once from the tagged commit and
checks its generated DOM and Stylo files. Each platform package carries the
same `bin/runtime-source.json`. Fresh Linux, macOS and Windows runners receive
the npm tarballs, API crates, source asset and a small app. They build it,
check its TypeScript declarations and repeat the build offline. Linux also
drives the packaged app and the dev runtime headlessly.

Before tagging a release, use the pinned Cargo to rehearse the API release:

```sh
node scripts/native/check-packages.mjs
```

This packages both public crates, runs Cargo's publication dry run and
compiles a registry consumer. For the actual release, once the consumer
checks pass, the tagged workflow publishes `oxreact-native-macros` and then
`oxreact-native` at the same version, skipping a version crates.io already
has (see [crates.io credentials](#cratesio-credentials)), and attaches the
source archive and checksum to the GitHub release. A retry compares
existing asset bytes.
Actual npm publication, including a manual run with `publish` enabled,
checks the public release download and availability of both crates first.
A manual dry run retains the artifacts in Actions.

The source archive records the commit it was built from, so a manual run
from a later commit fails that check. To finish a release from a later
commit (as 0.6.1 was, from `main` after the Linux arm64 change), run the
workflow with `publish` ticked and `source_revision` set to the release tag:
the source job then builds the archive from the tag, byte for byte the one
on the release, and `publish.mjs` skips every package npm already has:

```sh
gh workflow run release.yml --ref main -f publish=true -f source_revision=v0.6.1
```

The repository must be public when the workflow publishes: npm records
provenance only for public source repositories.

### Linux arm64 is left out for now

npm staged `@oxreact/cli-linux-arm64` instead of publishing it, for 0.6.0
and again for 0.6.1 (`E409 ... previously staged version` on the next run).
`@oxreact/cli@0.6.0` went out pinning the staged version, and the 0.6.1
release stopped before `@oxreact/cli` and `@oxreact/tauri`. So
`released: false` on its entry in `scripts/npm/platforms.mjs` keeps it out of
`RELEASED_TARGETS`: `stage.mjs`, `verify.mjs` and `publish.mjs` skip it, and
`@oxreact/cli`'s `optionalDependencies` do not list it. Its build line in
`release.yml` is commented out. The package template in `npm/cli-linux-arm64`
and its entry in `packages/oxreact/src/resolve-bin.ts` stay, and
`set-version.mjs` still keeps its version in step. The last version on npm is
0.6.0.

To bring it back, drop `released: false`, restore the matrix line, and check
on npmjs.com why npm stages this package's publishes before the next tag.

### crates.io credentials

The `crates` job publishes with the `CARGO_REGISTRY_TOKEN` repository
secret, an API token from crates.io scoped to `oxreact-native` and
`oxreact-native-macros`. The first release of a crate needs the
`publish-new` scope, which makes the token's owner the crate's owner; later
releases need only `publish-update`, so replace the token after the first
one. Give it a short expiry and renew it before each release.

### npm credentials

npm can set up trusted publishing (OIDC, no token) only for a package that
already exists, so the first release of a new package uses a token and later
ones do not:

1. Create the `oxreact` npm organization, which owns the
   `@oxreact` scope.
2. Create a granular access token with read and write access to all
   packages and the `@oxreact` scope, with **Bypass two-factor
   authentication** ticked, and store it as the `NPM_TOKEN` repository
   secret. Without the bypass, `npm publish` fails with `EOTP`. npm caps a
   write token's lifetime, so give it a short one.
3. Push the first `v*` tag.
4. Delete the `NPM_TOKEN` secret and revoke the token.
5. Shortly before the next release, add a trusted publisher on npmjs.com to
   each of the packages: this repository and the `release.yml`
   workflow. A new trusted publisher expires unless it publishes within two
   days, so add them when the next tag is ready to go. Releases from then on
   authenticate through the workflow's OIDC token (`id-token: write`).

The first publish of a new package is not visible straight away: `npm
publish` reports "Your package is being processed", and for a few minutes the
registry shows only a `0.0.0-stage` placeholder version, which then stays in
the package's version list. For 0.1.0 all eight packages were live within
seven minutes.

`@oxreact/tauri` was first published in 0.3.0, through the token
path above, so all nine packages now exist on npm and every one of them can
have a trusted publisher (step 5). A package added later starts on the token
path again. Because `publish.mjs` skips versions npm already has, re-running
the workflow after a rejected token publishes only what is missing.

npm restricts tokens that bypass 2FA: since July 2026 they cannot change
package settings such as trusted publishers (do that on the website), and
npm plans to stop them publishing directly from January 2027. After that, a
new package's first version needs npm's staged publishing, `npm stage
publish` from the workflow then approval with 2FA, which `publish.mjs` does
not do yet; that would apply to `@oxreact/tauri` if its first release
comes later.

The manual steps, for a local release or to debug the workflow:

### 1. Build matrix

Set `TRIPLE` to the Rust target for the release runner. The stripped binaries go under `target/$TRIPLE/dist/`.

On Linux, build the launcher before the CLI so the CLI can verify its digest.

```sh
scripts/build-linux-tools.sh "$TRIPLE"
cargo build --locked --profile dist --target "$TRIPLE" --bin oxreact-runtime
```

On macOS and Windows, build the CLI and runtime together.

```sh
cargo build --locked --profile dist --target "$TRIPLE" -p oxreact-cli --bin oxreact -p oxreact-host --bin oxreact-runtime
```

Build the TypeScript packages:

```sh
npm run build --workspace packages/oxreact --workspace packages/@oxreact/vite-plugin --workspace packages/@oxreact/tauri
```

### 2. Sync version and stage packages

Set the release version across all 9 package templates and internal workspace pins (such as `tests/dev/package.json`), then stage the publish-ready packages and built binaries into `target/npm/stage/`:

```sh
node scripts/npm/set-version.mjs 0.5.0
npm install --package-lock-only --ignore-scripts   # the workspaces' versions in package-lock.json
```

Commit the version updates before assembling the release. With the workspace
npm dependencies installed, build the source archive and stage the packages:

```sh
python3 -B scripts/native/runtime_source.py --revision HEAD
python3 -B scripts/native/runtime_source.py --check target/native-source/*.tar.gz
node scripts/npm/stage.mjs --require-all
```

`set-version.mjs` does not edit `package-lock.json`. Its workspace entries
and `tests/dev`'s exact pin on `@oxreact/vite-plugin` must move with the
version, or `npm ci` fails, so refresh the lockfile in the same commit.

For local testing, omit the target argument from the build commands above to place the host binaries under `target/dist/`. Generate the source archive as above, then stage the host platform.

```sh
node scripts/npm/stage.mjs
```

On Linux arm64, which releases leave out for now, name the platform:
`node scripts/npm/stage.mjs --platform linux-arm64`.

`stage.mjs` writes publish-ready copies under `target/npm/stage/` (injecting the exact-version `optionalDependencies` into `target/npm/stage/oxreact/package.json`) and writes a JSON pack manifest (`target/npm/pack-manifest.json`) recording each package's version, expected file list, and binary sizes/SHA-256 digests.

### 3. Verify tarballs and run the local install smoke test

Verify every staged manifest and `npm pack --dry-run --json` file list (pass `--require-all` in release CI):

```sh
node scripts/npm/verify.mjs --require-all   # or without --require-all for host-only
```

Run the end-to-end tarball install smoke test on the host platform:

```sh
node scripts/npm/smoke-test.mjs
```

This packs the staged host platform package, `@oxreact/cli`, `@oxreact/vite-plugin` and `@oxreact/tauri`, installs the tarballs into an isolated temp project, and runs `npx --no-install oxreact --help` and `npx --no-install oxreact build --skip-app-build` with `OXREACT_BIN` / `OXREACT_RUNTIME_BIN` unset and a clean `PATH`. It then imports the JavaScript packages and checks that the prelude `tauri()` names is installed where `oxreact build` looks for it, under `node_modules`.

### 4. Publish (platform packages first)

Make sure you are authenticated (`npm whoami`), then publish the staged
packages. The script publishes the released platform packages before
`@oxreact/vite-plugin` and `@oxreact/cli`, so its
`optionalDependencies` resolve as soon as it appears, then
`@oxreact/tauri`, and it skips any version npm already has. The registry
serves a new version a few minutes after `npm publish` returns, and `npm
publish` can exit 0 and print `+ name@version` for a version npm only staged,
while `@oxreact/cli` pins its platform packages exactly. So the script
publishes every package before `@oxreact/cli` (the released platform packages and
`@oxreact/vite-plugin`), then polls `npm view <name>@<version> --prefer-online`
every 15 s until the registry serves all of them, against one shared deadline of
20 minutes. If any is missing at the deadline it stops before publishing
`@oxreact/cli`, and names every missing package; run `npm stage list <name>`
and `npm stage approve <id>` (needs 2FA) for each, or check the package on
npmjs.com, then run the release again. Then it publishes `@oxreact/cli` and
`@oxreact/tauri` and waits for them the same way. An `E409 ... previously
staged version` from `npm publish` fails the same way. A dry run does not wait.
The workflow's publish job allows 60 minutes for the two waits.

```sh
node scripts/npm/publish.mjs --dry-run --no-provenance   # check first
node scripts/npm/publish.mjs --no-provenance             # provenance needs CI
```


The Windows install smoke builds an NSIS setup executable from the installed
npm package. Put the NSIS 3.11 compiler directory on PATH. The release job
downloads the upstream portable package into the runner's temporary directory
and checks its SHA-256 before extraction.
