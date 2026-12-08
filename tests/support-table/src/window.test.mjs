// SPDX-License-Identifier: MIT
// Needs oxreact-dom built (npm run build --workspace @oxreact/dom).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { CHROMIUM_DATA } from "./generate.mjs";
import { INSTALLERS, javascriptBuiltins, readOxreactWindow, runtimeInstallers } from "./window.mjs";

const chromium = JSON.parse(readFileSync(CHROMIUM_DATA, "utf8"));

test("the window is built with the install calls oxreact-js makes", () => {
  assert.deepEqual(INSTALLERS.map(([name]) => name).sort(), runtimeInstallers());
});

test("the install calls are read from oxreact-js's source", () => {
  const source = `
    let install = function(scope, api, "installDOM")?;
    for name in [
        "installConsole",
        "installFiles",
    ] {}
  `;
  assert.deepEqual(runtimeInstallers(source), ["installConsole", "installDOM", "installFiles"]);
});

test("oxreact-dom's window lists Web APIs, not ECMAScript's built-ins", async () => {
  const window = await readOxreactWindow(chromium.javascriptBuiltins);
  assert.equal(window.Node, "interface");
  assert.equal(window.document, "object");
  assert.equal(window.console, "object");
  assert.equal(typeof window.fetch, "string");
  for (const builtin of ["Promise", "Object", "WebAssembly", "JSON"]) assert.equal(window[builtin], undefined, builtin);
  // Event handler properties are not counted.
  assert.equal(window.onpopstate, undefined);
});

test("the Chromium reference leaves out what V8 defines on its own", () => {
  assert.ok(chromium.javascriptBuiltins.includes("Promise"));
  assert.ok(!chromium.javascriptBuiltins.includes("console"));
  for (const name of [...chromium.interfaces, ...chromium.functions, ...chromium.objects]) {
    assert.ok(!chromium.javascriptBuiltins.includes(name), name);
  }
  assert.ok(javascriptBuiltins().includes("Promise"));
});
