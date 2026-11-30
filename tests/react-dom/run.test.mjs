// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { resolve } from "node:path";
import test from "node:test";

import { reportPath } from "./run.mjs";

const root = resolve("/sq");

test("the default lane keeps the passing report the compat summary reads", () => {
  assert.equal(reportPath("19.0.0", { passing: true }, root), resolve(root, "target/react-dom-passing.json"));
  assert.equal(reportPath("18.3.1", { passing: true }, root), resolve(root, "target/react-dom-passing-18.3.1.json"));
  assert.equal(reportPath("19.3.1", { passing: true, several: true }, root), resolve(root, "target/react-dom-passing-19.3.1.json"));
});

test("baseline and full runs write a report only when asked", () => {
  assert.equal(reportPath("19.0.0", { passing: false }, root), undefined);
  assert.equal(reportPath("18.3.1", { passing: false, report: "out/base.json" }), resolve("out/base.json"));
});

test("lanes that share a --report each get the file with their version", () => {
  assert.equal(reportPath("18.3.1", { report: "out/base.json", several: true }), resolve("out/base-18.3.1.json"));
  assert.equal(reportPath("19.3.1", { report: "out/base", several: true }), resolve("out/base-19.3.1"));
});
