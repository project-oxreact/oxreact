// SPDX-License-Identifier: MIT
// UI Events, Pointer Events, ResizeObserver and IntersectionObserver WPT
// subsets: Chromium verifies every file, the Node lane runs the pure DOM
// files in oxreact-dom, and the native lane runs the rest in the runtime.

import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { WPT_REVISION, casesFor, loadCases, runUiWpt } from "./run.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");
const results = path.join(repoRoot, "tests/results/wpt-ui");

function failures(summary) {
  return JSON.stringify(
    summary.cases
      .filter((entry) => !entry.pass || entry.stale)
      .map((entry) => ({
        file: entry.file,
        error: entry.error,
        harnessStatus: entry.harnessStatus,
        harnessMessage: entry.harnessMessage,
        stale: entry.stale,
        subtests: entry.subtests.filter((subtest) => !subtest.pass || subtest.stale),
      })),
    null,
    2,
  );
}

test("every UI WPT case is listed once", () => {
  const all = casesFor(loadCases(), "chromium");
  assert.equal(new Set(all).size, all.length);
  assert.ok(all.length >= 300, `expected the imported subsets, got ${all.length} cases`);
});

test("the UI WPT subsets pass in Chromium", { timeout: 900_000 }, async () => {
  const summary = await runUiWpt({ engine: "chromium", outPath: path.join(results, "chromium.json") });
  assert.equal(summary.revision, WPT_REVISION);
  assert.equal(summary.failed, 0, failures(summary));
  assert.deepEqual(summary.stale, []);
});

test("the UI WPT Node lane matches its expected failures", { timeout: 300_000 }, async () => {
  const summary = await runUiWpt({ engine: "node", outPath: path.join(results, "node.json") });
  assert.ok(summary.total > 0);
  assert.equal(summary.failed, 0, failures(summary));
  assert.deepEqual(summary.stale, [], failures(summary));
});

test("the native UI WPT lane reports missing executables", async () => {
  const summary = await runUiWpt({
    engine: "native",
    oxreactBin: path.join(repoRoot, "target/wpt-ui-missing/oxreact"),
    runtimeBin: path.join(repoRoot, "target/wpt-ui-missing/oxreact-runtime"),
  });
  assert.equal(summary.status, "blocked");
  assert.match(summary.reason, /oxreact-runtime/);
});

test("the native UI WPT lane matches its expected failures", {
  timeout: 1_800_000,
  skip: process.env.OXREACT_GPU_TESTS !== "1",
}, async () => {
  const summary = await runUiWpt({ engine: "native", outPath: path.join(results, "native.json") });
  assert.equal(summary.status, "passing", failures(summary));
});
