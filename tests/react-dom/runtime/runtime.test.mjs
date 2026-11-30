// SPDX-License-Identifier: MIT
// Keeps the runtime lane honest without React or cargo: it selects exactly
// the cases cases.json excludes, results.json accounts for each of them,
// and the harness behaves like the parts of Jest it stands in for.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { format } from "node:util";
import { createContext, runInContext } from "node:vm";
import test from "node:test";
import { requireSpecifiers, virtualPath } from "./bundle.mjs";
import { caseResults, excludedCases, namePattern, summarize } from "./select.mjs";

const inventory = JSON.parse(readFileSync(new URL("../cases.json", import.meta.url), "utf8"));
const recorded = JSON.parse(readFileSync(new URL("results.json", import.meta.url), "utf8"));
const harness = (name) => readFileSync(new URL(`harness/${name}`, import.meta.url), "utf8");

test("the lane selects exactly the excluded cases, never a passing one", () => {
  const cases = excludedCases(inventory);
  const excluded = Object.entries(inventory.suites).flatMap(([suite, { excluded }]) => excluded.map(({ name, missingFeature }) => ({ suite, name, missingFeature })));
  assert.deepEqual(cases, excluded);
  assert.equal(cases.length, inventory.squarkDom.total - inventory.squarkDom.passed);
  const pattern = new RegExp(namePattern(cases));
  for (const { name } of cases) assert.ok(pattern.test(name), name);
  for (const [suite, { passing }] of Object.entries(inventory.suites)) {
    for (const name of passing) assert.ok(!pattern.test(name), `${suite}: ${name}`);
  }
});

test("results.json reports every excluded case once, with a reason for each failure", () => {
  const cases = excludedCases(inventory);
  assert.deepEqual(recorded.cases.map(({ suite, name, missingFeature }) => ({ suite, name, missingFeature })), cases);
  assert.equal(recorded.reactCommit, inventory.reactCommit);
  for (const item of recorded.cases) {
    assert.ok(item.status === "pass" || item.status === "fail", item.name);
    assert.equal(typeof item.reason === "string" && item.reason !== "", item.status === "fail", item.name);
  }
  const pass = recorded.cases.filter(item => item.status === "pass").length;
  assert.deepEqual([recorded.summary.total, recorded.summary.pass, recorded.summary.fail], [cases.length, pass, cases.length - pass]);
  for (const [feature, counts] of Object.entries(recorded.summary.byMissingFeature)) {
    const own = recorded.cases.filter(item => item.missingFeature === feature);
    assert.deepEqual(counts, { total: own.length, pass: own.filter(item => item.status === "pass").length }, feature);
  }
});

test("lane results must match the selection exactly", () => {
  const cases = [
    { suite: "a-test.js", name: "a one", missingFeature: "x" },
    { suite: "a-test.js", name: "a two", missingFeature: "x" },
  ];
  const ran = [{ suite: "a-test.js", results: [{ name: "a one", status: "passed", errors: [] }] }];
  assert.deepEqual(caseResults(cases, ran).map(item => item.status), ["pass", "fail"]);
  assert.match(caseResults(cases, ran)[1].reason, /^not run/);
  assert.throws(() => caseResults(cases, [{ suite: "a-test.js", results: [{ name: "a three", status: "passed" }] }]), /not an excluded case/);
  const twice = [{ name: "a one", status: "passed" }, { name: "a one", status: "failed", errors: [] }];
  assert.throws(() => caseResults(cases, [{ suite: "a-test.js", results: twice }]), /ran 2 times/);
  assert.equal(summarize(["\u001b[31mError: boom\u001b[39m\n    at f (x.js:1:1)\n  detail"]), "Error: boom detail");
});

test("paths are virtual and require specifiers are literal", () => {
  assert.equal(virtualPath("/src/react", "/src/react/packages/a/b.js"), "/react/packages/a/b.js");
  assert.throws(() => virtualPath("/src/react", "/elsewhere/c.js"), /outside/);
  assert.deepEqual(requireSpecifiers(`require("a"); require('./b'); require(name); x.require( "c" )`), ["a", "./b", "c"]);
});

test("util.format follows Node's rules", () => {
  const context = createContext({});
  runInContext(`${harness("node-core.js")}; globalThis.util = createUtil();`, context);
  const cases = [
    ["plain"], ["100%% sure"], ["%s"], ["%s %s", "a"], ["%s", "a", "b", 3], ["a", "b"], [1, 2],
    ["%d|%i|%f", "42.5", "42.5", "42.5"], ["%d", -0], ["%s", -0], ["%s", 10n], ["%d", 10n], ["%j", { a: [1] }],
    ["%c%s", "color: red", "x"], ["%x %s", "y"], ["%%s %s", "z"], ["%s", null], ["%s", undefined], ["%s", Symbol("s")],
    ["%s", { toString() { return "custom"; } }], ["%s", "multi\nline"], ["trailing %", "x"], ["Warning: %s.%s", "a", "b"],
  ];
  for (const args of cases) assert.equal(context.util.format(...args), format(...args), JSON.stringify(args.map(String)));
});

