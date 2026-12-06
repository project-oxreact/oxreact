# Building a desktop app for distribution
<!-- SPDX-License-Identifier: MIT -->

Run `npx squark build` in the app project. The default build disables the
test-control endpoint, the runtime pack argument, and the external-opener
command override. These defaults apply when an app links its own Rust
modules as well as when it uses the prebuilt npm runtime. If you provide
`--runtime`, use an unmodified runtime template from the matching CLI
version.

For a test that drives the built executable, give the test copy its own
output path:

```sh
npx squark build --developer-hooks --out target/test-app
```

The same opt-in is available as `build.developerHooks` in a test-specific
config. A normal `squark dev` session already accepts the development
options. The [configuration reference](configuration.md#build) lists the
build settings.

## Ad-hoc signing a macOS bundle

A macOS build signs the completed bundle with Apple's `codesign` after
setting the executable's hook policy and writing the pack, icon and
Info.plist. To cross-pack on Linux or Windows, install the external
`rcodesign` executable and put it on PATH. With Cargo installed, run
`cargo install --locked apple-codesign`. Supply a matching macOS
runtime for the target architecture:

```sh
npx squark build --runtime /path/to/darwin/squark-runtime --out dist/MyApp
```

This produces `dist/MyApp.app` with an ad-hoc signature. Transfer the
bundle with a tool that preserves executable permissions. If a Windows
transfer dropped the executable bit, run
`chmod +x dist/MyApp.app/Contents/MacOS/MyApp` on the Mac. Verify the
signature there before launching:

```sh
codesign --verify --strict --verbose=2 dist/MyApp.app
open dist/MyApp.app
```

An ad-hoc signature seals the contents for local testing. Distribution to
users through Gatekeeper requires a Developer ID signature and notarization.
