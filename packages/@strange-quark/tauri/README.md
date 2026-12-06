# @strange-quark/tauri

An optional compatibility module that runs a Tauri 2 frontend on Strange
Quark without changing its source. Strange Quark itself knows nothing about
Tauri; apps that do not use this package never load any of it.

`@tauri-apps/api` and the official plugins reach their backend only through
`window.__TAURI_INTERNALS__`; this package's prelude provides it over
Strange Quark native modules. Its Rust counterpart, the `squark-tauri`
crate, lets the Tauri backend's commands compile as a native module.

```ts
// squark.config.ts
import { defineConfig } from "strange-quark";
import { tauri } from "@strange-quark/tauri/config";

export default defineConfig({
  ...tauri({ module: "app" }),
  native: { crate: "src-tauri", modules: ["app"], features: ["squark"], defaultFeatures: false },
});
```

`tauri()` fills in the `preludes` option. Pass `label: "workbench"` to
also set `primaryWindowLabel`. For a JSON config with the default label,
use this prelude.

```json
"preludes": [{ "file": "@strange-quark/tauri/dist/tauri.classic.js",
               "globals": { "__STRANGE_QUARK_TAURI__": { "module": "app" } } }]
```

| Tauri | Strange Quark |
| --- | --- |
| app commands (`invoke`) | the native module's commands |
| `WebviewWindow` | Open an app route with a unique label. Creation settles on first presentation. Lookup, list, metadata, title, zoom, focus, close and destroy address live windows |
| `listen` / `once` / `emit` / `emitTo` | App-wide and target-filtered events across native windows |
| `plugin:clipboard-manager` text | `navigator.clipboard` |
| `plugin:window-state\|save_window_state`, `restore_state` | persisted window geometry, with the supported `StateFlags` mask below |
| `@tauri-apps/plugin-notification` | `sendNotification`, `isPermissionGranted` and `requestPermission` use the desktop notification service. Scheduled, actionable and mobile-specific notification options are rejected |
| `@tauri-apps/plugin-global-shortcut` | `register`, `unregister`, `unregisterAll` and `isRegistered` for the current document. Each Channel delivers `Pressed` and `Released` with a numeric registration ID |
| `plugin:opener\|open_url` | the system browser |
| `plugin:webview\|set_webview_zoom` | page zoom |
| `plugin:process\|restart`, `exit` | relaunch, exit |
| other unsupported plugin operations | reject with an error |

`tauri({ fixture: "./fixture.js" })` runs the frontend on canned replies
with no backend, which is how such an app is compared with Chromium.