/** Runs lane.js in a fresh context over a tiny module set with stand-in Jest packages. */
function laneFor(modules, { inner = [], haste = {} } = {}) {
  const root = "/react";
  const transformed = Object.fromEntries(Object.entries(modules).map(([file, code]) => [`${root}${file}`, code]));
  const stubs = {
    "/react/node_modules/expect/index.js": `let state = {}; const expect = () => ({});
      expect.setState = s => Object.assign(state, s); expect.getState = () => state;
      expect.extractExpectedAssertionsErrors = () => []; module.exports = { expect };`,
    "/react/node_modules/jest-mock/index.js": `class ModuleMocker { fn() {} spyOn() {} isMockFunction() { return false; } mocked() {} replaceProperty() {}
      clearAllMocks() {} resetAllMocks() {} restoreAllMocks() {} } module.exports = { ModuleMocker };`,
    "/react/node_modules/@jest/fake-timers/index.js": `class LegacyFakeTimers { useFakeTimers() { globalThis.fake = true; } clearAllTimers() { globalThis.cleared = (globalThis.cleared ?? 0) + 1; } }
      module.exports = { LegacyFakeTimers };`,
  };
  const data = {
    root,
    sources: stubs,
    transformed,
    inner: inner.map(([dir, request, file]) => [`${root}${dir}`, request, file === null ? null : `${root}${file}`]),
    outer: Object.keys(stubs).map(file => [`${root}/node_modules/.lane`, file.slice(`${root}/node_modules/`.length, -"/index.js".length), file]),
    files: Object.keys(transformed),
    haste: Object.fromEntries(Object.entries(haste).map(([name, dir]) => [name, `${root}${dir}`])),
    config: { env: {}, testTimeout: 200, setupFiles: [`${root}/setup.js`], setupFilesAfterEnv: [] },
  };
  const log = [];
  const context = createContext({ setTimeout, clearTimeout, setInterval, clearInterval, queueMicrotask, performance, log });
  runInContext(`${harness("node-core.js")}\n${harness("lane.js")}\nglobalThis.createLane = createLane;`, context);
  return { lane: context.createLane(data, { simulateEventDispatch() {} }), log, context };
}

test("hooks run outer to inner around each selected test, and only selected tests run", async () => {
  const { lane, log } = laneFor({
    "/setup.js": "",
    "/t-test.js": `
      beforeEach(() => log.push("root before"));
      afterEach(() => log.push("root after"));
      describe("outer", () => {
        beforeEach(() => log.push("outer before"));
        afterEach(() => log.push("outer after"));
        it("runs", async () => { await null; log.push("runs"); });
        it("is filtered", () => log.push("filtered"));
        describe("inner", () => {
          beforeEach(() => { throw new Error("hook failed"); });
          it("fails in a hook", () => log.push("never"));
        });
        it("times out", () => new Promise(() => {}));
      });`,
  });
  const names = ["outer runs", "outer inner fails in a hook", "outer times out", "outer missing"];
  const results = JSON.parse(JSON.stringify(await lane.runSuite({ testPath: "/react/t-test.js", names })));
  assert.deepEqual(results.map(({ name, status }) => [name, status]), [
    ["outer runs", "passed"], ["outer inner fails in a hook", "failed"], ["outer times out", "failed"], ["outer missing", "missing"],
  ]);
  assert.match(results[1].errors[0], /hook failed/);
  assert.match(results[2].errors[0], /Exceeded timeout of 200 ms/);
  assert.deepEqual([...log].slice(0, 5), ["root before", "outer before", "runs", "outer after", "root after"]);
  assert.ok(!log.includes("filtered") && !log.includes("never"));
});

test("the registry resets, mocks, isolates and resolves as jest-runtime does", async () => {
  const { lane, context } = laneFor({
    "/setup.js": `jest.mock("dep", () => ({ mocked: true }));`,
    "/node_modules/dep/index.js": `module.exports = { mocked: false, count: (globalThis.loads = (globalThis.loads ?? 0) + 1) };`,
    "/packages/pkg/sub.js": `module.exports = "haste";`,
    "/t-test.js": `
      it("works", () => {
        const first = require("dep");
        if (first.mocked !== true) throw new Error("factory mock not used");
        if (jest.requireActual("dep").mocked !== false) throw new Error("requireActual returned the mock");
        if (require("dep") !== first) throw new Error("mock not cached");
        jest.resetModules();
        if (require("dep") === first) throw new Error("resetModules kept the mock instance");
        let isolated;
        jest.isolateModules(() => { isolated = jest.requireActual("dep"); });
        if (isolated === jest.requireActual("dep")) throw new Error("isolateModules shared the registry");
        if (require("pkg/sub") !== "haste") throw new Error("haste fallback failed");
        let missing;
        try { require("absent"); } catch (error) { missing = error.code; }
        if (missing !== "MODULE_NOT_FOUND") throw new Error("missing module did not throw MODULE_NOT_FOUND");
        try { require("unrecorded"); } catch (error) { if (!/not recorded/.test(error.message)) throw error; return; }
        throw new Error("unrecorded resolution did not throw");
      });`,
  }, {
    inner: [
      ["", "dep", "/node_modules/dep/index.js"],
      ["", "pkg/sub", null],
      ["", "/react/packages/pkg/sub", "/packages/pkg/sub.js"],
      ["", "absent", null],
    ],
    haste: { pkg: "/packages/pkg" },
  });
  const [result] = await lane.runSuite({ testPath: "/react/t-test.js", names: ["works"] });
  assert.equal(result.status, "passed", result.errors.join("\n"));
  assert.equal(context.fake, true, "legacy fake timers are installed before the test file");
  assert.ok(context.cleared >= 1, "resetModules clears fake timers");
  assert.match(lane.harnessErrors.join("\n"), /'unrecorded'/);
});
