<!-- SPDX-License-Identifier: MIT -->
# Library app registrations

One module per library compat app. Each module's default export registers the
app with `../library-apps.mjs`:

```js
export default {
  name: "lib-redux",          // the module's file name, without .mjs
  dir: "apps/lib-redux",      // the app, an npm workspace under apps/
  libraries: ["redux", "react-redux"],
  script: runReduxScript,      // runs unchanged on ChromiumDriver and SquarkDriver
};
```

The script returns `{ checkpoints, screenshots }` like the scripts in
`../scripts/`. `compat.test.mjs` runs every registered app in Chromium on
`npm test`, and `compare-apps.mjs --apps library` runs them in both engines
and writes `tests/results/library-apps/`.
