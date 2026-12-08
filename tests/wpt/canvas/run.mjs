#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Canvas 2D WPT subset runner.
//
// The files under vendor/ are unmodified upstream WPT files pinned at
// WPT_REVISION; the BSD 3-Clause licence in ../../vendor/LICENSE.md applies.
// Run the pinned testharness.js in Chromium and the native runtime through
// the shared page lanes in ../lanes.mjs.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  REPORT_PROBE,
  WPT_REVISION,
  findChromiumPath,
  nativeBinaries,
  runChromiumCases,
  runNativeCases,
  startStaticServer,
  summarize,
} from "../lanes.mjs";

export { WPT_REVISION, findChromiumPath };

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");
const vendorRoot = path.join(__dirname, "vendor");
const sharedResources = path.join(repoRoot, "tests/wpt/vendor/resources");

/**
 * Serves upstream WPT paths: `/resources/*` from the canvas subset first and
 * the shared DOM subset second, `/html/canvas/*` from the canvas vendor tree.
 */
function startCanvasServer() {
  return startStaticServer({
    routes: [
      { prefix: "/resources/", dir: path.join(vendorRoot, "resources") },
      { prefix: "/resources/", dir: sharedResources },
      { prefix: "/html/canvas/", dir: path.join(vendorRoot, "html/canvas") },
      { prefix: "/fonts/", dir: path.join(vendorRoot, "fonts") },
      { prefix: "/images/", dir: path.join(vendorRoot, "images") },
    ],
    files: {
      "/resources/testharnessreport.js": {
        file: path.join(vendorRoot, "resources/testharnessreport.js"),
        append: REPORT_PROBE,
      },
    },
  });
}

function stageCanvas(work) {
  const root = path.join(work, "vendor");
  const resources = path.join(root, "resources");
  fs.cpSync(vendorRoot, root, { recursive: true, dereference: true });
  fs.cpSync(sharedResources, resources, { recursive: true, force: false, dereference: true });
  return { root, resources, htmlFor: (file) => path.join(root, "html/canvas", file) };
}

/** Run the pinned Canvas WPT subset in Chromium or the packed native runtime. */
export async function runCanvasWpt({
  engine = "chromium",
  filter = null,
  outPath = null,
  timeoutMs = 30_000,
  oxreactBin,
  runtimeBin,
  gpuAdapter = process.env.OXREACT_GPU_ADAPTER ?? null,
  env = null,
} = {}) {
  const casesPath = path.join(__dirname, "cases.json");
  const expectedPath = path.join(__dirname, "expected-failures.json");
  let cases = JSON.parse(fs.readFileSync(casesPath, "utf8"));
  const expected = JSON.parse(fs.readFileSync(expectedPath, "utf8"));
  if (filter) cases = cases.filter((file) => file.includes(filter));

  let summary;
  if (engine === "native") {
    const bins = nativeBinaries({ oxreactBin, runtimeBin });
    if (bins.missing) {
      summary = {
        ...summarize("native", cases, []),
        status: "blocked",
        reason: "Build oxreact and oxreact-runtime before running native Canvas WPT",
      };
    } else {
      const results = await runNativeCases({
        cases,
        stage: stageCanvas,
        expected,
        oxreactBin: bins.oxreactBin,
        runtimeBin: bins.runtimeBin,
        gpuAdapter,
        env,
        timeoutMs,
        workPrefix: "wpt-canvas-",
      });
      summary = summarize("native", cases, results);
      summary.status = summary.failed ? "failing" : "passing";
    }
  } else if (engine !== "chromium") {
    throw new Error(`Unknown engine ${engine}: expected chromium or native`);
  } else {
    const server = await startCanvasServer();
    try {
      // One page for the whole run: the canvas files drive no input, and a
      // page or context per file is slow and flaky under load.
      const results = await runChromiumCases({
        cases,
        urlFor: (file) => `${server.url}/html/canvas/${file}`,
        expected,
        timeoutMs,
      });
      summary = summarize(engine, cases, results);
    } finally {
      await server.close();
    }
  }

  if (outPath) {
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, `${JSON.stringify(summary, null, 2)}\n`);
  }
  return summary;
}

function parseArgs(argv) {
  const opts = { engine: "chromium", filter: null, outPath: null, json: false, reportOnly: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--engine" && argv[i + 1]) opts.engine = argv[++i];
    else if (arg === "--filter" && argv[i + 1]) opts.filter = argv[++i];
    else if (arg === "--out" && argv[i + 1]) opts.outPath = argv[++i];
    else if (arg === "--json") opts.json = true;
    else if (arg === "--report-only") opts.reportOnly = true;
  }
  return opts;
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const opts = parseArgs(process.argv.slice(2));
  const summary = await runCanvasWpt(opts);
  const outPath =
    opts.outPath ?? path.join(repoRoot, `tests/results/wpt-canvas/${opts.engine === "native" ? "native" : "summary"}.json`);
  if (!opts.outPath) {
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, `${JSON.stringify(summary, null, 2)}\n`);
  }
  if (opts.json) {
    console.log(JSON.stringify(summary, null, 2));
  } else if (summary.status === "blocked") {
    console.log(`canvas WPT ${summary.engine}: blocked (${summary.reason})`);
  } else {
    const pct = (summary.passRate * 100).toFixed(1);
    console.log(
      `canvas WPT ${summary.engine} (${WPT_REVISION.slice(0, 8)}): ${summary.passed}/${summary.total} files passed (${pct}%), ` +
        `${summary.subtestsPassed}/${summary.subtestsTotal} subtests`,
    );
    for (const result of summary.cases.filter((entry) => !entry.pass)) {
      console.log(`  FAIL ${result.file}${result.error ? `: ${result.error}` : ""}`);
      for (const subtest of result.subtests.filter((entry) => !entry.pass)) {
        console.log(`    ${subtest.status} ${subtest.name}${subtest.message ? `: ${subtest.message}` : ""}`);
      }
    }
  }
  if (summary.status !== "blocked" && summary.failed > 0 && !opts.reportOnly) {
    process.exit(1);
  }
}
