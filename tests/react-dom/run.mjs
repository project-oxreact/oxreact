// SPDX-License-Identifier: MIT
// Runs the upstream react-dom suites of one or more React lanes.
//
//   node tests/react-dom/run.mjs [--react VERSION[,VERSION...]|all] [--source PATH]
//                                [--baseline | --all] [--report FILE]
//
// Without --baseline or --all it runs each lane's passing cases in oxreact-dom
// and fails unless exactly the inventory's passing cases pass. Without
// --react it runs the lanes OXREACT_REACT_VERSIONS names, or the default lane.

import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { basename, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { laneOptions } from "./prepare.mjs";
import { DEFAULT_REACT_VERSION, REACT_VERSIONS, SUITES, reactCheckout, readInventory } from "./versions.mjs";

const here = new URL("./", import.meta.url);
const { PATTERN_FILE_ENV, testNamePattern } = createRequire(import.meta.url)("./name-pattern.cjs");
const root = fileURLToPath(new URL("../../", here));

/**
 * Where a lane writes its Jest JSON report. The default lane's passing run
 * keeps target/react-dom-passing.json, which the compat report reads. When
 * several lanes share one --report, each gets the file name with its version
 * appended.
 */
export function reportPath(version, { report, passing, several }, base = root) {
  if (report !== undefined) {
    const file = resolve(report);
    return several ? file.replace(/(\.json)?$/, `-${version}$1`) : file;
  }
  if (!passing) return undefined;
  const suffix = version === DEFAULT_REACT_VERSION ? "" : `-${version}`;
  return resolve(base, `target/react-dom-passing${suffix}.json`);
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

/** Runs one lane and returns its status, case counts and wall time. */
function runLane(version, { source, baseline, all, report, several }) {
  const started = performance.now();
  const checkout = resolve(source ?? reactCheckout(root, version));
  checkSource(checkout, version);
  const inventory = readInventory(version);
  const passingRun = !baseline && !all;
  const args = [
    // Ten suites in one Jest process outgrow Node's default heap on 2-vCPU CI
    // runners (about 2 GiB there), so give this process an explicit ceiling.
    "--max-old-space-size=6144",
    // No --experimental-vm-modules: environment.cjs loads oxreact-dom as a
    // classic script, and the flag makes React's suites about ten times slower.
    "scripts/jest/jest.js", "--runInBand",
    "--config", baseline ? "scripts/jest/config.source.js" : fileURLToPath(new URL("jest.config.cjs", here)),
    "--runTestsByPath", ...SUITES,
  ];
  const env = {
    ...process.env,
    OXREACT_REACT_SOURCE: checkout,
    NODE_ENV: "development",
    RELEASE_CHANNEL: inventory.releaseChannel,
  };
  delete env[PATTERN_FILE_ENV];
  if (passingRun) {
    // Too long for a Windows command line; jest.config.cjs reads it from here.
    const patternPath = resolve(root, `target/react-dom-test-names-${version}.txt`);
    mkdirSync(dirname(patternPath), { recursive: true });
    writeFileSync(patternPath, testNamePattern(inventory));
    env[PATTERN_FILE_ENV] = patternPath;
  }
  const jsonPath = reportPath(version, { report, passing: passingRun, several });
  if (jsonPath !== undefined) {
    mkdirSync(dirname(jsonPath), { recursive: true });
    args.push("--json", "--outputFile", jsonPath);
  }
  console.log(`\nReact ${version}: ${baseline ? "jsdom baseline" : all ? "oxreact-dom, every case" : "oxreact-dom, passing cases"}`);
  const result = spawnSync(process.execPath, args, { cwd: checkout, stdio: "inherit", env });
  if (result.error) throw result.error;
  const lane = { version, status: result.status ?? 1, seconds: (performance.now() - started) / 1000 };
  if (jsonPath !== undefined) {
    const json = JSON.parse(readFileSync(jsonPath, "utf8"));
    Object.assign(lane, { passed: json.numPassedTests, total: json.numTotalTests });
    if (passingRun && lane.status === 0) {
      for (const [file, { passing: expected }] of Object.entries(inventory.suites)) {
        const suite = json.testResults.find(suite => basename(suite.name) === file);
        const executed = suite?.assertionResults.filter(test => test.status === "passed").map(test => test.fullName);
        if (JSON.stringify(executed?.sort()) !== JSON.stringify([...expected].sort())) {
          console.error(`React ${version}: the passing-case run did not match the inventory for ${file}.`);
          lane.status = 1;
        }
      }
    }
  }
  return lane;
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const { values } = parseArgs({ options: {
    react: { type: "string" },
    source: { type: "string" },
    baseline: { type: "boolean" },
    all: { type: "boolean" },
    report: { type: "string" },
  } });
  const { versions, source } = laneOptions(values);
  const several = versions.length > 1;
  const lanes = versions.map(version => runLane(version, { ...values, source, several }));
  console.log("\nreact-dom lanes:");
  for (const lane of lanes) {
    const counts = lane.passed === undefined ? "" : ` ${lane.passed}/${lane.total} passed,`;
    console.log(`  React ${lane.version}:${counts} ${lane.status === 0 ? "ok" : `failed (${lane.status})`} in ${lane.seconds.toFixed(1)} s`);
  }
  const failed = lanes.find(lane => lane.status !== 0);
  if (failed !== undefined) process.exitCode = failed.status;
}
