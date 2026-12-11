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
  window made by `window.open` (it has an opener or a name) is left alone. A
  `noopener` window with no name is indistinguishable from the first and would
  connect too.
- **Frames.** React runs in the top document, so DevTools shows its tree. A
  same-origin iframe that React renders into with a portal is part of it, and
  the highlight and the picker place their boxes by the frame's offset. A
  React app running inside a frame is a separate realm and is not shown.
- **Fast Refresh** keeps working with the backend attached, and keeps state.
- **Highlight updates when components render** needs the Popover API, which
  Oxreact does not have yet, so the option does nothing.
- **Reload and profile** is not offered. The frontend only shows it when the
  page has `document.featurePolicy`, which Oxreact does not define, and the
  standalone frontend would not reload the page in any case. Start recording,
  then use the app.
- **Hook order.** The backend installs React's `__REACT_DEVTOOLS_GLOBAL_HOOK__`
  before any app script. If `@oxreact/dom` already put a minimal hook there for
  its forced-layout warnings, the backend takes its place and those warnings
  keep working.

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
