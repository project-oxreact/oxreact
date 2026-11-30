// SPDX-License-Identifier: MIT
// The runtime lane for the react-dom cases the Node lane excludes. It runs
// them in squark-js's V8 realm on the real document engine (html5ever
// fragment parsing and Stylo selector matching) and checks the outcome
// against results.json. See README.md, "Runtime lane".
//
//   node tests/react-dom/runtime/run.mjs [--source PATH] [--update | --all]
//
// --update rewrites results.json. --all runs all 561 cases of the ten
// suites instead, as a control for the harness, and only writes a report
// under target/react-dom-runtime.

import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { laneData, laneScript, suiteManifest } from "./bundle.mjs";
import { allCases, caseResults, excludedCases, namePattern } from "./select.mjs";

const here = new URL("./", import.meta.url);
const root = fileURLToPath(new URL("../../../", here));
const upstream = "7aa5dda3b3e4c2baa905a59b922ae7ec14734b24";
const resultsFile = fileURLToPath(new URL("results.json", here));
const { values } = parseArgs({ options: { source: { type: "string" }, update: { type: "boolean" }, all: { type: "boolean" } } });
if (values.all && values.update) throw new Error("--all only reports; it cannot --update results.json");

const source = resolve(values.source ?? process.env.SQUARK_REACT_SOURCE ?? resolve(root, "target/react-19.0.0"));
const commit = spawnSync("git", ["rev-parse", "HEAD"], { cwd: source, encoding: "utf8" });
if (commit.status !== 0 || commit.stdout.trim() !== upstream) {
  throw new Error(`Expected an unmodified React v19.0.0 checkout at ${source} (${upstream}). See tests/react-dom/README.md.`);
}
const changes = spawnSync("git", ["status", "--porcelain", "--untracked-files=no"], { cwd: source, encoding: "utf8" });
if (changes.status !== 0 || changes.stdout.trim() !== "") throw new Error("The tracked React sources must be unmodified.");
if (!statSync(resolve(source, "node_modules/jest-cli/bin/jest.js"), { throwIfNoEntry: false })) {
  throw new Error(`Install the pinned React test dependencies in ${source}. See tests/react-dom/README.md.`);
}
if (!statSync(resolve(root, "packages/@strange-quark/dom/dist/index.js"), { throwIfNoEntry: false })) {
  throw new Error("Build squark-dom first: npm run build --workspace @strange-quark/dom");
}

const inventory = JSON.parse(readFileSync(new URL("../cases.json", here), "utf8"));
const cases = values.all ? allCases(inventory) : excludedCases(inventory);
const out = resolve(root, "target/react-dom-runtime");
const record = join(out, "record");
rmSync(out, { recursive: true, force: true });
mkdirSync(record, { recursive: true });
const env = { ...process.env, SQUARK_REACT_SOURCE: source, NODE_ENV: "development", RELEASE_CHANNEL: "stable" };
const started = Date.now();
const step = (label) => console.log(`[react-dom runtime lane] ${label} (${((Date.now() - started) / 1000).toFixed(1)} s)`);

// 1. Record: React's upstream jsdom configuration runs the selected cases
// once, and the recording transform and resolver keep the exact module
// code and resolution Jest used.
step(`recording ${cases.length} cases with upstream Jest`);
const patternFile = join(out, "names.txt");
writeFileSync(patternFile, namePattern(cases));
const suites = [...new Set(cases.map(({ suite }) => suite))].map(suite => `packages/react-dom/src/__tests__/${suite}`);
const jest = spawnSync(process.execPath, [
  "--experimental-vm-modules", "scripts/jest/jest.js", "--runInBand", "--no-cache",
  "--config", fileURLToPath(new URL("record/jest.config.cjs", here)),
  "--runTestsByPath", ...suites, "--json", "--outputFile", join(record, "jest.json"),
], {
  cwd: source,
  stdio: ["ignore", "ignore", "inherit"],
  timeout: 300_000,
  env: { ...env, SQUARK_REACT_RECORD: record, SQUARK_REACT_TEST_NAME_PATTERN_FILE: patternFile },
});
if (jest.error) throw jest.error;
const recorded = JSON.parse(readFileSync(join(record, "jest.json"), "utf8"));
const recordPassed = recorded.testResults.flatMap(suite => suite.assertionResults)
  .filter(test => test.status === "passed").map(test => test.fullName);
