# Debugging an Oxreact app

An Oxreact app is a native program, but you debug it with the tools you
already use for a web app: React DevTools for components, Chrome DevTools or
VS Code for JavaScript, and your own error reporting for failures in the
field. This guide says which tool answers which question and how to turn each
one on.

## Developer hooks

Anything that lets another process inspect or drive an app is a developer
hook. Hooks are off in an app built with `oxreact build` and on in
`oxreact dev`, in the bare `oxreact-runtime`, and in a build made with
`oxreact build --developer-hooks`. [SECURITY.md](../SECURITY.md) lists what
each one allows. Error and crash reporting is not a developer hook: it is a
feature of the app and works in a shipped build.

## React DevTools

`oxreact dev --react-devtools` connects the app's React to the standalone
React DevTools, so you get the component tree, props, state, hooks, editing,
the Profiler, hover highlights and the element picker, as in a browser.

```bash
npm i -D react-devtools-core@8        # in the app; nothing is bundled with Oxreact
npx react-devtools@8                  # the frontend, same major version
oxreact dev --react-devtools          # connects to 127.0.0.1:8097
```

Start the frontend first or after: the backend retries every two seconds.
The frontend and `react-devtools-core` must be the same version; Oxreact
warns when the backend's major version is not 8, the one it is tested with.
`--react-devtools=PORT`, `=HOST` or `=HOST:PORT` (`[::1]:8097` for IPv6)
chooses another endpoint, and `OXREACT_REACT_DEVTOOLS` does the same as the
flag. A host that is not this machine is used only when you name it, and
Oxreact says so, because the frontend can read and change the app's state.
The endpoint is added to the dev pack's `network.allow` for you.

What to know:

- **Dev only.** `oxreact build` never adds the backend: a production React
  has no profiler timings or hook names, and a shipped app must not open a
  socket to a debugger. Without the flag, `oxreact dev` is unchanged.
- **One window.** The standalone frontend keeps one backend and closes the
  older when another connects, so only the first window is instrumented. A
  window made by `window.open` is left alone, `noopener` ones included: the
  runtime says which window is the first.
- **Frames.** React runs in the top document, so DevTools shows its tree. A
  same-origin iframe that React renders into with a portal is part of it, and
  the highlight and the picker place their boxes by the frame's offset. A
  React app running inside a frame is a separate realm and is not shown.
- **Fast Refresh** keeps working with the backend attached, and keeps state.
- **Highlight updates when components render** works: the backend draws the
  outlines into a fixed, click-through `<canvas popover="manual">` in the
  top layer, above any `z-index`. One difference from Chromium: a fixed box
  larger than the window, which that canvas is by its padding, makes the root
  scroll here, so the page shows scrollbars while highlights are on and its
  layout width shrinks by their size.
- **Reload and profile** is not offered. The frontend only shows it when the
  page has `document.featurePolicy`, which Oxreact does not define, and the
  standalone frontend would not reload the page in any case. Start recording,
  then use the app.
- **Hook order.** The backend installs React's `__REACT_DEVTOOLS_GLOBAL_HOOK__`
  before any app script. If `@oxreact/dom` already put a minimal hook there for
  its forced-layout warnings, the backend takes its place and those warnings
  keep working.

## Chrome DevTools

Start your project with `oxreact dev --inspect` and paste the printed
`devtools://` URL into Chrome's address bar. To debug startup, use
`oxreact dev --inspect-brk`. The primary window waits for a debugger, then
stops before its first application statement. Set breakpoints in **Sources**
and press **Resume** to continue.

The default endpoint is `127.0.0.1:9229`. If that port is busy, use
`--inspect=0` for a free port or `--inspect=127.0.0.1:9230` for a specific
one. Both options also accept `localhost` and bracketed IPv6 loopback, for
example `--inspect-brk=[::1]:9230`. Use an equals sign before the address.
The runtime prints the bound address on stderr. The Vite server has its own
port.

Open `/json/list` on the printed HTTP address to find every live target.
Each window has a page target. Pick a same-origin iframe from the Console
execution-context selector. Dedicated workers have separate targets with their
own DevTools URLs. One debugger can attach to each target at a time. Closing
DevTools releases a breakpoint and lets the app continue. A window still
waiting for its first debugger can accept a new attachment.

