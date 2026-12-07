# Cutting an npm release for Strange Quark

This directory contains the release tooling for publishing `strange-quark`, `@strange-quark/vite-plugin`, the optional `@strange-quark/tauri` compatibility module, and the six per-platform native binary packages (`@strange-quark/cli-<os>-<cpu>`).

## Package layout

| Package | Path | Contents |
| --- | --- | --- |
| `strange-quark` | `packages/strange-quark` | `defineConfig` / config loader (`dist/`) + `squark` CLI shim (`dist/cli.js`), with exact-version `optionalDependencies` on all 6 platform packages |
| `@strange-quark/vite-plugin` | `packages/@strange-quark/vite-plugin` | Vite plugin and `squark dev` launcher (`dist/`) |
| `@strange-quark/tauri` | `packages/@strange-quark/tauri` | Optional Tauri 2 frontend shim: the `tauri()` squark.config helper (`dist/config.js`), the shim module (`dist/index.js`) and the classic script `squark build` loads from `node_modules` (`dist/tauri.classic.js`). Not a dependency of the other packages |
| `@strange-quark/cli-darwin-arm64` | `npm/cli-darwin-arm64` | `bin/squark`, `bin/squark-runtime` (`aarch64-apple-darwin`) |
| `@strange-quark/cli-darwin-x64` | `npm/cli-darwin-x64` | `bin/squark`, `bin/squark-runtime` (`x86_64-apple-darwin`) |
| `@strange-quark/cli-linux-x64` | `npm/cli-linux-x64` | `bin/squark`, `bin/squark-runtime`, `bin/squark-appimage` (`x86_64-unknown-linux-gnu`, `libc: ["glibc"]`) |
| `@strange-quark/cli-linux-arm64` | `npm/cli-linux-arm64` | `bin/squark`, `bin/squark-runtime`, `bin/squark-appimage` (`aarch64-unknown-linux-gnu`, `libc: ["glibc"]`) |
| `@strange-quark/cli-win32-x64` | `npm/cli-win32-x64` | `bin/squark.exe`, `bin/squark-runtime.exe` (`x86_64-pc-windows-msvc`) |
| `@strange-quark/cli-win32-arm64` | `npm/cli-win32-arm64` | `bin/squark.exe`, `bin/squark-runtime.exe` (`aarch64-pc-windows-msvc`) |

Platform package templates live under `npm/` (outside the root `workspaces` globs) so `npm ci` at the monorepo root does not try to resolve `os`/`cpu`-filtered binary packages. Likewise, `strange-quark`'s `optionalDependencies` on the 6 platform packages are injected into the staged `package.json` by `scripts/npm/stage.mjs` (into `target/npm/stage/`) rather than committed in `packages/strange-quark/package.json`, so `npm ci` in a clean checkout succeeds before a new version is published on npm.

## Minimum Node.js version for users (`>=22.18.0`)

Published packages declare `"engines": { "node": ">=22.18.0" }` (whereas developing the monorepo itself uses Node 26):

- `squark build` and `strange-quark`'s `resolveConfig()` import `squark.config.ts` directly with Node's native TypeScript type stripping and no extra flags; unflagged type stripping landed in Node 22.18.0 (LTS) and 23.6.0+.
- Every peer-supported Vite major (Vite 6, and Vite 7 and 8, which require `^20.19.0 || >=22.12.0`) works on Node `>=22.18.0`.
- The compiled TypeScript output targets `ES2024`, fully supported by Node 22+.

## Release workflow

