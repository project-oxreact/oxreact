// SPDX-License-Identifier: MIT
// Keeps the runtime lane honest without React or cargo: for every React
// lane it selects exactly the cases the inventory excludes, the lane's
// results file accounts for each of them, and the harness behaves like the
// parts of Jest it stands in for.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { format } from "node:util";
import { createContext, runInContext } from "node:vm";
import test from "node:test";
import { REACT_VERSIONS, readInventory } from "../versions.mjs";
import { requireSpecifiers, virtualPath } from "./bundle.mjs";
import { resultsFile } from "./run.mjs";
import { allCases, caseResults, excludedCases, namePattern, summarize } from "./select.mjs";

const harness = (name) => readFileSync(new URL(`harness/${name}`, import.meta.url), "utf8");

for (const version of Object.keys(REACT_VERSIONS)) {
  const inventory = readInventory(version);
  test(`React ${version}: the lane selects exactly the excluded cases, never a passing one`, () => {
    const cases = excludedCases(inventory);
    const excluded = Object.entries(inventory.suites).flatMap(([suite, { excluded }]) => excluded.map(({ name, missingFeature }) => ({ suite, name, missingFeature })));
    assert.deepEqual(cases, excluded);
    // React 18.3.1 lists its upstream xit cases as skippedUpstream; they never run.
    const skipped = Object.values(inventory.suites).reduce((sum, suite) => sum + (suite.skippedUpstream?.length ?? 0), 0);
    assert.equal(cases.length, inventory.oxreactDom.total - inventory.oxreactDom.passed - skipped);
    const pattern = new RegExp(namePattern(cases));
    for (const { name } of cases) assert.ok(pattern.test(name), name);
    for (const [suite, { passing }] of Object.entries(inventory.suites)) {
      for (const name of passing) assert.ok(!pattern.test(name), `${suite}: ${name}`);
    }
    assert.equal(allCases(inventory).length, inventory.oxreactDom.total - skipped);
  });

  test(`React ${version}: its results file reports every excluded case once, with a reason for each failure`, () => {
    const recorded = JSON.parse(readFileSync(resultsFile(version), "utf8"));
    const cases = excludedCases(inventory);
    assert.deepEqual(recorded.cases.map(({ suite, name, missingFeature }) => ({ suite, name, missingFeature })), cases);
    assert.deepEqual([recorded.reactVersion, recorded.reactCommit], [version, inventory.reactCommit]);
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
}

test("lane results must match the selection exactly", () => {
  const cases = [
    { suite: "a-test.js", name: "a one", missingFeature: "x" },
    { suite: "a-test.js", name: "a two", missingFeature: "x" },
  ];
  const ran = [{ suite: "a-test.js", results: [{ name: "a one", status: "passed", errors: [] }] }];
  assert.deepEqual(caseResults(cases, ran).map(item => item.status), ["pass", "fail"]);
  assert.match(caseResults(cases, ran)[1].reason, /^not run/);
  assert.throws(() => caseResults(cases, [{ suite: "a-test.js", results: [{ name: "a three", status: "passed" }] }]), /not selected/);
  const twice = [{ name: "a one", status: "passed" }, { name: "a one", status: "failed", errors: [] }];
  assert.throws(() => caseResults(cases, [{ suite: "a-test.js", results: twice }]), /ran 2 times/);
  const same = [cases[0], cases[0]];
  assert.deepEqual(caseResults(same, [{ suite: "a-test.js", results: twice }]).map(item => item.status), ["pass", "fail"]);
  assert.equal(summarize(["\u001b[31mError: boom\u001b[39m\n    at f (x.js:1:1)\n  detail"]), "Error: boom detail");
});

test("paths are virtual and require specifiers are literal", () => {
  assert.equal(virtualPath("/src/react", "/src/react/packages/a/b.js"), "/react/packages/a/b.js");
  assert.equal(virtualPath("/src/react", "/src/react"), "/react");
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

test("Buffer converts as Node's does", () => {
  const context = createContext({ TextEncoder, TextDecoder, atob, btoa });
  runInContext(`${harness("node-core.js")}; globalThis.core = createNodeCore({ root: "/react", files: [], sources: {}, env: {}, realTimers: {} });`, context);
  const { Buffer: Shim } = context.core;
  for (const [text, encoding] of [["héllo", "utf8"], ["aGk=", "base64"], ["00ff10", "hex"], ["abc", "latin1"]]) {
    const ours = Shim.from(text, encoding);
    const node = Buffer.from(text, encoding);
    assert.deepEqual([...ours], [...node], `${encoding} bytes`);
    for (const out of ["utf8", "base64", "hex", "latin1"]) assert.equal(ours.toString(out), node.toString(out), `${encoding} as ${out}`);
  }
  assert.ok(Shim.isBuffer(Shim.alloc(2)) && !Shim.isBuffer(new Uint8Array(2)));
  assert.equal(typeof context.core.requireCore("timers").setImmediate, "function");
});

/** Runs lane.js in a fresh context over a tiny module set with stand-in Jest packages. */
function laneFor(modules, { inner = [], haste = {}, runner = "circus", isolation = "isolated" } = {}) {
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
    "/react/node_modules/jest-jasmine2/build/jasmine/spyRegistry.js": `exports.default = class SpyRegistry {
      constructor({ currentSpies }) { this.currentSpies = currentSpies; }
      spyOn(object, name) { const original = object[name]; object[name] = () => "spy"; this.currentSpies().push(() => { object[name] = original; }); }
      clearSpies() { for (const restore of this.currentSpies()) restore(); }
      allowRespy() {} };`,
    "/react/node_modules/jest-jasmine2/build/jasmine/createSpy.js": `exports.default = () => () => "spy";`,
  };
  const data = {
    root,
    sources: stubs,
    transformed,
    inner: inner.map(([dir, request, file]) => [`${root}${dir}`, request, file === null ? null : `${root}${file}`]),
    outer: Object.keys(stubs).map(file => [`${root}/node_modules/.lane`, file.slice(`${root}/node_modules/`.length).replace(/(\/index)?\.js$/, ""), file]),
    files: Object.keys(transformed),
    haste: Object.fromEntries(Object.entries(haste).map(([name, dir]) => [name, `${root}${dir}`])),
    config: { env: {}, testTimeout: 200, setupFiles: [`${root}/setup.js`], setupFilesAfterEnv: [], runner, fakeTimers: "legacy", isolation },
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

test("jasmine2 lanes keep jasmine's hook order, run the spec after a failed hook and clear spies", async () => {
  const { lane, log, context } = laneFor({
    "/setup.js": "",
    "/t-test.js": `
      jasmine.getEnv().afterEach(() => log.push("root after"));
      globalThis.target = { method: () => "real" };
      describe("block", () => {
        beforeEach(() => { log.push("before"); throw new Error("hook failed"); });
        afterEach(() => log.push("after 1"));
        afterEach(() => log.push("after 2"));
        it("spies", () => { spyOn(target, "method"); log.push(target.method()); });
      });`,
  }, { runner: "jasmine2" });
  const [result] = JSON.parse(JSON.stringify(await lane.runSuite({ testPath: "/react/t-test.js", names: ["block spies"] })));
  assert.equal(result.status, "failed");
  assert.match(result.errors[0], /hook failed/);
  assert.deepEqual([...log], ["before", "spy", "after 2", "after 1", "root after"]);
  assert.equal(context.target.method(), "real");
});

test("Jest 26 lanes reuse loaded shared modules inside isolateModules", async () => {
  const modules = {
    "/setup.js": "",
    "/node_modules/dep/index.js": "module.exports = {};",
    "/t-test.js": `
      it("isolates", () => {
        const shared = require("dep");
        let inner;
        jest.isolateModules(() => { inner = require("dep"); });
        globalThis.same = inner === shared;
      });`,
  };
  const inner = [["", "dep", "/node_modules/dep/index.js"]];
  for (const [isolation, same] of [["shared-first", true], ["isolated", false]]) {
    const { lane, context } = laneFor(modules, { inner, isolation });
    const [result] = await lane.runSuite({ testPath: "/react/t-test.js", names: ["isolates"] });
    assert.equal(result.status, "passed", result.errors.join("\n"));
    assert.equal(context.same, same, isolation);
  }
});
