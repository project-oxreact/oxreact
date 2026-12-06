# What Strange Quark supports

This is the Strange Quark 0.5 compatibility snapshot for the six desktop
targets below, in Compat mode on V8. The scanner reads `scripts/compat.json`.
Use `scripts/probe.mjs` for the installed runtime's headless Web APIs and
verify desktop services in an ordinary window of the packaged app.

The target intends to report features truthfully. An API it lacks is left
undefined, as in a browser without it, so feature-detecting code takes its
fallback. Code that calls an API without checking first throws.

## Works (tier 1)

| Area | What is supported |
| --- | --- |
| React | React 18.3 and 19.x on the real `react-dom`, unmodified. Fiber, concurrent features, Suspense, portals, refs, controlled inputs, synthetic events |
| DOM | Node, Element, Text, Comment, DocumentFragment, Document; selectors; MutationObserver; `innerHTML`; `template`; `DOMParser`; `document.implementation`; NodeIterator and TreeWalker; custom elements; Shadow DOM (open and closed, slots, `:host`, `::slotted`, `::part`, event retargeting); Range with `getClientRects`; the Selection API; `caretPositionFromPoint` and `caretRangeFromPoint` |
| Events | Capture, bubble, `passive`, `once`, `signal`. Pointer, mouse, keyboard, focus, input, composition (IME), wheel, touch, `contextmenu` and custom events. Clipboard events with data. HTML drag and drop within the page. Window focus, blur and `visibilitychange` |
| CSSOM | `element.style`, `CSSStyleSheet` and `insertRule` (emotion, styled-components), constructable sheets and `adoptedStyleSheets`, `getComputedStyle`, `matchMedia`, `CSS.supports` |
| Geometry | Rects, offset, client and scroll metrics; `scrollTo`; `scrollIntoView`; ResizeObserver; IntersectionObserver; `elementFromPoint` |
| Timing | Timers, `queueMicrotask`, MessageChannel, rAF, `requestIdleCallback`, `performance` (with `mark` and `measure`) |
| Workers | Dedicated Web Workers, module and classic, from pack, `blob:` and dev-server URLs (Vite's `?worker` included), each a V8 isolate on its own thread |
| Network | `fetch`, Headers, Request, Response, AbortController, WebSocket, EventSource. Every host must be listed in `squark.config` `network.allow`; there are no cookies and no CORS |
| Storage and data | File-backed `localStorage`, IndexedDB (enough for idb-keyval and similar), `structuredClone`, `crypto.getRandomValues`, `crypto.randomUUID`, `crypto.subtle` (SHA digests, AES-GCM), Blob, File, FileReader, `blob:` URLs, TextEncoder, TextDecoder (streaming, every WHATWG encoding) |
| Graphics | `<img>` (PNG, JPEG, WebP, GIF, AVIF), CSS `background-image` and `image-set()`, AVIF data URIs, inline SVG, Canvas 2D on Vello (the method set Excalidraw uses: paths, `Path2D`, text, `drawImage`, transforms, clip, dashes, alpha, filter, `getImageData`, `toBlob`), FontFace and `document.fonts` with WOFF2. AVIF also decodes through Canvas 2D `drawImage` and `createImageBitmap`; `<picture>`/`srcset` source selection is not implemented, so a `<picture>` falls back to its `<img src>` |
| Forms | Text, number, password, checkbox, radio and range inputs; textarea; select; button; label; form submit |
| Files | `<input type=file>` opens a native open dialog. `<a download>` opens a native save dialog. `navigator.clipboard` |
| Iframes | Same-origin `about:blank`, `srcdoc` and app HTML documents, including React portals, child DOM access and frame messaging. Sandboxed frames and external pages load as empty opaque content |
| Windows | App routes open in independent native windows. The opener and returned proxy exchange structured-cloned messages |
| Navigation | History API (in memory), `location`, `<a href>` routed to the app or to the system browser |
| WebAssembly | Yes, through V8 |
| CSS | Everything Stylo parses for selectors and values, including `:has()`, `@layer`, `@property`, custom properties, `color-mix()` and `oklch()`. Layout: block, inline, flex, grid, tables, all positions, overflow, sticky, `aspect-ratio`. Text: `@font-face` matching by weight, style and `unicode-range`, synthetic bold and italic, `ex`/`ch`/`cap` from the font. Paint: gradients, borders, radius, shadows, transforms, opacity, filter, `backdrop-filter`, blend modes, `clip-path`. Transitions and `@keyframes`. Tailwind v4 |

## Desktop integration

The renderer gets the native API from `globalThis[Symbol.for("strange-quark.native")]`.
Check availability when using a desktop service. The headless probe and
test-control windows omit tray, notifications and global shortcuts.

| Feature | Conditions in 0.5 |
| --- | --- |
| Tray and menus | `native.tray` owns items per window. On Linux the session needs a StatusNotifier watcher and host. Window menus use `native.window.setMenu()`. |
| Desktop notifications | Top-level pages have `Notification` with a Linux notification service, a signed macOS bundle with user permission for delivery, or a Windows per-user install with its Start-menu identity. Linux clicks need service action support. |
| Global shortcuts | `native.globalShortcut` uses the GlobalShortcuts portal on Wayland and direct registration on X11, macOS and Windows. Check the portal's assigned trigger and handle registration conflicts. |
| Desktop opens and single instance | Declare `shell.urlSchemes` or `shell.fileAssociations` to receive startup and subsequent opens. Either enables single instance, or use `shell.singleInstance: true` on its own. Custom protocols that serve page content remain unsupported. |
| Window state | `shell.windowState: true` restores the primary and explicitly labelled top-level windows when reopened. Wayland controls placement. Explicit size takes precedence. |
| Signed updates | Configure `updater.endpoint` and `updater.publicKeys` to expose `native.updater`. Installation replaces the Linux AppImage or executable, swaps a writable macOS bundle, or runs the Windows per-user installer. |

## Not yet (tier 2: planned)

These are undefined or ignored today, and a later release may add them:

- SharedWorker, and MessagePorts sent to a worker
- Declarative shadow DOM (`<template shadowrootmode>`), `moveBefore`
- Container queries (`@container`), floats, subgrid, anchor positioning,
  `mask-image`, `border-image`; in tables, collapsed borders, captions and
  `<col>` widths
- Typing, deletion, formatting and IME composition inside `contenteditable`,
  so Lexical, Slate, ProseMirror, TipTap and other rich-text editors do not
  work. Editing hosts take focus, show a caret and select text.
- Dropping text or URLs from other apps, dropping directories, and dragging
  out of the app (files dropped from other apps work)
- The Web Animations API (`element.animate`), scroll-driven animations,
  view transitions
- `<video>` and `<audio>`
- `navigator.gpu` (WebGPU)

## Not planned

- **Server-side anything:** SSR, React Server Components, server actions,
  route handlers, middleware. This is why meta-frameworks need migrating.
- WebGL (three.js, react-three-fiber, map renderers built on WebGL)
- Service workers, `document.write`, XPath, cross-origin navigation,
  cookies (`document.cookie` reads `""`), CORS
- Node.js APIs in the UI (`require('fs')`, `process`, `Buffer` from Node)
- Running Electron main-process or Electrobun RPC code unchanged. Port supported
  operations using the [Electron mappings](electron.md). A Tauri 2 app can keep its Rust
  backend as native modules (`docs/architecture.md` §13) through the
  optional `squark-tauri` crate and `@strange-quark/tauri` package; see
  `tauri.md`.

## Platforms

Strange Quark ships prebuilt runtimes for six desktop targets. By default
`squark build` writes the runnable and an installer in an adjacent
`installers/` directory.

| Target | Graphics backends | Distribution |
| --- | --- | --- |
| macOS 12+, arm64 and x64 | Metal | App bundle and DMG |
| Linux x64 and arm64, glibc 2.35+, Wayland and X11 | Vulkan, OpenGL ES, lavapipe | Executable and AppImage |
| Windows 10+, x64 and arm64 | Direct3D 12, Vulkan, WARP | Executable and per-user NSIS installer |

Android, iOS and embedded Linux are outside this release's desktop targets.

A measurement holds for the platform it ran on. Name that platform in the
report, and list the user's other target platforms under "Not tested".
