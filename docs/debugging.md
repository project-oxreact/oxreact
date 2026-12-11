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
