// SPDX-License-Identifier: MIT
import { execFile } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify, parseArgs } from "node:util";
import { chromium } from "playwright-core";
import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";
import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";
import { comparePngBuffers } from "../../reftests/src/compare.mjs";
import { awaitPageResult, nativeBinaries, repoRoot, runNativeCases, runVendorHarness,
  stageVendorPages, startStaticServer, summarize, WPT_REVISION } from "../lanes.mjs";
import { chromiumBackend, InputDispatcher, nativeBackend } from "../ui/actions.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const vendorRoot = path.resolve(here, "../vendor");
export const cases = JSON.parse(fs.readFileSync(path.join(here, "cases.json")));
const prerequisites = JSON.parse(fs.readFileSync(path.join(here, "prerequisites.json")));
const exec = promisify(execFile);
const nativeEnv = { OXREACT_VISIBLE_SCROLLBARS: "1", OXREACT_TEST_CLASSIC_SCROLLBARS: "1" };
const viewport = { width: 800, height: 600 };
const timeoutMs = 12_000;
const ready = `(() => ({
  report: document.readyState === "complete" && !document.documentElement.classList.contains("reftest-wait"),
  requests: window.__oxreactTestdriver?.take() || []
}))()`;

export function compareReference(subject, reference, relation, [maxDelta, maxPixels] = [0, 0]) {
  const metrics = comparePngBuffers(reference, subject, { maxChannelDelta: 0, maxDiffRatio: 0, generateDiff: false });
  if (metrics.reason?.startsWith("dimension mismatch")) throw new Error(metrics.reason);
  const same = metrics.maxObservedDelta <= maxDelta && metrics.diffPixels <= maxPixels;
  return { relation, pass: relation === "match" ? same : !same,
    maxDelta: metrics.maxObservedDelta, diffPixels: metrics.diffPixels, diffBounds: metrics.diffBounds };
}

