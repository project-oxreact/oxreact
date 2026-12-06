# Migrating an existing app

Strange Quark runs client-rendered React apps. An app built on a React
meta-framework (Next.js, TanStack Start, Remix, React Router framework
mode) or inside a desktop shell (Electron, Tauri, Electrobun) has parts
Strange Quark does not run: a server, or the shell's backend. Such an app
needs a migration first, and whether that migration is worth doing depends
on how much of the app lives in those parts.

The repository ships an agent skill,
[`strange-quark-migrate`](../skills/strange-quark-migrate/SKILL.md), that
does this work for you and tells you how it went. This page is for the
person running it: how to install and run it, what it gives back, and what
changes for each kind of app. The skill's own files are written for the
agent; you don't need to read them to use it.

## What the skill does

You ask your coding agent to migrate the app, or just whether it would
work on Strange Quark. The agent then works through four steps:

1. **Inventory.** It reads the app without changing it: what kind of app it
   is, which React version and bundler it uses, and what runs on a server
   or in the shell's backend. It writes down the 3 to 6 core flows, the
   things users mainly do with the app, before it migrates anything, so
   the measurements cannot be chosen to flatter the result.
2. **Migration.** On a new branch, it turns the app into a single-page
   React app that builds to static files, normally with Vite. It changes
   only what Strange Quark needs and records each change with its reason.
3. **Measurement.** It builds the migrated app twice, for headless Chromium
   and with a developer-hooks test build, then runs the same scripted flows in both. It
   compares DOM state and screenshots at every checkpoint, and records
   startup time, memory, input latency and binary size. For a desktop
   shell it measures the original app too, if it can build it.
4. **Verdict.** It writes a report that ends in *viable*, *partially
   viable* or *blocked*. Fixed rules pick the verdict, and every claim in
   the report points at the measurement behind it.

The skill works on its own git branch, `strange-quark-migration` (or
`strange-quark-migration-2` and so on, if that name is taken). It never
commits to your branch, never pushes, and never rewrites history. It needs
a clean working tree, and it stops and asks if yours is dirty. What
happens to the branch afterwards is up to you.

## Before you start

- **A git repository with a clean working tree.** Commit or stash your
  work first.