- In **Sources**, set a breakpoint in the authored file and inspect locals
  in **Scope**. Vite supplies source maps for transformed modules, including
  replacements after a hot edit. An installed breakpoint can stop in a loop.
  The Pause button takes effect when the document thread next services debugger
  commands.
- In **Console**, expand logged objects, follow a location back to the app,
  and inspect reported exceptions and unhandled promise rejections. A handler
  added after a rejection was reported revokes that report.
- Use the JavaScript CPU profiler to record a busy app function. In **Memory**,
  take a heap snapshot of the selected isolate. Recording a snapshot pauses
  that isolate while V8 walks its heap. Other windows and workers can continue.

### Debug a packed app

Configure your bundler to emit source maps (for Vite, set
`build.sourcemap: true` in its config). Run this command to build a debugging copy.

```sh
oxreact build --developer-hooks --include-sourcemaps
```

Launch the resulting executable with `--inspect` or `--inspect-brk`. On
macOS, run the executable in the app bundle's `Contents/MacOS` directory
from a terminal to see the URL. A bare `oxreact-runtime` also accepts either
option alongside the path to an `.oxpak`.

Developer hooks enable attachment. The separate source-map option lets you
choose whether external `.map` files and the authored source they contain
travel with that debugging copy. DevTools reads packed maps from the running
target. Include the original files in the pack when the map omits
`sourcesContent`. Without usable mappings you can still debug generated
JavaScript. An inline source map is part of the JavaScript file and ships
even in an ordinary build.

### Attach with VS Code

Start the runtime with `--inspect`. Find your window or worker in
`http://127.0.0.1:9229/json/list` and copy its `webSocketDebuggerUrl`.
Add the target to `.vscode/launch.json` using a JavaScript attach configuration.

```json
{
  "version": "0.2.0",
  "configurations": [{
    "name": "Attach to Oxreact",
    "type": "node",
    "request": "attach",
    "websocketAddress": "ws://127.0.0.1:9229/REPLACE_WITH_TARGET_ID",
    "remoteHostHeader": "127.0.0.1:9229",
    "autoAttachChildProcesses": false,
    "restart": false
  }]
}
```

Match `remoteHostHeader` to the host and port in the copied URL. Run
**Attach to Oxreact** and evaluate `document.title` in the Debug Console
for a window. Copy a fresh URL when you relaunch the app.

## Layout and paint

Two tools answer "why is this slow or in the wrong place". Both are developer
hooks, so a build that disables hooks has neither.

### Forced layout

A layout read, such as `getBoundingClientRect()`, `offsetHeight` or
`getComputedStyle(el).width`, normally returns what the last frame laid out. If
the DOM changed since, the engine has to lay out first, and a loop that writes
and reads in turn does that work again on every pass. Start the app with
`oxreact dev --forced-layout` (or set `OXREACT_FORCED_LAYOUT=1`) and the
console warns the first time each pair of code sites does it:

```text
Forced synchronous layout: a layout read made the engine lay out because the DOM changed after the last layout.
read:
    at measure (src/List.tsx:41:18)
after this change:
    at setHeight (src/List.tsx:37:5)
```

The first block is where the read ran and the second is the write that made it
expensive. Each pair is reported once, and the first 50 pairs are kept. Ten
forced layouts in one task add a `Layout thrashing` warning with the read's
stack: do all the reads first, then the writes.

A read inside a function component's render gets its own message, with the
component's name when React gives one: measure in a layout effect instead. The
render phase is told apart through React's own bookkeeping, so it works with
React 18 and 19, in development and production builds, and with or without
React DevTools. Class components' `render()` are reported as ordinary forced
layouts.

Limits: only the app's main document is watched, not iframes or workers. Reads
the runtime makes itself, such as scrolling a caret into view, are not
reported. Turning detection on turns the page's console on, because that is
where warnings go.

### Overlays

Overlays draw on top of the window to show what the engine decided. They are
composited after the page, like the drag image, so they never change the page's
layout, hit testing, damage or tile cache, and with all of them off the runtime
does no overlay work: a screenshot with them off is byte-identical to one from
a build that does not have them.

