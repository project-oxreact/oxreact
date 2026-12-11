#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// UI Events, Pointer Events, ResizeObserver and IntersectionObserver WPT
// subsets.
//
// The pages are unmodified upstream WPT files in ../vendor/, pinned at
// WPT_REVISION; the BSD 3-Clause licence in ../vendor/LICENSE.md applies.
// Every case runs in Chromium, the reference. A case in a `node` lane also
// runs in the Node runner (../run.mjs, oxreact-dom without layout); a case in
// a `native` lane runs in the packed native runtime.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { runWptCase } from "../run.mjs";
import {
  WPT_REVISION,
  nativeBinaries,
  runVendorHarness,
  runNativeCases,
  splitCase,
  stageVendorPages,
  summarize,
} from "../lanes.mjs";

export { WPT_REVISION };

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const defaultVendorRoot = path.resolve(__dirname, "../vendor");

export const SUBSETS = ["uievents", "pointerevents", "resize-observer", "intersection-observer", "iframes", "editing-host", "popover"];
export const ENGINES = ["chromium", "node", "native"];

// These gestures originate at the viewport-clipped centre of oversized
// content. At 800 × 600 that point falls on the classic horizontal scrollbar.
const clippedTouchTargets = new Set([
  "pointerevents/pointerevent_touch-action-inherit_child-auto-child-none_touch.html",
  "pointerevents/pointerevent_touch-action-inherit_child-pan-x-child-pan-x_touch.html",
  "pointerevents/pointerevent_touch-action-inherit_child-pan-x-child-pan-y_touch.html",
  "pointerevents/pointerevent_touch-action-svg-none-test_touch.html",
]);

function viewportForCase(file) {
  return { width: 800, height: clippedTouchTargets.has(file) ? 550 : 600 };
}

export function loadCases(casesPath = path.join(__dirname, "cases.json")) {
  return JSON.parse(fs.readFileSync(casesPath, "utf8"));
}

export function loadExpected(expectedPath = path.join(__dirname, "expected-failures.json")) {
  return JSON.parse(fs.readFileSync(expectedPath, "utf8"));
}

/**
 * The case ids one engine runs. Chromium runs every lane, including the
 * `chromium` lane of cases only the reference can drive (pen and touch input).
 */
export function casesFor(cases, engine, { subset = null, filter = null } = {}) {
  const out = [];
  for (const name of SUBSETS) {
    if (subset && name !== subset) continue;
    const lanes = cases[name] ?? {};
    for (const lane of ["node", "native", "chromium"]) {
      if (engine !== "chromium" && lane !== engine) continue;
      for (const id of lanes[lane] ?? []) out.push(id);
    }
  }
  return filter ? out.filter((id) => id.includes(filter)) : out;
}

function nodeResult(id, res, expected) {
  const subtests = res.failures.map((failure) => {
    const reason = expected[`${id}::${failure.subtest}`] ?? expected[id] ?? null;
    return {
      name: failure.subtest,
      status: failure.status,
      message: failure.message,
      pass: Boolean(reason),
      expected: reason,
      stale: false,
    };
  });
  const failedNames = new Set(res.failures.map((failure) => failure.subtest));
  const staleKeys = Object.keys(expected).filter(
    (key) => key.startsWith(`${id}::`) && !failedNames.has(key.slice(id.length + 2)),
  );
  return {
    file: id,
    status: "ok",
    harnessStatus: failedNames.has("(harness)") || failedNames.has("(setup)") ? "ERROR" : "OK",
    pass: subtests.every((subtest) => subtest.pass),
    stale: staleKeys.length > 0 || (Boolean(expected[id]) && res.failed === 0),
    staleKeys,
    subtestsTotal: res.subtests,
    subtestsPassed: res.passed,
    subtests,
  };
}

async function runNode(cases, expected, vendorRoot, onResult) {
  const results = [];
  for (const id of cases) {
    const { file } = splitCase(id);
    const res = await runWptCase(file, { vendorDir: vendorRoot });
    const result = nodeResult(id, res, expected);
    results.push(result);
    onResult?.(result);
  }
  return results;
}

