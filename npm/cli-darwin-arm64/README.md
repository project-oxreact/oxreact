# @oxreact/cli-darwin-arm64

Prebuilt native `oxreact` CLI and `oxreact-runtime` binaries for **macOS arm64 (Apple Silicon)**. This platform package is normally installed automatically by `@oxreact/cli`.

## Requirements

- Node.js `>=22.18.0`.
- macOS arm64 (Apple Silicon).

## Install

Install the user-facing CLI:

```sh
npm install -D @oxreact/cli
```

Build and run an app:

```sh
npx oxreact build
open dist/my-app.app
```

`oxreact build` runs the app's build command and writes an ad-hoc-signed `dist/my-app.app`; replace `my-app` with the app name. You can also run `dist/my-app.app/Contents/MacOS/my-app` directly.

For Vite live development, install `@oxreact/vite-plugin` and run `npx oxreact dev`.

If npm skipped this platform package with `--omit=optional`, restore optional dependencies with `npm install --include=optional -D @oxreact/cli`, or install both packages explicitly:

```sh
npm install -D @oxreact/cli @oxreact/cli-darwin-arm64
```

## License

MIT — see [LICENSE](./LICENSE). The binaries include third-party software;
[THIRD_PARTY_NOTICES.txt](./THIRD_PARTY_NOTICES.txt) lists it with its licences.
