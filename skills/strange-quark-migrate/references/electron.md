# Electron (React renderer) to Strange Quark

The renderer is usually already a client-rendered React app, built with
Vite, electron-vite, webpack or Create React App. Most of the migration
removes the shell, and replaces what the shell gave the renderer.

## Steps

1. **Find the seam.** Read `main` (or the `main` field in `package.json`),
   the preload scripts, and every `contextBridge.exposeInMainWorld` call.
   List each API the renderer gets (`window.api.*`, `window.electron.*`),
   its IPC channel, and what the main process does for it. Also grep the
   renderer for `require(`, `ipcRenderer`, `process.` and `__dirname`. With
   `nodeIntegration: true`, the renderer may call Node directly.
2. **Build only the renderer.**
   - Give it a standalone Vite config (with electron-vite, copy the
     `renderer` section).
   - Make sure `index.html` loads the app without a `file://` assumption:
     set `base` to `/`, not `./` tied to Electron's file protocol.
   - Remove `electron`, `electron-builder` and `electron-vite` from the
     renderer build only. Leave the main-process code in the repo, untouched.
3. **Replace each exposed API, by this table:**

| What the main process did | Strange Quark replacement | Category |
| --- | --- | --- |
| `dialog.showOpenDialog` and reading the chosen file | `<input type="file">` and File or FileReader. Strange Quark shows a native dialog | mechanical or behavioural (no file path, only contents) |
| `dialog.showSaveDialog` and `fs.writeFile` | A Blob, `URL.createObjectURL` and `<a download>`. Strange Quark shows a native save dialog | behavioural (the user picks the location every time) |
| `clipboard.*` | `navigator.clipboard` | mechanical |
| `shell.openExternal(url)` | `window.open(url)`, or `<a target="_blank">`, which opens the system browser | mechanical |
| electron-store, `app.getPath('userData')` with JSON files | `localStorage` or IndexedDB | behavioural (different location, and no migration of existing user data) |
| `net`, or `fetch` from main to avoid CORS | Renderer `fetch` with the host in `network.allow`. Strange Quark has no CORS | mechanical |
| Reading or writing arbitrary paths, watching folders, spawning processes, native addons, SQLite through `better-sqlite3` | No web equivalent. **Stub** | stub |
| `Menu` and accelerators | `native.window.setMenu(template)`; route item clicks to renderer handlers. Linux draws the bar inside its window | mechanical |
| `Tray` | `native.tray.create({id, icon, tooltip, menu})`. Use the item's `update`, `onClick`, `onMenu` and `remove`. Use a packed PNG or the app icon. Linux needs a StatusNotifier watcher and tray host | behavioural |
| `globalShortcut` | `native.globalShortcut.register(key, handler)`, then `unregister(key)`. Filter for `pressed` to run once per press. Wayland needs the GlobalShortcuts portal and may assign a different trigger. X11, macOS and Windows report direct registration conflicts | behavioural |
| Electron `Notification` | Feature-detect the page's `Notification` constructor. Linux needs a notification service, and clicks require action support. Request permission from a signed macOS app bundle. Windows needs the per-user install and its Start-menu shortcut | behavioural |
| Incoming URL and file opens | Declare `shell.urlSchemes` and `shell.fileAssociations`. Read `native.activation.getInitial()` and subscribe with `native.activation.onOpen(fn)`. Deduplicate by event ID if using both. Finder sends matching targets; Linux needs the AppImage's desktop associations installed | behavioural |
| `app.requestSingleInstanceLock()`, `second-instance` | Declaring associations enables the lock, or use `shell.singleInstance: true` alone. `native.singleInstance.onSecondLaunch(fn)` gets the sender's working directory and operands after `--`, including empty launches. Use `native.window.focus()` if appropriate | behavioural |
| Saved bounds | `shell.windowState: true` restores the primary window and explicitly labelled top-level windows on reopen. Explicit dimensions override saved size. Wayland restores size and state only | behavioural |
| `autoUpdater` | Configure `updater` with the manifest endpoint and public keys. Publish Strange Quark signed releases. Call `native.updater.check()`, then `update.downloadAndInstall()` when it returns an update. Target the Linux AppImage or executable, macOS app bundle or Windows per-user installer | behavioural |
| `powerMonitor`, custom content handlers such as `protocol.handle()` | Stub unported OS hooks. Move content to packed assets or a native command as appropriate. Registering a deep-link scheme handles desktop opens only | stub unless ported |
| `BrowserWindow` initial size and title | `squark.config.ts` `window` | mechanical |
| Several windows | Open same-origin app routes with `window.open` or native `app.create_window`. Port cross-window DOM access to messages | behavioural |

   In the renderer, `native` is `globalThis[Symbol.for("strange-quark.native")]`.
   Test the shell calls in a window with the OS service present. The headless
   renderer comparison covers the UI.

4. **Write the remaining stubs** in `src/strange-quark-stubs/electron-api.ts`. Implement
   the same TypeScript interface the preload exposed, and install them
   where the renderer expected `window.api`. Each stub method starts with a
   `// STRANGE-QUARK STUB:` comment naming the IPC channel and what the main
   process did. It either returns clearly fake data or throws
   `NotAvailableInStrangeQuark`, whichever lets the UI render honestly.
5. **Measure the original too,** when you can: `electron .`, or the
   packaged app. Record:
   - time to first window paint (Electron's `ready-to-show`, or the time to
     the first frame on screen);
   - memory: the RSS of the main, GPU and renderer processes together;
   - package size: the installer or the unpacked app directory, including
     Electron's runtime.

   That is the comparison Electron users want. If the app needs a display
   or credentials you do not have, say so instead of guessing.

## Signs of a blocked verdict

- The app's main job is file-system or process work done in main (an IDE's
  language servers, a git client running `git`, a local database UI over
  native SQLite).
- The UI uses `<webview>`, `BrowserView` or iframes that must run external or sandboxed content.
- The renderer is a WebGL or WebGPU scene.
