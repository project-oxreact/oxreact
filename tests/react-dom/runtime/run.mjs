// SPDX-License-Identifier: MIT
// The runtime lane for the react-dom cases the Node lanes exclude. It runs
// them in oxreact-js's V8 realm on the real document engine (html5ever
// fragment parsing and Stylo selector matching) and checks the outcome
// against each lane's results file. See README.md, "Runtime lane".
//
//   node tests/react-dom/runtime/run.mjs [--react VERSION[,VERSION...]|all]
//                                        [--source PATH] [--update | --all] [--compact]
//
// --react picks the React lanes as tests/react-dom/run.mjs does (default
// 19.0.0). --update rewrites the results files. --all runs every case of
// the ten suites instead, as a control for the harness, and only writes a
// report under target/react-dom-runtime.

import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { laneOptions } from "../prepare.mjs";
import { REACT_VERSIONS, reactCheckout, readInventory } from "../versions.mjs";
import { laneData, laneScript, suiteManifest } from "./bundle.mjs";
import { allCases, caseResults, excludedCases, namePattern } from "./select.mjs";

const here = new URL("./", import.meta.url);
const root = fileURLToPath(new URL("../../../", here));
const LANE = "oxreact-js document runner: V8, oxreact-dom and the StaticDocument engine, one fresh realm per suite";

/** A lane's results file: results.json for cases.json, results-<version>.json beside cases-<version>.json. */
export function resultsFile(version) {
  return fileURLToPath(new URL(REACT_VERSIONS[version].inventory.replace(/^cases/, "results"), here));
}

