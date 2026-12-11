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
