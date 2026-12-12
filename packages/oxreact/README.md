# Oxreact

Run unmodified React (`react-dom`) apps as native desktop binaries — no WebView, no bundled browser.

This package provides the `oxreact` CLI (backed by a platform-specific native binary package) and the `defineConfig` helper for `oxreact.config.ts`.

## Requirements

- Node.js `>=22.18.0` (needed for native ESM and unflagged TypeScript config loading).
- Prebuilt binaries are available for macOS arm64/x64, Linux x64 with glibc 2.35 or newer (Ubuntu 22.04, Debian 12 or later), and Windows arm64/x64. Linux arm64 binaries are left out of releases for now; on Linux arm64, install `@oxreact/cli@0.6.0`.

## Install

```sh
npm install -D @oxreact/cli
```

For Vite live development with `oxreact dev`, also install the plugin:

```sh
npm install -D @oxreact/vite-plugin
```

## Build and run

Build the app and package it as a native app:

```sh
npx oxreact build
```

The app's build command runs automatically. By default, output is under the app's `dist/` directory:

| Platform | Output | Run |
| --- | --- | --- |
| Linux | `dist/my-app` | `./dist/my-app` |
| macOS | Ad-hoc-signed `dist/my-app.app` | `open dist/my-app.app` |
| Windows | `dist/my-app.exe` | `.\dist\my-app.exe` in PowerShell |

Replace `my-app` with the app name. On macOS, you can also run `dist/my-app.app/Contents/MacOS/my-app` directly.

### Distributing your app

A built app contains the Oxreact runtime, which includes third-party software (V8, Stylo and others) whose licences require their notices to travel with it. Ship them alongside the app: `./dist/my-app --third-party-notices > THIRD_PARTY_NOTICES.txt` writes them on Linux, and the same flag works on the macOS executable (`dist/my-app.app/Contents/MacOS/my-app`) and on Windows (`.\dist\my-app.exe` in PowerShell). The installed `@oxreact/cli-<os>-<cpu>` package also holds the file as `THIRD_PARTY_NOTICES.txt`.

## Live development

Install `@oxreact/vite-plugin` and run:

```sh
npx oxreact dev
```

`oxreact dev` starts Vite with the plugin and runs the app in the native runtime. Add `@vitejs/plugin-react` to the app's Vite config for React Fast Refresh.

## Configuration

Configure optional window, build, and network settings in `oxreact.config.ts`:

```ts
import { defineConfig } from "@oxreact/cli";

export default defineConfig({
  name: "my-app",
  window: { title: "My App", width: 1280, height: 800 },
  build: {
    command: "npm run build",
    distDir: "dist",
  },
  network: {
    allow: ["api.example.com"],
  },
});
```

## Troubleshooting optional dependencies

If npm skipped the platform binary because installation used `--omit=optional`, install with optional dependencies enabled:

```sh
npm install --include=optional -D @oxreact/cli
```

Alternatively, install the matching `@oxreact/cli-<os>-<cpu>` package alongside `@oxreact/cli`; the missing-binary error names the expected package for your platform.

## Environment variables

- `OXREACT_BIN`: path to an `oxreact` executable to use when no platform package is installed, such as one built from source. An installed platform package takes precedence.
- `OXREACT_RUNTIME_BIN`: path to the `oxreact-runtime` that `oxreact build` packs, instead of the one beside `oxreact`. The `--runtime` flag and `build.runtime` in `oxreact.config.ts` take precedence.

## License

MIT — see [LICENSE](./LICENSE).