| # | Name | Shows |
| --- | --- | --- |
| 1 | `layout` | The element under the pointer, with Chrome's colors: margin orange, border yellow, padding green, content blue. |
| 2 | `layout-all` | A one-pixel outline around every box on the page. |
| 3 | `paint-flash` | Each region the frame repainted, as a red wash that fades over half a second. The first frame flashes the whole window. |
| 4 | `layers` | The edges of the scroll frames (blue) and effect groups (purple) the compositor made. |
| 5 | `tiles` | The tile grid, in 512 px tiles, as grey lines. Tiles that were rasterized again this frame are tinted red, and tiles that were only shifted are tinted yellow. |
| 6 | `overdraw` | A heat map of how many times each pixel was drawn: clear for once, through to red for five or more. |
| 7 | `atlas` | Each glyph and image atlas page as a thumbnail in the bottom-right corner, with a bar under it for how full the page is. |

Turn them on any of these ways:

- `oxreact dev --debug-overlays layout,tiles`. The names are comma-separated,
  and `all` and `none` work too. The `oxreact-runtime` binary takes the same
  `--debug-overlays`, and `OXREACT_DEBUG_OVERLAYS` is the variable. A bad name
  in the flag is an error; a bad name in the variable is reported and ignored.
- **Ctrl+Alt+Shift** with a digit in a window. The digit is the number in the
  table: it flips that overlay, and **0** turns them all off. The chord is
  matched on the physical key, so it does not depend on the keyboard layout,
  and the page does not see it. On macOS use Control+Option+Shift. The runtime
  prints the overlays that are on, for example `oxreact: overlays: layout, tiles`.
  On a layout where AltGr counts as Ctrl+Alt, AltGr+Shift+digit is the chord
  too, so an app run with hooks on cannot type those characters. While an
  input method is composing, the digit goes to it and to the page, not to the
  chord. Holding one chord digit and pressing another works: each key is kept
  from the page until its own release.
- Test control: `overlays.set` with `{"names": "layout-all"}` (it replaces the
  whole set) and `overlays.get`, or `setOverlays()` and `overlays()` on the
  driver in `tests/compat`. A change draws on the next frame.
- `oxreact screenshot app.oxpak --out shot.png --overlays layout-all,tiles`
  renders a single frame with them, with no window.

Notes. `layers` marks scroll frames and effect groups, not every compositing
reason, and none of the overlays draw text labels. The overlay of an element
that sits under an effect, such as an opacity group, is drawn with that effect,
so a faded element has a faded box. `tiles` marks only the tiles the
compositor retained between frames; with no retained scene, a frame shows the
grid alone. Overdraw counts every draw of the frame, text and
images included.

## Error reporting

Uncaught errors and unhandled promise rejections behave as they do in a
browser, in the window, in its same-origin frames and in workers. The page's
own listeners hear them first:

```js
window.addEventListener("error", (event) => {
  report({ message: event.message, file: event.filename, line: event.lineno, stack: event.error?.stack });
});
window.addEventListener("unhandledrejection", (event) => {
  report({ reason: String(event.reason) });
  event.preventDefault(); // handled: nothing is printed
});
```

An error is an `ErrorEvent` whose message starts with `Uncaught`, as in
Chromium (`Uncaught TypeError: x is not a function`). A promise that is still
rejected with no handler when the microtask queue drains gets a cancelable
`PromiseRejectionEvent` named `unhandledrejection`; a handler added later
gets `rejectionhandled`. `window.onerror`, `onunhandledrejection`,
`onrejectionhandled` and the same handlers on a worker's global work too.
When no listener cancels the event, the runtime prints the error and its stack
to the terminal.