`.github/workflows/release.yml` runs the steps below in CI. Pushing a `v*`
tag that matches the packages' version builds all six targets, checks that
the Linux binaries need glibc 2.35 at most, smoke-tests the npm install on
each runner that can run its own build, checks that `THIRD_PARTY_NOTICES.txt`
is current, stages and verifies all nine packages, and publishes them with
provenance through `scripts/npm/publish.mjs`. That script publishes the
platform packages first and `@strange-quark/tauri`, which nothing depends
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
checks pass, the tagged workflow publishes `squark-native-macros` and then
`squark-native` at the same version, skipping a version crates.io already
has (see [crates.io credentials](#cratesio-credentials)), and attaches the
source archive and checksum to the GitHub release. A retry compares
existing asset bytes.
Actual npm publication, including a manual run with `publish` enabled,
checks the public release download and availability of both crates first.
A manual dry run retains the artifacts in Actions.

The repository must be public when the workflow publishes: npm records
provenance only for public source repositories.

### crates.io credentials

The `crates` job publishes with the `CARGO_REGISTRY_TOKEN` repository
secret, an API token from crates.io scoped to `squark-native` and
`squark-native-macros`. The first release of a crate needs the
`publish-new` scope, which makes the token's owner the crate's owner; later
releases need only `publish-update`, so replace the token after the first
one. Give it a short expiry and renew it before each release.

### npm credentials

npm can set up trusted publishing (OIDC, no token) only for a package that
already exists, so the first release of a new package uses a token and later
ones do not:

1. Create the `strange-quark` npm organization, which owns the
   `@strange-quark` scope.
2. Create a granular access token with read and write access to all
   packages and the `@strange-quark` scope, with **Bypass two-factor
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

`@strange-quark/tauri` was first published in 0.3.0, through the token
path above, so all nine packages now exist on npm and every one of them can
have a trusted publisher (step 5). A package added later starts on the token
path again. Because `publish.mjs` skips versions npm already has, re-running
the workflow after a rejected token publishes only what is missing.

npm restricts tokens that bypass 2FA: since July 2026 they cannot change
package settings such as trusted publishers (do that on the website), and
npm plans to stop them publishing directly from January 2027. After that, a
new package's first version needs npm's staged publishing, `npm stage
publish` from the workflow then approval with 2FA, which `publish.mjs` does
not do yet; that would apply to `@strange-quark/tauri` if its first release
comes later.

The manual steps, for a local release or to debug the workflow:

### 1. Build matrix

Set `TRIPLE` to the Rust target for the release runner. The stripped binaries go under `target/$TRIPLE/dist/`.

On Linux, build the launcher before the CLI so the CLI can verify its digest.

```sh
scripts/build-linux-tools.sh "$TRIPLE"
cargo build --locked --profile dist --target "$TRIPLE" --bin squark-runtime
```

On macOS and Windows, build the CLI and runtime together.

```sh
cargo build --locked --profile dist --target "$TRIPLE" -p squark-cli --bin squark -p squark-host --bin squark-runtime
```

Build the TypeScript packages:

```sh
npm run build --workspace packages/strange-quark --workspace packages/@strange-quark/vite-plugin --workspace packages/@strange-quark/tauri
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
and `tests/dev`'s exact pin on `@strange-quark/vite-plugin` must move with the
version, or `npm ci` fails, so refresh the lockfile in the same commit.

For local testing, omit the target argument from the build commands above to place the host binaries under `target/dist/`. Generate the source archive as above, then stage the host platform.

```sh
node scripts/npm/stage.mjs
```

`stage.mjs` writes publish-ready copies under `target/npm/stage/` (injecting the exact-version `optionalDependencies` into `target/npm/stage/strange-quark/package.json`) and writes a JSON pack manifest (`target/npm/pack-manifest.json`) recording each package's version, expected file list, and binary sizes/SHA-256 digests.

### 3. Verify tarballs and run the local install smoke test

Verify every staged manifest and `npm pack --dry-run --json` file list (pass `--require-all` in release CI):

```sh
node scripts/npm/verify.mjs --require-all   # or without --require-all for host-only
```

Run the end-to-end tarball install smoke test on the host platform:

```sh
node scripts/npm/smoke-test.mjs
```

This packs the staged host platform package, `strange-quark`, `@strange-quark/vite-plugin` and `@strange-quark/tauri`, installs the tarballs into an isolated temp project, and runs `npx --no-install squark --help` and `npx --no-install squark build --skip-app-build` with `SQUARK_BIN` / `SQUARK_RUNTIME_BIN` unset and a clean `PATH`. It then imports the JavaScript packages and checks that the prelude `tauri()` names is installed where `squark build` looks for it, under `node_modules`.

### 4. Publish (platform packages first)

Make sure you are authenticated (`npm whoami`), then publish the staged
packages. The script publishes the six platform packages before
`@strange-quark/vite-plugin` and `strange-quark`, so `strange-quark`'s
`optionalDependencies` resolve as soon as it appears, then
`@strange-quark/tauri`, and it skips any version npm already has:

```sh
node scripts/npm/publish.mjs --dry-run --no-provenance   # check first
node scripts/npm/publish.mjs --no-provenance             # provenance needs CI
```


The Windows install smoke builds an NSIS setup executable from the installed
npm package. Put the NSIS 3.11 compiler directory on PATH. The release job
downloads the upstream portable package into the runner's temporary directory
and checks its SHA-256 before extraction.