async function chromiumScreenshot(browser, url) {
  const page = await browser.newPage({ viewport });
  try {
    await page.goto(url, { waitUntil: "load", timeout: timeoutMs });
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await page.evaluate(() => document.dispatchEvent(new Event("TestRendered")));
    const cdp = await page.context().newCDPSession(page);
    await awaitPageResult(expr => page.evaluate(expr), new InputDispatcher(chromiumBackend(page, cdp)), timeoutMs, ready, "reftest-wait");
    await page.evaluate(async () => {
      await document.fonts.ready;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    return await page.screenshot({ timeout: timeoutMs });
  } finally {
    await page.close();
  }
}

async function nativeScreenshot(file, root, pack, bins) {
  await exec(bins.oxreactBin, ["pack", root, "--html", path.join(root, file), "--out", pack], { timeout: timeoutMs });
  const driver = await OxreactDriver.launch({ binaryPath: bins.runtimeBin, args: [pack], ...viewport,
    gpuAdapter: process.env.OXREACT_GPU_ADAPTER, env: nativeEnv, timeoutMs });
  try {
    await driver.waitForIdle(2);
    await driver.eval('document.dispatchEvent(new Event("TestRendered"))');
    const probe = `window.__scrollbarReftestError ? {report: {error: window.__scrollbarReftestError}} : (${ready})`;
    const result = await awaitPageResult(expr => driver.eval(expr),
      new InputDispatcher(nativeBackend(driver)), timeoutMs, probe, "reftest-wait");
    if (result.error) throw new Error(result.error);
    await driver.waitForIdle(2);
    return await driver.screenshot();
  } finally {
    await driver.close();
  }
}

async function referencePairs(engine, entries, out, bins) {
  const work = fs.mkdtempSync(path.join(repoRoot, "target/scrollbar-wpt-"));
  let browser, server;
  try {
    const { root, resources } = stageVendorPages(vendorRoot, entries.map(([file]) => file))(work);
    if (engine === "native") {
      // The upstream page can throw during parsing, before the first poll.
      fs.appendFileSync(path.join(resources, "testdriver-vendor.js"),
        '\nwindow.addEventListener("error", event => { window.__scrollbarReftestError ??= event.message; });\n' +
        // Only the document element can be fullscreen here, so a request on any other
        // element fires fullscreenerror, and the page never sees fullscreenchange.
        'window.addEventListener("fullscreenerror", event => { window.__scrollbarReftestError ??= "fullscreenerror on " + event.target.localName; });\n');
    }
    if (engine === "chromium") {
      server = await startStaticServer({ routes: [{ prefix: "/", dir: root }] });
      browser = await chromium.launch({ executablePath: findChromiumPath(),
        ...chromiumRenderOptions({ visibleScrollbars: true, classicScrollbars: true }), timeout: timeoutMs });
    }
    const images = new Map();
    async function capture(file) {
      if (!images.has(file)) {
        const png = browser ? await chromiumScreenshot(browser, server.url + "/" + file)
          : await nativeScreenshot(file, root, path.join(work, "page.oxpak"), bins);
        images.set(file, png);
        const dst = path.join(out, file + ".png");
        fs.mkdirSync(path.dirname(dst), { recursive: true });
        fs.writeFileSync(dst, png);
      }
      return images.get(file);
    }
    const results = [];
    for (const [file, { references, fuzzy }] of entries) {
      try {
        const subject = await capture(file);
        const comparisons = [];
        for (const [relation, ref] of references) {
          comparisons.push({ reference: ref, ...compareReference(subject, await capture(ref), relation, fuzzy) });
        }
        results.push({ file, pass: comparisons.every(c => c.pass), comparisons });
      } catch (e) {
        results.push({ file, pass: false, error: e.message });
      }
    }
    return results;
  } finally {
    try { await browser?.close(); } finally {
      await server?.close();
      fs.rmSync(work, { recursive: true, force: true });
    }
  }
}

export async function runScrollbars({ engine, out, filter = "" }) {
  if (!["native", "chromium"].includes(engine)) throw new Error("expected native or chromium");
  fs.mkdirSync(out, { recursive: true });
  const selected = cases.harness.filter(file => file.includes(filter));
  const entries = Object.entries(cases.pairs).filter(([file]) => file.includes(filter));
  const bins = nativeBinaries();
  const options = { cases: selected, expected: {}, timeoutMs };
  const results = engine === "chromium"
    ? await runVendorHarness({ ...options, vendorRoot, visibleScrollbars: true, classicScrollbars: true })
    : await runNativeCases({ ...options, ...bins, stage: stageVendorPages(vendorRoot, selected),
      gpuAdapter: process.env.OXREACT_GPU_ADAPTER, env: nativeEnv });
  const report = { engine, revision: WPT_REVISION, harness: summarize(engine, selected, results),
    pairs: await referencePairs(engine, entries, out, bins) };
  // Keep raw pass counts. An allowance for a missing API or a pixel mismatch
  // must never hide a navigation, capture, packing or testdriver error.
  report.unexpected = [];
  for (const entry of report.harness.cases) {
    const missingBodyLoad = engine === "native" && entry.harnessStatus === "TIMEOUT" &&
      entry.subtests.length === 1 && entry.subtests[0].status === "NO_SUBTESTS" &&
      prerequisites.nativeHarness[entry.file]?.[entry.file]?.[1] === "bodyLoad";
    if (entry.status !== "ok" || (entry.harnessStatus !== "PASS" && !missingBodyLoad)) {
      report.unexpected.push(entry.file);
    }
    for (const test of entry.subtests.filter(test => !test.pass)) {
      const known = engine === "native" && prerequisites.nativeHarness[entry.file]?.[test.name];
      if (known && known[0] === test.status) test.prerequisite = prerequisites.reasons[known[1]];
      else report.unexpected.push(entry.file + "::" + test.name);
    }
  }
  const knownPairs = engine === "native" ? prerequisites.nativePairs : prerequisites.chromiumPairs;
  for (const entry of report.pairs.filter(entry => !entry.pass)) {
    const reason = knownPairs[entry.file];
    const knownResult = reason === "elementFullscreen" ? entry.error === "fullscreenerror on div"
      : reason && entry.comparisons?.some(comparison => !comparison.pass);
    if (knownResult) entry.prerequisite = prerequisites.reasons[reason];
    else {
      const edge = engine === "chromium" && process.platform === "darwin" &&
        prerequisites.macChromiumGlyphEdges[entry.file];
      const actual = entry.comparisons?.[0];
      if (edge && actual?.maxDelta === edge.maxDelta && actual.diffPixels === edge.diffPixels &&
          actual.diffBounds && Object.entries(edge.diffBounds).every(([key, value]) => actual.diffBounds[key] === value)) {
        entry.prerequisite = "Pinned macOS Chromium rasterizes the Ahem glyph edge differently in the reference.";
      } else {
        report.unexpected.push(entry.file);
      }
    }
  }
  fs.writeFileSync(path.join(out, "summary.json"), JSON.stringify(report, null, 2) + "\n");
  return report;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({ options: {
    engine: { type: "string", default: "chromium" },
    out: { type: "string" },
    filter: { type: "string" },
  } });
  const report = await runScrollbars({ ...values, out: path.resolve(values.out ?? `target/wpt-scrollbars/${values.engine}`) });
  const passed = report.pairs.filter(p => p.pass).length;
  console.log(`${report.engine}: ${report.harness.subtestsPassed}/${report.harness.subtestsTotal} subtests, ${passed}/${report.pairs.length} reference pages`);
  if (report.unexpected.length) {
    console.error("Unexpected results", report.unexpected);
    process.exitCode = 1;
  }
}