A native module can hear the same failures with no JavaScript, which is the
way to reach them when the page itself is what broke:
[`app.on_script_error`](native-modules.md#script-errors).

### Crash reports

Oxreact saves Rust panics and fatal V8 errors, including an exhausted JavaScript heap, in the app data directory under `crashes/`. Reports work in shipped apps. Set the top-level `crashReports` option to `false` to disable capture. No report is uploaded by the runtime.

```ts
import { crashReporter } from "@oxreact/cli/native";

await crashReporter.setExtra("channel", "beta");
for (const report of await crashReporter.pending()) {
  console.log(report.kind, report.thread.kind, report.message);
  // Acknowledge after the app has finished handling the report.
  await crashReporter.acknowledge(report.id);
}
```

`pending()` returns reports from completed runs, newest first. Two instances of the same app can share a store. New version-1 records identify their producing run by `process.pid` and `process.run_started_at` (Unix time in milliseconds). A report stays out of the list while its app or crash helper holds that run open. Older version-1 files remain readable. Without a start time, the store can identify reports from the current run by PID and timestamp, but cannot reliably identify a live peer.

Each report identifies the app, runtime, kind of failure and process uptime. Location, build ID, thread name and window are included when available. On a document thread the recorded window URL follows same-document navigation. A panic caught by an Oxreact recovery boundary can have `recovered: true`.

For a Rust panic, V8 CHECK failure or isolate heap OOM, the first JSON record contains the message and available failure details with `stack_pending: true`. The hook waits up to its three-second publication deadline for that write. Once publication is confirmed, the failing thread attempts stack capture, which can outlast that deadline. If capture and symbolization finish, an atomic update of the same ID fills `backtrace` and clears the marker. If the process exits first, `pending()` can return that minimal record with the marker still set and the reason in `backtrace`. The app can handle and acknowledge that record immediately. Keep your build's symbols to resolve stripped addresses using the build ID.

The store retains the newest 20 readable version-1 reports, each limited to 64 KiB of JSON. It quarantines malformed or oversized report indexes as `<id>.invalid`, outside the list and its retention count. It leaves readable newer-version indexes for a runtime that understands them. When reconciling interrupted writes, the store cleans up abandoned dumps and preserves a readable record if its dump is missing.

`directory()` gives the store path, or `null` when unavailable. JavaScript's `acknowledge()` accepts one ID or an array. It removes the index before its dump. A later stack or recovery update cannot recreate the acknowledged ID. The store accepts up to 16 annotations with keys of 1–64 bytes and values of up to 256 bytes. Use `setExtra(key, null)` to clear an annotation. If updating the active helper's annotation snapshot fails, the previous values remain in effect. Keep credentials and personal information out of annotations and ask for the user's consent before sharing a report.

After the first frame, the runtime starts a local helper and installs native crash capture. On Linux it handles fatal signals such as SIGSEGV, on Windows structured exceptions, and on macOS Mach exceptions. If the supervisor detects that its helper has exited, it reaps the helper, removes its endpoint and tries to start a replacement. Capture resumes when the new handler attaches.

For a native fault, the stacks are in the minidump named by the JSON record's `minidump` field. Linux and macOS limit the serialized dump to 64 MiB during capture. Windows requests DbgHelp's `MiniDumpNormal` (flags 0), which captures stacks and module information. DbgHelp writes directly to a file, so Windows checks the limit after writing. If the dump cannot be saved, the helper preserves an existing V8 fatal or OOM record for the run, or attempts to publish a minimal native report with `minidump: null` and the reason in `backtrace`.

If the app exits abruptly between creating its private IPC directory and handing ownership to the helper, an empty temporary directory named `oxc-<32 hex digits>` can remain. Crash reports are stored in the app data directory.

In three runs of the native crash fixture, median dump size was 448,268 bytes on Linux x86-64 and 690,623 bytes on macOS arm64. On Windows, one run of the fixture on a CI runner wrote 286,705 bytes. Actual sizes depend on the process and thread state.

The JSON replaces the home directory in text fields with `~`. A minidump contains exception and thread information, stacks and loaded module details. On Linux the writer omits the process command line and environment streams. Captured memory can still contain paths, credentials, arguments, environment values or document text. Treat it as sensitive when offering to share a report. Native faults before the helper attaches, power loss and forced termination can leave no dump.

An embedder API failure inside V8 or an out-of-memory failure without a current isolate can leave only a generic native crash report. Before the native monitor attaches, either can leave no report. An isolate heap OOM and a process-wide V8 CHECK failure have dedicated reporting callbacks.
