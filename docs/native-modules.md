# Native modules

A native module is Rust code that your app calls from JavaScript by name. It
is linked into your app's own runtime binary, so it adds no second process,
no IPC hop and no WebView bridge. Use one when the app needs something the
web platform doesn't give it: the file system, a PTY, git, a database, a
native library, or a Rust backend you already have.

This guide covers writing a module, building it into an app, calling it from
the page, menus and window control, and what to know per platform. The design
is in [architecture §13](architecture.md#13-native-escape-hatches). For
migrating a Tauri 2 app, see [Tauri apps](#tauri-apps) below.

## What you need

Install the 0.5 CLI in the app project with Node.js 22.18 or later.
For live reload, also install Vite and the Oxreact Vite plugin.

```sh
npm install --save-dev @oxreact/cli@0.5
npm install --save-dev vite @oxreact/vite-plugin@0.5
```

Building an app with Rust modules needs rustup and the native build tools for
your platform. Install a C/C++ compiler, linker, libclang, `pkg-config` and
the fontconfig development headers on Linux, the Xcode command line tools on
macOS, or the Visual Studio Build Tools C++ desktop workload and Windows SDK on
Windows. Running the app also needs a supported graphics adapter.

The installed CLI fetches its matching runtime source on the first native
build. It checks the archive's size and SHA-256 against the pin shipped
beside the CLI, then uses its pinned Rust toolchain and Cargo dependencies.
The release source includes compiled DOM modules and generated Stylo properties.
Rustup can install the pinned toolchain on demand. The first build compiles
the engine and can take several minutes. Later builds reuse
`target/oxreact-runtime/` in the app project.

## Write the module

A module is a library crate that exports a `modules()` function:

```toml
# native/Cargo.toml
[package]
name = "my-app-native"
version = "0.1.0"
edition = "2024"

[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
oxreact-native = "0.5"
tokio = { version = "1", features = ["fs"] }
```

```rust
// native/src/lib.rs
use std::sync::atomic::{AtomicU32, Ordering};

use oxreact_native::{App, Module, State, export, handlers};

#[derive(Default)]
struct Counter(AtomicU32);

/// JS: invoke("files", "read_text", { path })
#[export]
async fn read_text(path: String) -> Result<String, String> {
    tokio::fs::read_to_string(path).await.map_err(|error| error.to_string())
}

/// JS: invoke("files", "count")
#[export]
fn count(counter: State<Counter>) -> u32 {
    counter.0.fetch_add(1, Ordering::SeqCst) + 1
}

/// JS: invoke("files", "watch", { sessionId }); the page hears "changed" events.
#[export]
fn watch(app: App, session_id: String) {
    std::thread::spawn(move || {
        let _ = app.emit("changed", serde_json::json!({ "session": session_id }));
    });
}

pub fn modules() -> Vec<Module> {
    vec![
        Module::new("files")
            .manage(Counter::default())
            .commands(handlers![read_text, count, watch]),
    ]
}
```

How commands work:

- **The command's name** is the function's name as written (`read_text`).
  `#[export(rename = "readText")]` changes it.
- **Arguments** arrive as one JSON object. Its keys are the parameter names in
  camelCase (`session_id` is `sessionId`), unless you write
  `#[export(rename_all = "snake_case")]`.
- **Return values** are serialized to JSON. A `Result`'s `Err` value rejects
  the page's promise with that value.
- **Parameters typed `App` or `State<T>`** don't come from JSON. `App` is the
  app handle; `State<T>` is the value you passed to `Module::manage`.
- **Sync commands** run on a blocking thread. **Async commands** run on the
  Tokio runtime the network stack already owns, so timers and async I/O work
  without a runtime of your own. `oxreact_native::runtime()` returns its
  handle for spawning.
- **Events.** `app.emit(event, payload)` works from any thread. Events one
  thread sends arrive at the page in order.

The app handle also gives you:

| Call | What it does |
| --- | --- |
| `app.state::<T>()`, `app.manage(value)` | Read or add managed state at run time |
| `app.window().set_title(..)`, `.set_zoom(..)`, `.close()`, `.relaunch()`, `.exit(code)` | Control the window and the process |
| `app.create_window(options).await` | Open the app entry or an app route and return its window handle after first presentation |
| `app.window_by_label("editor")` | Look up the live window with this label |
| `app.window().emit(event, payload)` | Deliver a module event to the calling window. `app.emit` reaches all attached windows |
| `app.window().set_menu(Some(menu))` | Set the window's menu (see [Menus](#menus)) |
| `app.dialog(DialogRequest::PickFiles { .. })` | Open a native file, folder or save dialog. It blocks the calling thread until the user answers, so call it from a sync command or `spawn_blocking`, never from an async command. Returns absolute paths, or `None` if cancelled |
| `app.open_url(url)` | Open an `http`, `https` or `mailto` URL in the system's handler |
| `app.on_script_error(|app, report| ..)` | Hear uncaught errors and unhandled rejections of the app's windows (see [Script errors](#script-errors)) |

And `Module` has hooks besides commands:

| Hook | When it runs |
| --- | --- |
| `.setup(|app| ..)` | Once, when the app starts |
| `.on_close_requested(|app| CloseRequest::Prevent)` | When the user closes the window. Return `Prevent` to keep it open (for example, to ask about unsaved files), then close it later with `app.window().close()` |
| `.on_menu(|app, id| ..)` | When a menu command is activated |
| `.on_exit(|app| ..)` | When the app ends |

## Build it into the app

Name the crate and the modules the app may call in `oxreact.config.ts`:

```ts
// oxreact.config.ts
import { defineConfig } from "@oxreact/cli";

export default defineConfig({
  name: "my-app",
  native: {
    crate: "native",                     // the module crate, relative to the app
    modules: ["files"],                  // calls to any other module fail
    // features: ["oxreact"], defaultFeatures: false,
  },
});
```

`oxreact build` runs your app's build, writes a small runtime crate under
`target/oxreact-runtime/` that links `native` in, builds it with the `dist`
profile from the selected source, and packs your app onto it. `oxreact dev` does the
same with the faster-building `dev` profile before it opens the window, so
live reload works with modules too.

Only the modules listed in `native.modules` run. A module the crate provides
but the config doesn't list stays unreachable from the page.

If you build a runtime yourself, `oxreact pack <web-dir> --runtime <runtime>
--binary dist/my-app --native-module files` packs onto it and enables the
module.

## Source cache and offline builds

Projects using the same CLI release share an extracted source directory.
Its last two components are the exact CLI version and the archive's SHA-256.

| Platform | Cache root |
| --- | --- |
| Linux | `$XDG_CACHE_HOME/oxreact/runtime-source`, or `~/.cache/oxreact/runtime-source` |
| macOS | `~/Library/Caches/oxreact/runtime-source` |
| Windows | `%LOCALAPPDATA%\oxreact\Cache\runtime-source` |

For a local mirror or an air-gapped machine, copy the release asset
`oxreact-runtime-source-<version>.tar.gz` and install the matching npm
packages. Point `OXREACT_SOURCE_ARCHIVE` at the compressed file. The CLI
verifies it against the installed pin before use, including on a cache hit.
An online source download honors the system trust roots and the standard
`HTTPS_PROXY` and `NO_PROXY` settings.

An offline machine also needs the pinned rustup toolchain and target, system
SDKs, npm dependencies, Cargo registry sources for the app and runtime, and
the rusty_v8 prebuilt library for that OS and architecture. Prepare them on
a matching build machine. For the V8 library, `RUSTY_V8_ARCHIVE` can point
to a local copy. The pinned v8 crate includes the usual target bindings.
From a POSIX shell in the app project, with these inputs in place:

```sh
export CARGO_NET_OFFLINE=true
export OXREACT_SOURCE_ARCHIVE=/media/releases/oxreact-runtime-source-0.5.0.tar.gz
npx --no-install oxreact types
npx --no-install oxreact build
unset OXREACT_SOURCE_ARCHIVE
npx --no-install oxreact types --check
```

Use the asset filename for your installed version. In PowerShell set
`$env:CARGO_NET_OFFLINE = "true"` and `$env:OXREACT_SOURCE_ARCHIVE` to the
full path, then use `Remove-Item Env:OXREACT_SOURCE_ARCHIVE` for the warm-cache
check. An offline build with an empty cache reports which source it needs.

To test local engine changes, set `native.oxreactSource` to your checkout
(relative to the app or absolute), or set `OXREACT_SOURCE_DIR` for the shell.
The config setting takes precedence over the environment. Both select a
checkout ahead of the release archive and cache. Install the checkout's npm
dependencies so its host build can compile the DOM.

The generated Cargo workspace patches the public API crates and the engine's
vendored dependencies to the selected source. Cargo resolves app dependencies
against the source lockfile, checks package identity and runtime pins, then
builds with `--locked`. If a module requests an incompatible API version or
points at a second checkout, use a compatible module or select its matching
CLI and runtime source. For cleanup, close any active builds and remove
unneeded version directories under the cache root. Delete an app's
`target/oxreact-runtime/` to reclaim its compiled runtime and generated lock.

## Publish a reusable module

Give your library a unique crates.io package name, version, description,
license, README and repository URL in `Cargo.toml`. Depend on
`oxreact-native = "0.5"` from the registry. Its public exports include the
command and wire-type macros. A public function such as
`pub fn modules() -> Vec<oxreact_native::Module>` lets an app register your
commands and typed events. Document the module name the app must allow,
the commands it can call and any setup or platform requirements.

From the module crate, inspect exactly what Cargo will package and check
that Cargo can build the packed library:

```sh
cargo test
cargo package --list
cargo publish --dry-run
```

In a small consuming app, add the module to the app's native library. For
example, if your published crate is `acme-file-tools`, add
`acme-file-tools = "0.1"` to `native/Cargo.toml` and forward its registrations:

```rust
pub fn modules() -> Vec<oxreact_native::Module> {
    acme_file_tools::modules()
}
```

List the registered module name in the app's `native.modules`, run
`npx oxreact types` and compile a TypeScript caller. Test the calls in
`npx oxreact dev` and in the executable produced by `npx oxreact build`.
When the dry run and consumer checks pass and you intend to release that
version, authenticate to crates.io and run `cargo publish` from the module
crate. Apps using the new version regenerate their declarations.

## Call it from the page

The native API is not a web API, so it isn't a global name. It sits under a
registered symbol and exists only in the native runtime, so the same code can
feature-detect it and fall back in a browser:

```ts
const native = (globalThis as any)[Symbol.for("oxreact.native")];

if (native) {
  native.modules;                                        // ["files"]
  const text = await native.invoke("files", "read_text", { path: "notes.txt" });
  const stop = native.listen("changed", (payload) => console.log(payload));
  await native.invoke("files", "watch", { sessionId: "s1" });
  stop();
} else {
  // Running in a browser: use the web fallback.
}
```

| Member | What it does |
| --- | --- |
| `modules` | The module names this app may call |
| `invoke(module, command, args?)` | Calls a command; resolves with its JSON result or rejects with its error |
| `listen(event, callback)` | Subscribes to events the modules emit; returns an unsubscribe function |
| `window.setTitle(title)`, `.setZoom(factor)`, `.close()`, `.relaunch()`, `.exit(code?)` | Window and process control from the page |
| `window.setMenu(template)` | Sets the window's menu from an Electron-style template, or removes it with `null` |
| `onMenu(callback)` | Hears activated menu commands by id; returns an unsubscribe function |

## Typed commands and events

Run `oxreact types` in the app directory and include the generated
`oxreact-native.d.ts` in the app's `tsconfig.json`. The command uses the
Rust crate, features and module allowlist from the same configuration as
`oxreact build`. It calls `modules()` to read registrations, so keep that
function free of side effects and put startup work in `.setup()`.

Import `invoke` and `listen` from `@oxreact/cli/native`. For example, the
`files` module above gives this call a `Promise<string>` result.

```ts
import { invoke } from "@oxreact/cli/native";

const text = await invoke("files", "read_text", { path: "notes.txt" });
```

To type an event, declare an `Event<P>` in Rust, register it with
`Module::event`, and pass the same descriptor to `emit_typed`. This example
adds the declaration to the `files` module.

```rust
use serde::Serialize;
use oxreact_native::{App, Event, Module, wire_type};

#[wire_type]
#[derive(Serialize)]
struct Change { session: String }

const CHANGED: Event<Change> = Event::new("changed");

fn notify(app: &App, session: String) -> Result<(), oxreact_native::Error> {
    app.emit_typed(CHANGED, &Change { session })
}

fn register_events(files: Module) -> Module {
    files.event(CHANGED)
}
```

After regenerating the declarations, the listener receives the serialized
payload. Call the returned function to unsubscribe.

```ts
import { listen } from "@oxreact/cli/native";

const stop = listen("changed", change => console.log(change.session));
stop();
```

Command arguments use Serde's deserialization shape. Results, errors and
event payloads use its serialization shape. A command returning
`Result<T, E>` resolves with `T`. Its declared error is available as
`NativeErrors["module"]["command"]` from the same import path. Transport
errors can also reject a call, so narrow a caught value before using it.
Rust integers travel as JSON numbers. Use a string for IDs that need exact
values outside JavaScript's safe integer range.

If two explicitly renamed Rust types produce the same declaration name for
their serialization or deserialization shapes, generation stops and identifies
both Rust types and their native modules. Give one type a distinct
`#[serde(rename = "...")]` or share one Rust type between the modules.

Use `oxreact types --check` in CI to check the committed declaration. A
missing or stale declaration makes the command exit unsuccessfully and
preserves the existing file. To choose another destination, pass the
same `--out <file>` to both generation and checking.

## Opening app windows

`window.open("/editor", "editor")` opens the packed app at that route in a
new native window. The child runs the entry scripts in its own V8 isolate
and sees `/editor` in `location.pathname` from startup. A live named window
in the same opener group can be reused. Pass `"_blank"` to create a fresh
window each time. Top-level windows support the pack’s entry URL and same-origin SPA
routes. Use an iframe to embed a second HTML file from the pack.

Oxreact deliberately gives same-origin callers a **message-only window
proxy**. Its API is `postMessage`, `focus`, `close` and `closed`. Synchronous
access to another window’s DOM through `proxy.document` is unavailable.
The child can reply to `event.source` or address its opener directly.

```js
// In the original window
window.addEventListener("message", event => {
  if (event.origin === location.origin && event.source === editor) {
    console.log(event.data);
  }
});
const editor = window.open("/editor", "editor");

// In the editor after startup
window.opener?.postMessage({ ready: true }, location.origin);
```

`postMessage` uses structured clone and supports ArrayBuffer transfers.
`noopener` and `noreferrer` open a separate window with a null opener and
return `null` to the caller. Opening a top-level `about:blank` window is unsupported.
External HTTP and HTTPS links use the system browser.

Native window and module APIs are installed on the top-level window. A
same-origin iframe can explicitly call its parent’s API, or post to its parent or a
sibling. A message from a child's own timer or message handler carries the
child's Window as `event.source`, so the receiver can reply with
`event.source.postMessage(reply, event.origin)`. Oxreact uses V8's
entered or microtask context to identify the sender. If a parent calls a
child-defined function synchronously and that function posts to a sibling,
the sibling sees the parent as `event.source`. Chromium reports the child.
A reply through `event.source` therefore goes to different windows in this
nested case.

Same-origin windows share localStorage and IndexedDB. A new auxiliary window
receives a snapshot of its opener’s sessionStorage. Each window can then
edit its own session independently. Same-origin iframes within a window
share that window’s sessionStorage and see each other’s writes. A localStorage
change fires a storage event in peer documents. For transient communication, use a named
BroadcastChannel. Dedicated workers can join these channels too. Object
URLs work across same-origin windows until revoked or their creating realm
is destroyed.

Rust commands receive an `App` bound to the caller. A menu or close hook
receives the window that triggered it. A captured `Window` keeps its
original ID when focus changes or another window reuses its label.

```rust
let editor = app.create_window(oxreact_native::WindowOptions {
    label: Some("editor".into()),
    url: Some("/editor".into()),
    title: Some("Draft".into()),
    ..Default::default()
}).await?;
editor.emit("draft-ready", 42).map_err(|e| e.to_string())?;
```

`editor.request_close()` runs the window’s close handlers.
`editor.close()` closes it directly. On Linux and Windows the process
exits after the last window closes.

## Menus

A module (`app.window().set_menu(...)`) or the page (`window.setMenu(...)`)
sets the window's menu. The page uses Electron's template shape:

```ts
await native.window.setMenu([
  {
    label: "&File",
    submenu: [
      { id: "open", label: "Open…", accelerator: "CmdOrCtrl+O" },
      { type: "separator" },
      { id: "wrap", label: "Word Wrap", type: "checkbox", checked: true },
      { label: "Save", accelerator: "CmdOrCtrl+S", click: () => save() },
      { role: "quit" },
    ],
  },
  { label: "&Edit", submenu: [{ role: "undo" }, { role: "redo" }, { role: "selectAll" }] },
]);
native.onMenu((id) => console.log("menu", id));
```

- **Accelerators** use Electron's and Tauri's syntax. `CmdOrCtrl` is Command
  on macOS and Control elsewhere.
- **A key goes to the page first.** An accelerator runs only if the page did
  not cancel the `keydown`, as Chromium does for shortcuts that aren't
  reserved. A terminal component keeps Ctrl+C, and a shortcut the page
  already handles runs once.
- **Roles:** `undo`, `redo`, `cut`, `copy`, `paste`, `selectAll`, `close`,
  `quit` and `about`. Editing roles register no accelerator, because their
  keys already are the page's own default actions.
- An activated command reaches every module's `on_menu` handler and the
  page's `onMenu` listeners; an item with a `click` callback also runs it.

Windows attaches the menu bar to its owning native window. On macOS the
menu bar shows the key window’s items beside the named application menu.
After the last window closes, New Window (Cmd+N) opens another window and
Quit (Cmd+Q) exits. Quit asks every live window to close and honors a veto
before closing any of them.

On Linux, setting a menu draws a bar inside that window and reduces the
app’s CSS viewport height. Call `await native.window.setMenu(null)` or pass
an empty template to restore the space. Each window keeps its own commands
and checkmarks. App selectors, styles and `window.frames` see only app
content. Labels render as text in the system colour scheme. Use `&F` for
an underlined mnemonic and `&&` for a literal ampersand. Shortcut labels
use Linux spelling such as `Ctrl+O`.

Press Alt or F10 to activate the bar. Click a label or press Alt with its
mnemonic to open that menu. Arrow keys, Home and End navigate enabled items. Enter or Space
selects an item, and Escape backs out. Submenus open over app content. A
press outside dismisses the popup and consumes that gesture. Keyboard input
then resumes in the previously focused field, including inside an iframe.
Editing roles act on that field. Selecting a checkbox toggles it once.

## System tray on Linux

On Wayland and X11, a window exposes `native.tray` while a StatusNotifier
watcher and tray host are present on the session bus. The panel supplies
the host, for example the Plasma system tray, Waybar's tray module, or an
AppIndicator extension on GNOME. Check availability when creating an item.

```js
const native = globalThis[Symbol.for("oxreact.native")];
if (native?.tray) {
  const item = await native.tray.create({
    id: "sync",
    tooltip: "Sync in progress",
    menu: [{ id: "pause", label: "Pause sync", type: "checkbox", click: toggleSync }],
  });
  const unsubscribe = item.onClick(kind => {
    if (kind === "primary") openSyncStatus();
  });
  await item.update({ tooltip: "Sync complete" });
  // When the app no longer needs this item:
  unsubscribe();
  await item.remove();
}
```

Use a unique item ID within the app. By default the tray uses the app's
packed icon. To select another PNG, pass an absolute pack path such as
`icon: "/icons/sync.png"`. Images may be up to 1024 pixels on each side.
A missing or invalid image rejects the operation and preserves any existing
item. An update can replace the tooltip, icon, or entire menu independently.

Tray menus accept the window menu template, including submenus, separators,
checkboxes and roles. Roles act on the owning window. Use `item.onMenu(fn)`
to receive command IDs from that item. Both `onMenu` and `onClick` return
unsubscribe functions. The panel decides which gestures produce a
`primary`, `secondary`, or `context` click and can open the menu itself.

The optional second argument to `onClick` listeners contains `position` and
`rect`. macOS and Windows supply both in screen pixels. On Linux the position
comes from the panel and `rect` is null.

Live items register again when the panel returns. Closing the owning document
releases its page items. Closing the window removes its remaining items.
Rust modules use `app.tray().create(TrayOptions)`, the returned handle's
`update` and `remove` methods, and `Module::on_tray`. A host without a
system tray returns `ShellError::Unsupported` on creation.

## Global shortcuts

A top-level app window can register a shortcut that still works when another
app has focus. On Wayland, `native.globalShortcut` is available while the
desktop offers the GlobalShortcuts portal. On X11 it uses the X server's
passive key grabs. On macOS and Windows a windowed app registers the
combination with the OS. The owning window receives a press and a release
even while another app has focus. A combination already in use can fail
to register. Use the same accelerator syntax as for window menus.
`CmdOrCtrl` selects Command on macOS and Control on Windows and Linux.

```js
const native = globalThis[Symbol.for("oxreact.native")];
const shortcuts = native?.globalShortcut;
if (shortcuts) {
  const key = "CmdOrCtrl+Shift+P";
  const registration = await shortcuts.register(key, event => {
    if (event.state === "pressed") openPalette();
  }, { description: "Open command palette" });
  showShortcutLabel(registration.triggerDescription ?? "No trigger reported");
  // When the command is disabled:
  await shortcuts.unregister(key);
}
```

The portal can ask the user to choose a different key. The registration's
`triggerDescription` is the label the desktop actually returned, or
`null` if it reported none. A portal may accept an action without assigning
its preferred key. `await shortcuts.isRegistered(key)` reports whether this
owner has a registration with a reported trigger. Continue using the
original accelerator for queries and removal.

The handler receives `pressed`, `released`, `changed` and `closed` events
with the registration ID, requested accelerator and current trigger label.
A rejected request or a key conflict leaves earlier registrations intact.
An accelerator can be reserved by one owner at a time, including while a
request is pending. To cancel a pending registration, unregister its key.
Closing the document releases its shortcuts. Headless and test-control
windows omit the API.

Rust modules use `app.global_shortcuts().register(accelerator, description)`,
`unregister` and `is_registered`, and receive events through
`Module::on_global_shortcut` on the owning window. Registration on a host
without the service returns `ShellError::Unsupported`.

## Desktop notifications

A top-level app window exposes `Notification` when its desktop notification
service is available. Discovery runs during startup and updates as the service
starts or stops. Check availability at the point of use. Headless and
test-control runs omit the constructor.

```js
if ("Notification" in window && Notification.permission === "granted") {
  const saved = new Notification("File saved", {
    body: "notes.txt", tag: "save", icon: "./icons/saved.png", silent: true,
  });
  saved.onclick = () => openSavedFile();
}
```

On macOS, run the signed app bundle that `oxreact build` produces. The bare
development executable has no notification identity. A fresh bundle starts
with permission `"default"`. Call `await Notification.requestPermission()`
from a button to ask the user through System Settings. A grant or denial is
shared across the app's windows. macOS controls the sender icon and whether
a banner appears. A packed image can accompany the message as an attachment.

On Windows, run the app installed by its per-user installer. At startup the
host checks the installed executable and its Start-menu shortcut, then opens
the Windows toast notifier with the app's `distribution.identifier`. The
standalone executable and `oxreact dev` omit `Notification`. If the shortcut
is missing, reinstall the app and reopen it. The service reports `"granted"`
when available. Disabling notifications for the app in Windows Settings
causes delivery to report an error. Clicking a toast delivers an event while
the app is running. Toasts cannot launch a closed app.

Linux follows the desktop app permission model. Both `Notification.permission`
and `await Notification.requestPermission()` return `"granted"` when the service
accepts requests. Chromium normally requires a per-origin grant. The desktop
controls whether a banner appears. The icon URL resolves against the document
base. The host can display a packed image and falls back to the app icon.

Listen for `show`, `click`, `close` and `error` on the returned object. An
uncanceled click asks the host to focus its window. Reusing a nonempty tag
replaces the previous notification across the app's windows. Call `close()`
to dismiss an individual notification. Closing the document releases its
remaining notifications. Rust modules use `app.notifications()` and
`Module::on_notification` with the same desktop service.

## Desktop launches

Set `shell.singleInstance` to `true` to forward a second process's launch to
the running app. Declaring `shell.urlSchemes` or `shell.fileAssociations`
enables it by default. Pass file and URL operands after `--`. A relative
file name resolves against the launching process's working directory.

On macOS, Finder and Launch Services send the installed app a URL or an
ordered list of documents. A matching open delivered at startup is part of
the initial activation. Later system opens have source `desktop`, with an
empty argument list and a null working directory. Launching the executable a
second time forwards its arguments and working directory to the primary.

```js
const native = globalThis[Symbol.for("oxreact.native")];
if (native?.activation) {
  const stop = native.activation.onOpen(({ targets }) => {
    for (const target of targets) {
      if (target.kind === "file") openFile(target.path);
      else openLink(target.url);
    }
  });
  // Call stop() when the view closes.
}
```

`activation.getInitial()` returns a promise for the initial activation.
`activation.onOpen(callback)` receives launches with a matching target.
`singleInstance.onSecondLaunch(callback)` receives every forwarded launch,
including one with an empty argument list. Both subscriptions return a
function that removes the listener. Each launch carries a string `id`,
`source`, `argv`, `cwd` and ordered `targets`. The initial query and
callbacks use the same ID for the same launch. Rust module code can use
`app.activation().initial().await`, `Module::on_open` and
`Module::on_second_launch`. Rust preserves native file names. The JavaScript
query rejects a non-Unicode path or argument and callback delivery reports
the conversion error to the page.

The host keeps up to 256 launches for a late page listener. When the queue
fills, it can expire the oldest page copy that an enabled Rust callback has
already handled successfully. The host logs the expired ID. Launches that
no module handled stay available to the page. When the host cannot make
room, the launching process receives an error and exits unsuccessfully.
`getInitial()` remains available even if the initial launch has left the
queue.

## Application updates

When `oxreact.config` has an `updater` section, `app.updater()` checks for a
signed release, downloads and verifies it, and installs it. The
[updater guide](updater.md) covers signing and publishing releases; this is
the module's side:

```rust
if let Some(update) = app.updater().check().await? {
    update
        .download_and_install(|progress| eprintln!("{progress:?}"), true)
        .await?;
}
```

`check()` resolves to `None` when the app is current. `check_with` takes
`UpdaterCheckOptions { headers, timeout_ms }`. `download(on_progress)` and
`install(relaunch)` run the two steps separately, and `close()` discards a
download. `UpdateProgress` is `Started`, `Progress` or `Finished`. Without an
`updater` section every call fails with `UpdaterError::Unsupported`; other
failures are `UpdaterError::Failed { name, message }`, where `name` is one of
the error names in the [guide](updater.md#javascript). `notes` and `pub_date`
come from the unsigned part of the manifest: show them as plain text.

## Script errors

A module can hear every uncaught script error and unhandled promise rejection
of the app's windows, their same-origin frames and their workers, without any
JavaScript in the page. Register in `setup`:

```rust
Module::new("reports").setup(|app| {
    app.on_script_error(|app, report| {
        eprintln!(
            "{:?} in {:?} at {}:{}:{}: {}",
            report.kind, report.realm, report.filename, report.line, report.column, report.message
        );
        if let Some(stack) = &report.stack {
            eprintln!("{stack}");
        }
    });
})
```

A `ScriptErrorReport` has `kind` (`Uncaught` or `UnhandledRejection`), `realm`
(`Window`, which includes its frames, or `Worker`), `message` (what the page's
`ErrorEvent.message` holds, such as `Uncaught TypeError: x is not a function`),
`filename`, `line` and `column` (1-based; 0 when unknown), `stack` (the thrown
value's `stack`, cut to 16 KiB, when it has one) and `default_prevented`.

The callback runs after the page's own `error` or `unhandledrejection`
listeners, so `default_prevented` tells you whether the page handled the
failure; decide for yourself whether to report those. It receives the `App` of
the failing window and runs on a blocking thread, so it may take a moment but
must not wait on the page. Reports are not ordered across threads, a callback
that panics is caught and printed, and a page that fails in a tight loop has
reports dropped once 256 are waiting. `on_script_error` returns a
`Subscription`; `cancel()` stops the callback, and dropping it does not.

A native module is part of the app, so this works in an app built with
`oxreact build`. It reports only what a running page raises: a page that has
hung, or a native crash, raises nothing.

## Tauri apps

A Tauri 2 app can keep both halves through the optional Tauri compatibility
module:

- the **Rust core** builds as a native module against the `oxreact-tauri`
  crate, which provides the Tauri API its commands use (`AppHandle`,
  `State`, `Emitter`, `Manager`, menus, and the dialog and opener plugins);
- the **frontend** runs unchanged through `@oxreact/tauri`, which
  provides `window.__TAURI_INTERNALS__` as a prelude.

```ts
// oxreact.config.ts
import { defineConfig } from "@oxreact/cli";
import { tauri } from "@oxreact/tauri/config";

export default defineConfig({
  ...tauri({ module: "app" }),
  native: {
    crate: "src-tauri",
    modules: ["app"],
    features: ["oxreact"],
    defaultFeatures: false,
    oxreactSource: "../oxreact",
  },
});
```

This example builds the separate `oxreact-tauri` compatibility crate by path
from a matching checkout. The registry instructions above apply to modules
that use the public `oxreact-native` API.

Use `tauri({ module: "app", label: "workbench" })` to set the primary
label. Each window’s Tauri metadata reports its own label.

```ts
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";

const editor = new WebviewWindow("editor", { url: "/editor", title: "Draft" });
await editor.once("tauri://created", () => console.log("Editor is visible"));
await editor.once("tauri://error", event => console.error(event.payload));
```

`WebviewWindow.getByLabel` and `getAll` look up live windows. Title, zoom,
focus, close and destroy address the handle’s label. A duplicate label or
unsupported URL rejects creation. Labels become available again after
close. `emit` reaches all listeners for an event. `emitTo("editor", …)`
selects listeners registered for that label and global event listeners,
even when a listener was registered from a different window.

On the Rust side, use `WebviewWindowBuilder::new(&app, label,
WebviewUrl::App(path))` and `.build()` in a blocking command. In async
work use `.build_async().await`. Menu and close hooks run on the event
loop, so spawn the async operation from those hooks.

The step-by-step port, with the table of Tauri features and their
equivalents, is in the migration skill's
[Tauri reference](../skills/oxreact-migrate/references/tauri.md).
Add `@oxreact/tauri` to the frontend's devDependencies at the same
version as `@oxreact/cli` (`npm install -D @oxreact/tauri`).

## Platform notes

- **macOS.** `oxreact build` writes `dist/<name>.app` with the app runtime in
  `Contents/MacOS` and signs the bundle ad hoc, as it does for the stock
  runtime. Sign it with your own identity for distribution.
- **Windows.** The runtime links with MSVC, so the Visual Studio Build
  Tools' C++ workload must be installed. `oxreact build` writes
  `dist\<name>.exe`.
- **Linux.** The runtime links against the system's fontconfig, like the
  stock runtime.
- An app runtime is built for the machine it is built on. Build on each
  platform you ship for.

## Crash reports

Use `app.crash_reports().pending()?` during app startup to read earlier reports, newest first. Call `app.crash_reports().acknowledge(&report.id)?` when the app has finished handling a report. `set_extra("channel", "beta")?` adds an annotation to future reports. `remove_extra("channel")?` clears it. See [Crash reports](debugging.md#crash-reports) for the storage and privacy details.