function checkSource(source, version) {
  const { commit } = REACT_VERSIONS[version];
  const head = spawnSync("git", ["rev-parse", "HEAD"], { cwd: source, encoding: "utf8" });
  if (head.status !== 0 || head.stdout.trim() !== commit) {
    throw new Error(`Expected an unmodified React v${version} checkout at ${source} (${commit}). See tests/react-dom/README.md.`);
  }
  const changes = spawnSync("git", ["status", "--porcelain", "--untracked-files=no"], { cwd: source, encoding: "utf8" });
  if (changes.status !== 0 || changes.stdout.trim() !== "") throw new Error("The tracked React sources must be unmodified.");
  if (!statSync(resolve(source, "node_modules/jest-cli/bin/jest.js"), { throwIfNoEntry: false })) {
    throw new Error(`Install the pinned React test dependencies in ${source}. See tests/react-dom/README.md.`);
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

/** Records, bundles and runs one lane; returns whether it matched its results file. */
function runLane(version, { source, update, all, compact }) {
  const checkout = resolve(source ?? reactCheckout(root, version));
  checkSource(checkout, version);
  // Jest reports real paths; the bundle places them relative to the checkout.
  const real = realpathSync(checkout);
  const inventory = readInventory(version);
  const cases = all ? allCases(inventory) : excludedCases(inventory);
  const out = resolve(root, compact ? "target/aot/react-dom-runtime" : "target/react-dom-runtime", version);
  const record = join(out, "record");
  rmSync(out, { recursive: true, force: true });
  mkdirSync(record, { recursive: true });
  const releaseEnv = { NODE_ENV: "development", RELEASE_CHANNEL: inventory.releaseChannel };
  const started = Date.now();
  const step = (label) => console.log(`[react-dom runtime lane ${version}] ${label} (${((Date.now() - started) / 1000).toFixed(1)} s)`);

  // 1. Record: React's upstream jsdom configuration runs the selected cases
  // once, and the recording transform and resolver keep the exact module
  // code and resolution Jest used.
  step(`recording ${cases.length} cases with upstream Jest`);
  const patternFile = join(out, "names.txt");
  writeFileSync(patternFile, namePattern(cases));
  const suites = [...new Set(cases.map(({ suite }) => suite))].map(suite => `packages/react-dom/src/__tests__/${suite}`);
  const jest = spawnSync(process.execPath, [
    "--max-old-space-size=6144", "scripts/jest/jest.js", "--runInBand", "--no-cache",
    "--config", fileURLToPath(new URL("record/jest.config.cjs", here)),
    "--runTestsByPath", ...suites, "--json", "--outputFile", join(record, "jest.json"),
  ], {
    cwd: real,
    stdio: ["ignore", "ignore", "inherit"],
    timeout: 600_000,
    env: { ...process.env, ...releaseEnv, OXREACT_REACT_SOURCE: real, OXREACT_REACT_RECORD: record, OXREACT_REACT_TEST_NAME_PATTERN_FILE: patternFile },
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
    source: real,
    record,
    env: { ...releaseEnv, TZ: "UTC", ...(process.env.CI ? { CI: process.env.CI } : {}) },
  });
  writeFileSync(join(out, "lane.js"), laneScript(data));
  writeFileSync(join(out, "manifest.json"), JSON.stringify({ suites: suiteManifest(real, cases) }, null, 2));

  // 3. Run the identical recording against the selected document host.
  step(compact ? "running in oxreact-compact (QuickJS-ng)" : "running in oxreact-js (V8)");
  const cargo = spawnSync("cargo", compact ? [
    "test", "-p", "oxreact-compact", "--test", "react_dom", "--",
    "--ignored", "--exact", "upstream_react_dom", "--nocapture",
  ] : [
    "test", "-p", "oxreact-js", "--test", "document", "--",
    "--ignored", "--exact", "react_dom_lane_tests::react_dom_runtime_lane", "--nocapture",
  ], { cwd: root, stdio: "inherit", timeout: 1_200_000, env: { ...process.env, OXREACT_REACT_LANE_DIR: out } });
  if (cargo.error) throw cargo.error;
  if (cargo.status !== 0) throw new Error(`cargo test exited with status ${cargo.status}`);

  // 4. Compare with the committed results.
  const lane = JSON.parse(readFileSync(join(out, "results.json"), "utf8"));
  if (compact && lane.engine?.engine !== "quickjs-ng") throw Error("missing compact engine identity");
  const results = caseResults(cases, lane.suites);
  const summary = summarizeResults(results);
  const report = {
    reactVersion: inventory.reactVersion,
    reactCommit: inventory.reactCommit,
    releaseChannel: inventory.releaseChannel,
    lane: compact ? "oxreact-compact document runner, QuickJS-ng source" : LANE,
    ...(compact ? { engine: lane.engine } : {}),
    summary,
    cases: results,
  };
  const reportFile = join(out, "report.json");
  writeFileSync(reportFile, JSON.stringify({ ...report, harnessErrors: lane.suites.map(s => [s.suite, s.harnessErrors]) }, null, 2));
  step(`${summary.pass} of ${summary.total} cases pass in the runtime lane`);
  for (const [feature, counts] of Object.entries(summary.byMissingFeature)) console.log(`  ${feature}: ${counts.pass}/${counts.total}`);
  for (const result of results.filter(item => item.status === "fail")) console.log(`  FAIL ${result.name}\n       ${result.reason}`);

  const file = resultsFile(version);
  if (all) {
    step(`wrote ${reportFile}`);
    return true;
  }
  if (update) {
    writeFileSync(file, JSON.stringify(report, null, 2) + "\n");
    step(`wrote ${file}`);
    return true;
  }
  const expected = JSON.parse(readFileSync(file, "utf8"));
  const status = new Map(expected.cases.map(item => [`${item.suite}\0${item.name}`, item.status]));
  const changed = results.filter(item => status.get(`${item.suite}\0${item.name}`) !== item.status);
  for (const item of changed) {
    console.error(`  ${item.name}: ${file} says ${status.get(`${item.suite}\0${item.name}`) ?? "nothing"}, the lane says ${item.status}`);
  }
  if (changed.length > 0 || expected.cases.length !== results.length) {
    console.error(compact ? `React ${version}: compact runtime differs from the reference. See ${reportFile}`
      : `React ${version}: the runtime lane no longer matches ${file}; rerun with --update after checking the change.`);
    return false;
  }
  return true;
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const { values } = parseArgs({ options: {
    compact: { type: "boolean" }, react: { type: "string" }, source: { type: "string" }, update: { type: "boolean" }, all: { type: "boolean" },
  } });
  if (values.compact && values.update) throw Error("--compact cannot update the reference results");
  if (values.all && values.update) throw new Error("--all only reports; it cannot --update the results files");
  if (!statSync(resolve(root, "packages/@oxreact/dom/dist/index.js"), { throwIfNoEntry: false })) {
    throw new Error("Build oxreact-dom first: npm run build --workspace @oxreact/dom");
  }
  const { versions, source } = laneOptions(values);
  const matched = versions.map(version => runLane(version, { ...values, source }));
  if (matched.includes(false)) process.exitCode = 1;
}