- **Strange Quark**, installed the way the app will use it
  (`npm install -D strange-quark`; see [Using it](../README.md#using-it)).
  Without it, the skill still does the inventory, the migration and the
  Chromium baseline, but the report says Strange Quark was not measured.
- **Chromium.** The measurement script looks for `$SQUARK_CHROMIUM_PATH`,
  then `/usr/bin/chromium`, then `chromium` or `google-chrome` on `PATH`.
- **The measurement dependencies**, installed once per machine outside
  your project:

  ```sh
  npm install --prefix ~/.cache/strange-quark-migrate playwright-core@1 pngjs@7
  ```

- **For a desktop shell:** whatever builds the original app (Electron, the
  Rust toolchain and WebView packages for Tauri, Bun for Electrobun). The
  skill can still run without it, but the report can't compare against
  the original.
- **For a Tauri app:** a checkout of this repository. The Rust core builds
  against crates in it (see [Tauri apps](native-modules.md#tauri-apps)).

## Installing the skill

The skill is the directory
[`skills/strange-quark-migrate`](../skills/strange-quark-migrate): a
`SKILL.md` with instructions, `references/` with one playbook per kind of
app, and `scripts/` with the scanner, the runtime probe and the
measurement script. Keep the directory together; the instructions call the
scripts by their path inside it.

**Claude Code** loads skills from `~/.claude/skills/` (for every project)
and from `.claude/skills/` inside a project. Copy or link the directory
into one of them:

```sh
git clone https://github.com/project-strange-quark/strange-quark
mkdir -p ~/.claude/skills
ln -s "$PWD/strange-quark/skills/strange-quark-migrate" ~/.claude/skills/
```

A link keeps the skill current when you pull the checkout.

**Other agents** that read skills in the same format (a directory with a
`SKILL.md` whose front matter has a `name` and a `description`) load it
from their own skills directory. See that agent's documentation for where
that is.

## Running a migration

Start the agent in the root of the app's repository and ask in plain
words, for example:

- "Would this app work on Strange Quark?"
- "Migrate this Next.js app to Strange Quark and tell me if it's viable."
- "Port this Electron app's renderer to Strange Quark."

In Claude Code you can also name the skill: `/strange-quark-migrate`.

The agent may ask you:

- to clean the working tree, if it is dirty;
- whether to run `git init`, if the app is not in a repository;
- which flows matter most, if the app's purpose isn't clear from the code;
- whether to move server code into a `server/` package or stub it, when
  extracting it would be a large piece of work.

A migration takes a while: the agent builds the app several times and
runs every flow in both engines, more than once.

## What you get back

Everything lands on the migration branch:

```
strange-quark-migration/
├─ INVENTORY.md     what the app is, its core flows, what the scan found
├─ inventory.json   the scanner's output
├─ probe.json       headless Web API results for the installed runtime
├─ MIGRATION.md     every change, with its reason and category
├─ flows.json       the core flows, as measured
├─ results/         measurements, screenshots and diffs
└─ REPORT.md        the verdict and its evidence
src/strange-quark-stubs/  only if anything was stubbed
squark.config.ts
```

Start with `REPORT.md`. The agent's last message gives the branch name,
the verdict and the three facts that decided it.

### The verdict

- **Viable:** the app builds and starts, every core flow passes in Strange
  Quark with equal DOM state and screenshots within tolerance, no core flow
  touches a stub or an unsupported API, nothing crashes, and performance is
  not materially worse than Chromium's.
- **Partially viable:** the app starts and at least one core flow passes,
  but something is stubbed, unsupported or out of tolerance. The report
  lists exactly what stands between it and viable.
- **Blocked:** the app can't be built or started, a core flow crashes, or
  the app's main purpose needs something Strange Quark doesn't support and
  no change to the app fixes (a WebGL scene, a `contenteditable` editor, or
  an iframe that must load an external site).

The skill's [verdict rules](../skills/strange-quark-migrate/SKILL.md#step-6-verdict-and-report)
give the exact thresholds. Screenshots count as matching when no more than
0.5% of pixels differ by more than 8 levels per colour channel. A flow that
touches a stub never counts as passing, and anything the agent did not
test is listed under "not tested".

### Gaps

The report labels every gap with the side that would have to change:

- a **migration gap** can be fixed in your app;
- a **Strange Quark gap** is a missing feature or a bug in Strange Quark.
  The report describes it well enough to file an issue;
- **by design** means Strange Quark does not plan to support it (server
  rendering, for example).

### Changes

`MIGRATION.md` sorts every change into one of three kinds:

- **mechanical:** same behaviour, different plumbing, such as `next/link`
  becoming a router `Link`;
- **behavioural:** something works differently now, such as data fetched
  on the client instead of rendered on the server;
- **stub:** functionality removed and replaced with a placeholder.

A stub lives in `src/strange-quark-stubs/`, keeps the original function's
signature and starts with a `// STRANGE-QUARK STUB:` comment that says what
the real code did. It returns clearly fake data or throws
`NotAvailableInStrangeQuark`, whichever lets the rest of the UI keep
working. Search for that comment to find every one.

## What changes, by where you come from

Every migration ends at the same place: a client-rendered React app whose
build writes static files, plus a `squark.config.ts` that names the window,
the build command and every host the app fetches from
([`network.allow`](configuration.md#network)). What it takes to get there
depends on where the app starts. The general limits, the same for every
app, are under [Compatibility](../README.md#compatibility).

### A plain React app

A Vite, Rsbuild, webpack or Parcel single-page app on React 18.3 or 19
needs no migration. Add `strange-quark` and run `squark build`. The skill
still helps here: it measures the app against Chromium and reports what
doesn't match. React older than 18.3 has to be upgraded first, which is a
risk of its own.

### Next.js

- **Kept:** components, styles (Tailwind, CSS Modules), TypeScript and
  path aliases.
- **Replaced:**
  - The App Router or Pages Router becomes React Router in data mode,
    with `page`, `layout`, `loading`, `error` and `not-found` files mapped
    to routes.
  - `next/link`, `next/image`, `next/font`, `next/head` and `next/dynamic`
    become their plain React or web equivalents.
  - `NEXT_PUBLIC_*` variables become `VITE_*`.
- **Server code:** server components that fetch, server actions, route
  handlers and `getServerSideProps` move behind an HTTP API in a `server/`
  package that the app calls with `fetch`. The native app is then a client
  of that server, which has to run somewhere, and the report says so.
  Caching, ISR and `revalidate` are dropped.
- **Watch for:** auth tied to Next's server (NextAuth or Auth.js, Clerk's
  Next SDK) is usually the biggest change and often the blocker. Static
  export (`output: 'export'`) doesn't avoid the migration, because it still
  ships Next's client runtime.

Full playbook: [`references/nextjs.md`](../skills/strange-quark-migrate/references/nextjs.md).

### TanStack Start

- **Kept:** TanStack Router, its file-based routes, `Link`, search params,
  route context and loaders that only call server functions.
- **Replaced:** Start's server and SSR entries go, and the router runs as a
  single-page app under plain Vite. `head()` becomes React 19 `<title>` and
  `<meta>`.
- **Server code:** each `createServerFn` becomes an endpoint in `server/`
  behind a `fetch` wrapper with the same signature, so most call sites
  don't change. API routes move there too.

Full playbook: [`references/tanstack-start.md`](../skills/strange-quark-migrate/references/tanstack-start.md).

### Remix and React Router framework mode

- **Kept:** `Link`, `NavLink`, `useNavigate`, `useParams`, `Outlet`,
  `useLoaderData`, `useFetcher` and `<Form>`, which all work in data mode.
- **Replaced:** the framework's Vite plugin and route config become
  `createBrowserRouter` with route objects. `root.tsx` moves into
  `index.html` and a root route. `meta` and `links` exports become
  `<title>`, `<meta>` and CSS imports.
- **Server code:** server `loader`s and `action`s move to `server/`
  endpoints, called from client loaders and actions. `clientLoader` and
  `clientAction` stay as they are.
- **Watch for:** cookie sessions. Strange Quark has no cookies, so auth has
  to move to tokens the client keeps and sends. That is usually the
  largest change.

Full playbook: [`references/remix-react-router.md`](../skills/strange-quark-migrate/references/remix-react-router.md).

### Electron

- **Kept:** the renderer, which is usually already a client-rendered React
  app. The main process stays in the repository, untouched, but does not
  run.
- **Renderer APIs.** Open dialogs become `<input type="file">`, save dialogs
  become `<a download>`, and clipboard access moves to `navigator.clipboard`.
  Pickers expose file contents. Electron-store preferences can move to
  `localStorage` or IndexedDB. Import existing user data separately.
  Use `window.open` for external URLs and same-origin app windows.
  [Opening app windows](native-modules.md#opening-app-windows)
- **Menus and tray.** In the renderer, get `native` from
  `globalThis[Symbol.for("strange-quark.native")]`. Pass the window menu
  template to `native.window.setMenu()`. Replace `Tray` with
  `native.tray.create()` and handle clicks and menu commands on the item.
  Closing its window removes it. Linux needs a StatusNotifier watcher and
  tray host. [Tray items](native-modules.md#system-tray-on-linux)
- **Global shortcuts.** Register with `native.globalShortcut.register()`.
  Handle press and release separately if the Electron callback should run
  once per press. Wayland requires the GlobalShortcuts portal and can
  report the user's chosen trigger. X11, macOS and Windows register
  directly and report conflicts. [Global shortcuts](native-modules.md#global-shortcuts)
- **Notifications.** Use the page's `Notification` constructor when
  available. Linux needs a notification service with action support for
  clicks. macOS needs a signed app bundle and a permission grant. Windows
  toasts use the per-user install's Start-menu identity and deliver clicks
  while the app is running. [Desktop notifications](native-modules.md#desktop-notifications)
- **Desktop opens and single instance.** Declare incoming URL schemes in
  `shell.urlSchemes` and document types in `shell.fileAssociations`.
  Either declaration enables single instance. Set `shell.singleInstance`
  to `true` for locking alone. Read startup targets with
  `native.activation.getInitial()` and listen with `onOpen()` on the same
  object. `native.singleInstance.onSecondLaunch()` also sees empty launches.
  A second executable invocation forwards the operands after `--` and its
  working directory. Finder opens arrive as typed targets.
  [Desktop launches](native-modules.md#desktop-launches)
- **Window state.** Move window size and title to `squark.config`. Set
  `shell.windowState: true` to restore the primary window and explicitly
  labelled top-level windows when reopened. Explicit dimensions override
  saved size. Wayland leaves placement to the compositor.
  [Window state](configuration.md#shell)
- **Updates.** Replace `autoUpdater` with `native.updater.check()` and
  download and install the returned update. Configure the manifest endpoint
  and public keys in `updater` and sign releases with `squark update`.
  Linux replaces the AppImage or standalone executable, macOS the app
  bundle, and Windows runs the per-user installer. [Updater guide](updater.md)
- **Stubbed unless ported.** Arbitrary file-system access, process spawning
  and native addons need a native module or another backend. Custom content
  protocols such as `protocol.handle()` have no renderer equivalent.
  [Native modules](native-modules.md)
- **Watch for:** an app whose main job is file-system or process work in
  the main process (an IDE's language servers, a git client), or a UI built
  on `<webview>`, `BrowserView` or external sites in iframes, is a sign of *blocked*.
  Same-origin app pages and inline previews can use [iframe documents](architecture.md#iframe-documents).

The report compares startup, memory and package size against the original
Electron app, which is usually the comparison Electron users care about.

Full playbook: [`references/electron.md`](../skills/strange-quark-migrate/references/electron.md).

### Tauri 2

Tauri apps keep the most, because both halves can come along through the
optional compatibility module:

- **Kept:**
  - the frontend runs unchanged, through `@strange-quark/tauri`, which
    provides the surface `@tauri-apps/api` and the official plugins call;
  - labeled `WebviewWindow` instances open app routes and support lookup,
    targeted events, title changes, zoom and close handling;
  - the Rust core's commands, `State`, events, menus, and the dialog and
    opener plugins compile unchanged as a
    [native module](native-modules.md#tauri-apps) against the
    `squark-tauri` crate;
  - `plugin:window-state`, with `shell.windowState: true`, saves size, position, maximized and fullscreen and
    restores them by flag. Visibility and decorations are not persisted, and
    a mask that selects only those is rejected;
  - `@tauri-apps/plugin-updater` runs on the [updater](updater.md), once
    `squark.config` has an `updater` section and releases are signed with
    `squark update`. The shim refuses `allowDowngrades`, `target` and
    `proxy`, which Tauri lets a page set but the signed manifest decides here.
    Tauri's minisign `pubkey` is not read: list ML-DSA-65 keys in
    `updater.publicKeys` instead.
- **Changed:** `src-tauri/Cargo.toml` gets a `squark` feature next to the
  Tauri one, so the same core builds for both shells. `tauri::Builder`
  setup moves into a Tauri-only module. Close and exit hooks become the
  native module's `on_close_requested` and `on_exit`.
- **Stubbed:** custom URI protocols that serve content and `convertFileSrc`
  in iframes.
- **Watch for:** Linux draws the menu bar inside the owning window. An
  accelerator runs when the page leaves the key event unhandled.

#### Desktop shell calls

| Official JavaScript entry point | Supported calls and behavior |
| --- | --- |
| `@tauri-apps/plugin-deep-link` | `getCurrent()` returns the ordered startup URLs or `null`. `onOpenUrl(fn)` delivers later URL opens and returns an unlisten function. File targets are filtered out. Declare schemes in `shell.urlSchemes`. Dynamic `register`, `unregister` and `isRegistered` reject. |
| `@tauri-apps/api/tray` | `TrayIcon.new({ id, icon, tooltip, action })`, `setTooltip`, `setIcon` and `close`. Omit the icon to use the bundled app icon, or pass an absolute packed PNG path, such as `/icons/sync.png`. Image resource IDs, raw bytes, clearing the icon, JS menu resources and visibility controls are unsupported. |
| `@tauri-apps/plugin-notification` | `isPermissionGranted()`, `requestPermission()` and `sendNotification(titleOrOptions)` use the desktop notification service. A notification can include a title, body, icon and silent flag. |
| `@tauri-apps/plugin-global-shortcut` | `register`, `unregister`, `unregisterAll` and `isRegistered`. The action callback receives press and release events for the registered shortcut. |

The tray action receives a Tauri `Click` with the item ID and button.
macOS and Windows report the pointer position and icon rectangle in screen
pixels on button-down. On Linux, a StatusNotifierItem activation supplies
the panel's x/y coordinates. The icon rectangle has zero size at the origin
because the panel does not supply one. The adapter reports an activation
as `Down` and maps primary, secondary and context actions to Left, Middle and
Right respectively.

A Rust core can build a tray with `tauri::tray::TrayIconBuilder::new` or
`with_id`, then call `tooltip`, `menu(&menu)` and `build(&app)` from a
blocking module command. An async task can await `build_async(&app)`. The
returned native item supports `update` and `remove`. Register menu and click
handlers with `Module::on_tray`.

For the single-instance startup plugin, set `shell.singleInstance` to
`true` in the Strange Quark config, or declare URL schemes or file
associations. Register the Rust callback on the module enabled by the app.

```rust
let module = tauri::single_instance::on_second_launch(
    squark_native::Module::new("app"),
    |app, _launch| {
        // Use _launch.argv and _launch.cwd to open operands relative to their sender.
        let _ = app.main_window().set_focus();
    },
);
```

The callback also runs for an empty second launch. The startup config owns
the process lock. The typed activation carries matching file and URL targets
alongside the original operands. [Desktop launches](native-modules.md#desktop-launches)

The report compares against the original Tauri app, which renders through
the system WebView.

Full playbook: [`references/tauri.md`](../skills/strange-quark-migrate/references/tauri.md).

### Electrobun

It goes the same way as Electron:

- **Kept:** the React view, built on its own with Vite.
- **Replaced:** follow the Electron mappings above for each typed RPC call.
  Tray items use `native.tray`, menus use `native.window.setMenu()`, and
  `Updater` moves to the configured `native.updater` and signed releases.
- **Stubbed unless ported:** Bun-side file access, `Bun.spawn` and
  `bun:sqlite`. Separate windows can load routes in the packed app and
  exchange messages through `postMessage`. Check embedded
  `BrowserView` layout and separate HTML entries individually.

Full playbook: [`references/electrobun.md`](../skills/strange-quark-migrate/references/electrobun.md).

## Without an agent

The skill's scripts run on their own with Node, so you can follow
[`SKILL.md`](../skills/strange-quark-migrate/SKILL.md) by hand:

```sh
SKILL=path/to/strange-quark/skills/strange-quark-migrate

# What the app is and what it uses that Strange Quark lacks
node $SKILL/scripts/scan.mjs . --out strange-quark-migration/inventory.json

# Headless Web APIs in the installed runtime
node $SKILL/scripts/probe.mjs --squark <path-to-squark-cli> \
  --out strange-quark-migration/probe.json

# Build a separate test copy for headless control (use the emitted .exe or .app on Windows or macOS)
squark build --developer-hooks --no-installer --out target/migration-test
node $SKILL/scripts/measure.mjs --dist dist --squark-binary target/migration-test \
  --flows strange-quark-migration/flows.json --out strange-quark-migration/results
```

Run desktop-shell flows separately in a window with the target platform’s
services and installation identity. A headless probe omits desktop APIs
such as notifications.

[`references/measuring.md`](../skills/strange-quark-migrate/references/measuring.md)
describes the flows format and how to read the results, and
[`references/report-template.md`](../skills/strange-quark-migrate/references/report-template.md)
the report.