if (recordPassed.length !== cases.length || cases.some(({ name }) => !recordPassed.includes(name))) {
  throw new Error(`The jsdom record run passed ${recordPassed.length} of ${cases.length} cases; it must pass them all.`);
}

// 2. Bundle the recorded modules with the lane's Jest runtime.
step("bundling");
const data = laneData({
  source,
  record,
  env: { NODE_ENV: "development", RELEASE_CHANNEL: "stable", TZ: "UTC", ...(process.env.CI ? { CI: process.env.CI } : {}) },
});
writeFileSync(join(out, "lane.js"), laneScript(data));
writeFileSync(join(out, "manifest.json"), JSON.stringify({ suites: suiteManifest(source, cases) }, null, 2));

// 3. Run each suite in a fresh squark-js document runner with the real engine.
step("running in squark-js (cargo test -p squark-js --test document react_dom_lane)");
const cargo = spawnSync("cargo", [
  "test", "-p", "squark-js", "--test", "document", "--",
  "--ignored", "--exact", "react_dom_lane_tests::react_dom_runtime_lane", "--nocapture",
], { cwd: root, stdio: "inherit", timeout: 1_200_000, env: { ...process.env, SQUARK_REACT_LANE_DIR: out } });
if (cargo.error) throw cargo.error;
if (cargo.status !== 0) throw new Error(`cargo test exited with status ${cargo.status}`);

// 4. Compare with the committed results.
const lane = JSON.parse(readFileSync(join(out, "results.json"), "utf8"));
const results = caseResults(cases, lane.suites);
const summary = summarizeResults(results);
const report = {
  reactVersion: inventory.reactVersion,
  reactCommit: inventory.reactCommit,
  releaseChannel: inventory.releaseChannel,
  lane: "squark-js document runner: V8, squark-dom and the StaticDocument engine, one fresh realm per suite",
  summary,
  cases: results,
};
writeFileSync(join(out, "report.json"), JSON.stringify({ ...report, harnessErrors: lane.suites.map(s => [s.suite, s.harnessErrors]) }, null, 2));
step(`${summary.pass} of ${summary.total} cases pass in the runtime lane`);
for (const [feature, counts] of Object.entries(summary.byMissingFeature)) console.log(`  ${feature}: ${counts.pass}/${counts.total}`);
for (const result of results.filter(item => item.status === "fail")) console.log(`  FAIL ${result.name}\n       ${result.reason}`);


if (values.all) {
  step(`wrote ${join(out, "report.json")}`);
} else if (values.update) {
  writeFileSync(resultsFile, JSON.stringify(report, null, 2) + "\n");
  step(`wrote ${resultsFile}`);
} else {
  const expected = JSON.parse(readFileSync(resultsFile, "utf8"));
  const status = new Map(expected.cases.map(item => [`${item.suite}\0${item.name}`, item.status]));
  const changed = results.filter(item => status.get(`${item.suite}\0${item.name}`) !== item.status);
  if (changed.length > 0 || expected.cases.length !== results.length) {
    for (const item of changed) console.error(`  ${item.name}: results.json says ${status.get(`${item.suite}\0${item.name}`) ?? "nothing"}, the lane says ${item.status}`);
    console.error("The runtime lane no longer matches results.json; rerun with --update after checking the change.");
    process.exitCode = 1;
  }
}

function summarizeResults(results) {
  const byMissingFeature = {};
  for (const { missingFeature, status } of results) {
    byMissingFeature[missingFeature] ??= { total: 0, pass: 0 };
    byMissingFeature[missingFeature].total++;
    if (status === "pass") byMissingFeature[missingFeature].pass++;
  }
  const pass = results.filter(item => item.status === "pass").length;
  return { total: results.length, pass, fail: results.length - pass, byMissingFeature };
}