/** Runs the subsets on one engine and returns a summary. */
export async function runUiWpt({
  engine = "chromium",
  subset = null,
  filter = null,
  cases = null,
  expected = null,
  vendorRoot = defaultVendorRoot,
  outPath = null,
  timeoutMs = 30_000,
  oxreactBin,
  runtimeBin,
  gpuAdapter = process.env.OXREACT_GPU_ADAPTER ?? null,
  env = null,
  onResult = null,
} = {}) {
  if (!ENGINES.includes(engine)) throw new Error(`Unknown engine ${engine}: expected ${ENGINES.join(", ")}`);
  const inventory = cases ?? loadCases();
  const selected = casesFor(inventory, engine, { subset, filter });
  const expectations = (expected ?? loadExpected())[engine] ?? {};

  let summary;
  if (engine === "node") {
    summary = summarize(engine, selected, await runNode(selected, expectations, vendorRoot, onResult));
  } else if (engine === "chromium") {
    summary = summarize(engine, selected, await runVendorHarness({ cases: selected, expected: expectations, vendorRoot, timeoutMs, onResult, viewportForCase }));
  } else {
    const bins = nativeBinaries({ oxreactBin, runtimeBin });
    if (bins.missing) {
      summary = {
        ...summarize(engine, selected, []),
        status: "blocked",
        reason: "Build oxreact and oxreact-runtime before running the native UI WPT lane",
      };
    } else {
      const results = await runNativeCases({
        cases: selected,
        viewportForCase,
        stage: stageVendorPages(vendorRoot, selected),
        expected: expectations,
        oxreactBin: bins.oxreactBin,
        runtimeBin: bins.runtimeBin,
        gpuAdapter,
        env,
        timeoutMs,
        workPrefix: "wpt-ui-",
        onResult,
      });
      summary = summarize(engine, selected, results);
    }
  }
  if (summary.status === undefined) {
    summary.status = summary.failed || summary.stale.length ? "failing" : "passing";
  }
  summary.bySubset = Object.fromEntries(
    SUBSETS.map((name) => {
      const ids = new Set(casesFor(inventory, engine, { subset: name }));
      const mine = summary.cases.filter((result) => ids.has(result.file));
      return [
        name,
        {
          files: mine.length,
          passed: mine.filter((result) => result.pass).length,
          subtestsTotal: mine.reduce((sum, result) => sum + result.subtestsTotal, 0),
          subtestsPassed: mine.reduce((sum, result) => sum + result.subtestsPassed, 0),
        },
      ];
    }),
  );

  if (outPath) {
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, `${JSON.stringify(summary, null, 2)}\n`);
  }
  return summary;
}

function parseArgs(argv) {
  const opts = { engine: "chromium", subset: null, filter: null, outPath: null, json: false, reportOnly: false, verbose: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--engine" && argv[i + 1]) opts.engine = argv[++i];
    else if (arg === "--subset" && argv[i + 1]) opts.subset = argv[++i];
    else if (arg === "--filter" && argv[i + 1]) opts.filter = argv[++i];
    else if (arg === "--out" && argv[i + 1]) opts.outPath = argv[++i];
    else if (arg === "--json") opts.json = true;
    else if (arg === "--report-only") opts.reportOnly = true;
    else if (arg === "--verbose") opts.verbose = true;
  }
  return opts;
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const opts = parseArgs(process.argv.slice(2));
  const repoRoot = path.resolve(__dirname, "../../..");
  const outPath = opts.outPath ?? path.join(repoRoot, `tests/results/wpt-ui/${opts.engine}.json`);
  const started = Date.now();
  const summary = await runUiWpt({
    ...opts,
    outPath,
    onResult: opts.verbose ? (result) => console.error(`${result.pass ? "ok  " : "FAIL"} ${result.file}`) : null,
  });
  const seconds = ((Date.now() - started) / 1000).toFixed(1);
  if (opts.json) {
    console.log(JSON.stringify(summary, null, 2));
  } else if (summary.status === "blocked") {
    console.log(`UI WPT ${summary.engine}: blocked (${summary.reason})`);
  } else {
    console.log(
      `UI WPT ${summary.engine} (${WPT_REVISION.slice(0, 8)}): ${summary.passed}/${summary.total} files passed, ` +
        `${summary.subtestsPassed}/${summary.subtestsTotal} subtests passed, in ${seconds}s`,
    );
    for (const [name, counts] of Object.entries(summary.bySubset)) {
      if (counts.files === 0) continue;
      console.log(`  ${name}: ${counts.passed}/${counts.files} files, ${counts.subtestsPassed}/${counts.subtestsTotal} subtests`);
    }
    for (const result of summary.cases.filter((entry) => !entry.pass)) {
      console.log(`  FAIL ${result.file}${result.error ? `: ${result.error}` : ""}`);
      for (const subtest of result.subtests.filter((entry) => !entry.pass)) {
        console.log(`    ${subtest.status} ${subtest.name}${subtest.message ? `: ${subtest.message}` : ""}`);
      }
    }
    for (const file of summary.stale) console.log(`  STALE expected failure now passes: ${file}`);
  }
  if (summary.status === "failing" && !opts.reportOnly) process.exit(1);
}
