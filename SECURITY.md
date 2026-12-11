<!-- SPDX-License-Identifier: MIT -->
# Security

## Reporting a vulnerability

Please report security problems privately, through GitHub's private
vulnerability reporting: open the repository's **Security** tab and choose
**Report a vulnerability**. Don't open a public issue for them.

Say which version you used (`oxreact --version`, or
`<app> --version` for a built app), your platform, and how to reproduce the
problem. We will reply in the report, and fix what we confirm in the newest
release.

## What Oxreact protects, and what it doesn't

**An app's JavaScript is trusted code.** An Oxreact app is a native
program built from code its author ships. The runtime exposes only the web
APIs that oxreact-dom implements, but it is not a sandbox for hostile code
the way a browser tab is. Don't load untrusted remote scripts into an app.

**`network.allow` is a policy, not a sandbox.** The hosts in
`oxreact.config.ts`'s `network.allow` are the only ones `fetch` and
`WebSocket` may reach, which keeps an app to the servers its author meant
it to use. It does not make running untrusted code safe.

**Opening links.** A link to another origin, or one that opens a new
window, goes to the operating system's default handler, and the runtime
hands over only `http`, `https` and `mailto` URLs.

## Developer and test hooks

`oxreact build` disables developer hooks in the executable it produces.
The app loads its own pack, rejects requests for test control, debugger attachment, journal
recording and replay, forced-layout reports and developer overlays (the keyboard chord is off
and the `OXREACT_*` variables above are ignored), and opens
external URLs with the platform handler. This applies to the prebuilt
runtime and to apps with native modules.

To drive a built app from a test harness, build a separate copy with
`oxreact build --developer-hooks`, or set `build.developerHooks` to `true`
in its test configuration. The choice lives in the executable and is
covered by its code signature when signed. The bare `oxreact-runtime`,
`oxreact dev`, and the low-level pack command using a bare runtime also
provide the following hooks:

- **`--test-control <path>`** opens a local channel that the test
  harnesses use to drive the app. Through it, a client can evaluate
  JavaScript in the app (`dom.eval`), send keyboard, pointer, wheel and IME
  input, read and write the clipboard, queue answers to file dialogs, write
  screenshots to a path it names, and quit the app. The channel is off unless the flag is
  passed. On Linux and macOS it is a Unix socket that only the current user
  can open (mode 0600, created in a private directory). On Windows it is a
  named pipe whose access list admits only the current user, which refuses
  remote clients and which another process cannot create first.
- **`--inspect` and `--inspect-brk`** open the Chrome DevTools Protocol on a
  loopback TCP port. A debugger can evaluate JavaScript with the app's
  privileges, read live objects and take heap snapshots. Any local process
  able to reach the listener can discover the target URLs, including their
  random identifiers. The listener checks the HTTP Host and browser Origin.
  Start the inspector only when you trust the other processes that can
  reach it. It stays off until either flag is passed.
- **`--record-journal <file>` and `OXREACT_RECORD_JOURNAL`** write the
  session to a file: the document's changes, the text the page puts in it,
  the assets it loads and the frames it draws. The file holds the app's text
  and assets, so it is as sensitive as the app's own data. Whatever the page
  showed, including what a user typed into it and what it fetched, can be in
  it. Keep recordings out of bug reports and shared folders unless the app's
  content may be shared. The file is created with the user's default
  permissions. Without the flag or the variable nothing is recorded.
- **`--replay <file>`** reads such a recording and renders it with no
  JavaScript and no network. It opens only the file it is given and writes
  only the PNGs it is asked for. The file's contents are parsed, so replay
  only recordings you trust, as with any other file format you open.
- **`--forced-layout` and `OXREACT_FORCED_LAYOUT`** make the runtime watch for
  layout reads that force a layout and report them, with the app's own stack
  traces, to the page's console. This turns the console on for the page.
  Nothing leaves the process.
- **`--debug-overlays <list>`, `OXREACT_DEBUG_OVERLAYS` and the
  Ctrl+Alt+Shift chord** draw developer overlays (layout boxes, paint
  flashes, layer and tile borders, an overdraw heat map and the glyph and
  image atlas pages) over the window. Ctrl+Alt+Shift with a digit, or
  Control+Option+Shift on macOS, switches them in a window, and test control
  can switch them with `overlays.set`. The overlays only draw what the window
  already shows or what the renderer holds in memory, such as the atlas
  pages, which can include glyphs and images the page drew. A screenshot of
  an overlay therefore shows no more than a screenshot taken with
  `--test-control` could.
- **A pack argument.** An app given a path as its first argument runs that
  `.oxpak` or packed binary instead of its own pack.
- **`OXREACT_OPEN_EXTERNAL_COMMAND`** replaces the program that opens
  external links.

`oxreact dev --react-devtools` (or `OXREACT_REACT_DEVTOOLS`) adds one more, to
the dev pack only: the page connects out to a React DevTools frontend, which can
read and edit the app's component state. It connects to this machine unless you
name another host, and says so when you do. `oxreact build` never includes it.

Please report unexpected access to these hooks through private vulnerability
reporting as described above.
