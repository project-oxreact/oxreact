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
