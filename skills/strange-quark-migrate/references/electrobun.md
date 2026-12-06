# Electrobun (React view) to Strange Quark

An Electrobun app has a Bun main process (`src/bun/`) and one or more web
views, often React (`src/mainview/` or similar). They talk through typed RPC
(`Electroview`, `BrowserView.defineRPC`). Treat it like Electron:

1. **Find the seam.** Read the RPC schema type (`requests` and
   `messages`), every `electroview.rpc.request.*` and `rpc.send.*` call in
   the view, and the Bun handlers behind them.
2. **Build the view alone** with Vite. Electrobun's config points at the
   view's entry, so reuse that entry. Check that `index.html` does not
   depend on Electrobun's `views://` protocol for asset paths.
3. **Replace each RPC call** using the [Electron mappings](electron.md).
   Move tray items to `native.tray.create()`, window menus to
   `native.window.setMenu()`, and `Updater` to `native.updater.check()`
   with a configured manifest and signed releases. Verify these flows on
   the destination desktop. File dialogs, clipboard, storage and `fetch`
   have web equivalents. Port arbitrary Bun-side file access, `Bun.spawn`
   and `bun:sqlite` to a backend or mark the unported RPCs as stubs in
   `src/strange-quark-stubs/electrobun-rpc.ts`. Keep the schema's types and
   the `// STRANGE-QUARK STUB:` marker.
4. **Several windows.** Open each top-level app route with `window.open`
   and exchange data through `postMessage`. Inventory embedded
   `BrowserView`s and separate HTML entries independently.
5. **Measure the original too,** when you can (`bunx electrobun build`,
   then run it). Electrobun uses the system WebView unless the app bundles
   CEF, so record which one. Compare startup, memory and package size.
