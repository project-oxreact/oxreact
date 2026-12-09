# @oxreact/vite-plugin

Vite dev-server plugin and launcher used by `oxreact dev` to run React apps with HMR and React Fast Refresh inside the native `oxreact` runtime.

## Requirements

- Node.js `>=22.18.0`
- Vite `^6.0.0 || ^7.0.0 || ^8.0.0`
- `@oxreact/cli` and a supported platform binary package

## Install

```sh
npm install -D @oxreact/cli @oxreact/vite-plugin
```

## Develop and build

`oxreact dev` starts Vite with this plugin and launches the app in the native runtime:

```sh
npx oxreact dev
```

`oxreact dev` adds the plugin itself, so you do not list it in `vite.config.ts`. For React Fast Refresh, the app's Vite config needs a React plugin, as create-vite's templates already have:

```ts
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react"; // or "@vitejs/plugin-react-swc"

export default defineConfig({
  plugins: [react()],
});
```

To make a standalone app, run `npx oxreact build`; the app's configured build command runs automatically. The output is under `dist/`:

| Platform | Output | Run |
| --- | --- | --- |
| Linux | `dist/my-app` | `./dist/my-app` |
| macOS | Ad-hoc-signed `dist/my-app.app` | `open dist/my-app.app` |
| Windows | `dist/my-app.exe` | `.\dist\my-app.exe` in PowerShell |

Replace `my-app` with the app name. macOS can also run `dist/my-app.app/Contents/MacOS/my-app` directly.

If npm skipped the native binary package with `--omit=optional`, restore it with `npm install --include=optional -D @oxreact/cli` (and install this plugin as shown above). The `oxreact` missing-binary error names the platform package if you need to install it explicitly.

## License

MIT — see [LICENSE](./LICENSE).
