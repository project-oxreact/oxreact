# @oxreact/cli-linux-arm64

Prebuilt native `oxreact` CLI and `oxreact-runtime` binaries for **Linux arm64 (glibc)**. This platform package is normally installed automatically by `@oxreact/cli`.

## Requirements

- Node.js `>=22.18.0`.
- Linux arm64 with glibc 2.35 or newer (Ubuntu 22.04, Debian 12 or later).

## Install

Install the user-facing CLI:

```sh
npm install -D @oxreact/cli
```

Build and run an app:

```sh
npx oxreact build
./dist/my-app
```

`oxreact build` runs the app's build command and writes `dist/my-app`; replace `my-app` with the app name.

For Vite live development, install `@oxreact/vite-plugin` and run `npx oxreact dev`.

If npm skipped this platform package with `--omit=optional`, restore optional dependencies with `npm install --include=optional -D @oxreact/cli`, or install both packages explicitly:

```sh
npm install -D @oxreact/cli @oxreact/cli-linux-arm64
```

## License

MIT — see [LICENSE](./LICENSE). The binaries include third-party software;
[THIRD_PARTY_NOTICES.txt](./THIRD_PARTY_NOTICES.txt) lists it with its licences.
