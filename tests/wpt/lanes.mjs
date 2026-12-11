// SPDX-License-Identifier: MIT
// Shared lanes for the WPT subsets that run pages: a static server for
// upstream paths, headless Chromium (the reference) and the packed native
// runtime. Both collect testharness.js results through a probe appended to
// `testharnessreport.js` and, when a page uses testdriver.js, perform its
// input requests through `InputDispatcher`.

import { execFile } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { chromium } from "playwright-core";

import { OxreactDriver } from "../compat/src/oxreact-driver.mjs";
import { chromiumRenderOptions, findChromiumPath } from "../../scripts/chromium-path.mjs";
import { InputDispatcher, chromiumBackend, nativeBackend } from "./ui/actions.mjs";

export { findChromiumPath };

export const WPT_REVISION = "f4d3f2eba09697ebcb2f338b8f2d709a3ce85217";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const repoRoot = path.resolve(__dirname, "../..");

const STATUS = ["PASS", "FAIL", "TIMEOUT", "NOTRUN", "PRECONDITION_FAILED"];

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".xhtml": "application/xhtml+xml; charset=utf-8",
  ".svg": "image/svg+xml",
  ".ttf": "font/ttf",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".png": "image/png",
  ".gif": "image/gif",
  ".jpg": "image/jpeg",
  ".json": "application/json; charset=utf-8",
  ".idl": "text/plain; charset=utf-8",
};

// Appended to `testharnessreport.js`: it is the first script that runs after
// `testharness.js`, so the collector is registered before any test starts and
// before the load event the harness waits for.
export const REPORT_PROBE = `
;(function () {
  // This test replaces its body on each drag and detaches testharness's results
  // container. Other pointer pages use the space occupied by the HTML report.
  if (location.pathname === "/selection/anchor-removal.html") setup({ output: false });
  window.__oxreactWpt = { done: false, tests: [], harnessStatus: null, harnessMessage: "" };
  add_completion_callback(function (tests, harnessStatus) {
    window.__oxreactWpt.done = true;
    window.__oxreactWpt.harnessStatus = harnessStatus ? harnessStatus.status : null;
    window.__oxreactWpt.harnessMessage = harnessStatus && harnessStatus.message ? String(harnessStatus.message) : "";
    window.__oxreactWpt.tests = tests.map(function (test) {
      return { name: test.name || "", status: test.status, message: test.message || "" };
    });
  });
})();
`;

/**
 * The probe for one case. A variant (`?mouse`) cannot reach a packed page's
 * URL, so the native lane sets it with `history.replaceState` before the
 * test's own scripts read `location.search`.
 */
export function reportProbe(variant = "") {
  if (!variant) return REPORT_PROBE;
  return `${REPORT_PROBE}
;(function () {
  if (location.search !== ${JSON.stringify(variant)}) {
    history.replaceState(history.state, "", location.pathname + ${JSON.stringify(variant)});
  }
})();
`;
}

export function statusName(value) {
  return STATUS[value] ?? String(value);
}

/** `file?variant` → `{ file, variant }`. */
export function splitCase(id) {
  const query = id.indexOf("?");
  return query === -1 ? { file: id, variant: "" } : { file: id.slice(0, query), variant: id.slice(query) };
}

/**
 * Serves upstream WPT paths from `routes` (`{ prefix, dir }`, first match
 * wins) and `files` (exact path → `{ file, append }`), ignoring queries.
 */
export function startStaticServer({ routes, files = {} }) {
  return new Promise((resolve, reject) => {
    const server = http.createServer((req, res) => {
      const pathname = decodeURIComponent(new URL(req.url || "/", "http://127.0.0.1").pathname);
      const send = (target, append = "") => {
        res.writeHead(200, {
          "Content-Type": MIME[path.extname(target).toLowerCase()] || "application/octet-stream",
          "Cache-Control": "no-store",
        });
        if (append) {
          res.end(Buffer.concat([fs.readFileSync(target), Buffer.from(append)]));
        } else {
          fs.createReadStream(target).pipe(res);
        }
      };
      const exact = files[pathname];
      if (exact && fs.existsSync(exact.file)) {
        send(exact.file, exact.append ?? "");
        return;
      }
      for (const route of routes) {
        if (!pathname.startsWith(route.prefix)) continue;
        const rel = path.normalize(pathname.slice(route.prefix.length)).replace(/^(\.\.[/\\])+/, "");
        const target = path.join(route.dir, rel);
        if (!target.startsWith(route.dir) || !fs.existsSync(target) || fs.statSync(target).isDirectory()) {
          continue;
        }
        send(target);
        return;
      }
      res.writeHead(404);
      res.end("Not Found");
    });
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      resolve({
        url: `http://127.0.0.1:${port}`,
        close: () => new Promise((r) => server.close(() => r())),
      });
    });
  });
}

export function expectedReason(expected, file, name) {
  return expected[`${file}::${name}`] ?? expected[file] ?? null;
}

/**
 * One file's result. A subtest passes, or fails with an expected reason; an
 * expected failure that passes is `stale`, so the list stays true.
 */
export function collectResult(file, collected, expected) {
  const subtests = collected.tests.map((test) => {
    const name = test.name || file;
    const reason = expectedReason(expected, file, name);
    const passed = test.status === 0;
    return {
      name,
      status: statusName(test.status),
      message: test.message,
      pass: passed || Boolean(reason),
      expected: reason ?? null,
      stale: passed && Boolean(expected[`${file}::${name}`]),
    };
  });
  if (subtests.length === 0) {
    subtests.push({
      name: file,
      status: "NO_SUBTESTS",
      message: "testharness reported completion with no tests",
      pass: Boolean(expectedReason(expected, file, file)),
      expected: expectedReason(expected, file, file),
      stale: false,
    });
  }
  const harnessStatus = collected.harnessStatus ?? 0;
  const harnessReason = harnessStatus === 0 ? null : expectedReason(expected, file, "(harness)");
  const failed = subtests.filter((subtest) => !subtest.pass);
  const allPassed = harnessStatus === 0 && subtests.every((subtest) => subtest.status === "PASS");
  return {
    file,
    status: "ok",
    harnessStatus: statusName(harnessStatus),
    harnessMessage: collected.harnessMessage || "",
    pass: failed.length === 0 && (harnessStatus === 0 || Boolean(harnessReason)),
    stale: (allPassed && Boolean(expected[file])) || subtests.some((subtest) => subtest.stale),
    subtestsTotal: subtests.length,
    subtestsPassed: subtests.filter((subtest) => subtest.status === "PASS").length,
    subtests,
  };
}

export function errorResult(file, error, expected) {
  const reason = expectedReason(expected, file, "(harness)");
  return {
    file,
    status: "error",
    harnessStatus: null,
    pass: Boolean(reason),
    stale: false,
    subtestsTotal: 0,
    subtestsPassed: 0,
    error: error?.message || String(error),
    subtests: [],
  };
}

export function summarize(engine, cases, results) {
  const passed = results.filter((result) => result.pass).length;
  const subtestsTotal = results.reduce((sum, result) => sum + result.subtestsTotal, 0);
  const subtestsPassed = results.reduce((sum, result) => sum + result.subtestsPassed, 0);
  return {
    engine,
    revision: WPT_REVISION,
    total: cases.length,
    passed,
    failed: cases.length - passed,
    stale: results.filter((result) => result.stale).map((result) => result.file),
    passRate: cases.length === 0 ? 1 : passed / cases.length,
    subtestsTotal,
    subtestsPassed,
    cases: results,
  };
}

const HARNESS_STATE = `(() => {
  const report = window.__oxreactWpt;
  const driver = window.__oxreactTestdriver;
  const requests = driver ? driver.take() : [];
  return { report: report && report.done ? report : null, requests };
})()`;

// Slower than a 60 Hz frame: the headless runtime ticks a frame the page
// asked for only after a frame interval with no test-control call, so a
// faster poll would starve requestAnimationFrame.
const POLL_MS = 25;

/**
 * Polls a page until testharness.js reports completion, performing the
 * testdriver.js requests it queues on the way.
 */
export async function awaitHarness(evaluate, dispatcher, timeoutMs) {
  return awaitPageResult(evaluate, dispatcher, timeoutMs, HARNESS_STATE, "testharness");
}

export async function awaitPageResult(evaluate, dispatcher, timeoutMs, probe, label) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const state = await evaluate(probe);
    if (state?.report) return state.report;
    const requests = state?.requests ?? [];
    for (const request of requests) {
      let error = null;
      try {
        await dispatcher.perform(request);
      } catch (cause) {
        error = cause?.message || String(cause);
      }
      await evaluate(`window.__oxreactTestdriver.settle(${request.id}, ${JSON.stringify(error)})`);
    }
    if (requests.length === 0) await sleep(POLL_MS);
  }
  throw new Error(`${label} did not report completion within ${timeoutMs}ms`);
}

/**
 * Runs `cases` in headless Chromium. `urlFor(id)` gives each page's URL;
 * `pagePerCase` opens a fresh page for each file, so no pointer or focus
 * state carries over between files that drive input.
 */
export async function runChromiumCases({
  cases,
  urlFor,
  expected,
  timeoutMs = 30_000,
  pagePerCase = false,
  classicScrollbars,
  viewportForCase,
  visibleScrollbars,
  onResult = null,
}) {
  const browser = await chromium.launch({
    executablePath: findChromiumPath(),
    ...chromiumRenderOptions({ visibleScrollbars, classicScrollbars }),
    timeout: timeoutMs,
  });
  const results = [];
  try {
    // One context for the whole run: a context per file is slow and flaky
    // under load.
    const context = await browser.newContext({ viewport: { width: 800, height: 600 } });
    let page = null;
    let cdp = null;
    try {
      for (const id of cases) {
        if (!browser.isConnected()) {
          throw new Error(`Chromium closed after ${results.length}/${cases.length} cases`);
        }
        if (page === null || pagePerCase) {
          await cdp?.detach().catch(() => undefined);
          await page?.close().catch(() => undefined);
          page = await context.newPage();
          page.setDefaultTimeout(timeoutMs);
          cdp = await context.newCDPSession(page);
        }
        const dispatcher = new InputDispatcher(chromiumBackend(page, cdp));
        let result;
        try {
          if (viewportForCase) await page.setViewportSize(viewportForCase(id));
          await page.goto(urlFor(id), { waitUntil: "load", timeout: timeoutMs });
          const report = await awaitHarness((expr) => page.evaluate(expr), dispatcher, timeoutMs);
          result = collectResult(id, report, expected);
        } catch (error) {
          result = errorResult(id, error, expected);
        } finally {
          await dispatcher.releaseAll().catch(() => undefined);
        }
        results.push(result);
        onResult?.(result);
      }
    } finally {
      await context.close().catch(() => undefined);
    }
  } finally {
    await browser.close().catch(() => undefined);
  }
  return results;
}

const exec = promisify(execFile);

const testdriverVendor = path.join(__dirname, "ui/testdriver-vendor.js");

export async function runVendorHarness({ cases, expected, vendorRoot, timeoutMs, onResult, visibleScrollbars, classicScrollbars, viewportForCase }) {
  const server = await startStaticServer({
    routes: [{ prefix: "/", dir: vendorRoot }],
    files: {
      "/resources/testharnessreport.js": {
        file: path.join(vendorRoot, "resources/testharnessreport.js"),
        append: REPORT_PROBE,
      },
      "/resources/testdriver-vendor.js": { file: testdriverVendor },
    },
  });
  try {
    return await runChromiumCases({
      cases,
      urlFor: (id) => `${server.url}/${id}`,
      expected,
      timeoutMs,
      pagePerCase: true,
      classicScrollbars,
      viewportForCase,
      visibleScrollbars,
      onResult,
    });
  } finally {
    await server.close();
  }
}

export function stageVendorPages(vendorRoot, cases) {
  // `close-watcher` and `shadow-dom` hold helper scripts the popover pages load by absolute path.
  const dirs = new Set(["resources", "common", "css", "fonts", "images", "close-watcher", "shadow-dom"]);
  for (const id of cases) dirs.add(splitCase(id).file.split("/")[0]);
  return (work) => {
    const root = path.join(work, "vendor");
    for (const dir of dirs) {
      const from = path.join(vendorRoot, dir);
      if (fs.existsSync(from)) fs.cpSync(from, path.join(root, dir), { recursive: true, dereference: true });
    }
    const resources = path.join(root, "resources");
    fs.copyFileSync(testdriverVendor, path.join(resources, "testdriver-vendor.js"));
    return { root, resources, htmlFor: (file) => path.join(root, file) };
  };
}

export function nativeBinaries({
  oxreactBin = process.env.OXREACT_BIN ?? path.join(repoRoot, process.platform === "win32" ? "target/debug/oxreact.exe" : "target/debug/oxreact"),
  runtimeBin = process.env.OXREACT_RUNTIME_BIN ?? path.join(repoRoot, process.platform === "win32" ? "target/debug/oxreact-runtime.exe" : "target/debug/oxreact-runtime"),
} = {}) {
  return { oxreactBin, runtimeBin, missing: !fs.existsSync(oxreactBin) || !fs.existsSync(runtimeBin) };
}

/**
 * Runs `cases` in the packed native runtime. `stage(work)` copies the pages
 * under `work` and returns `{ root, resources, htmlFor(file) }`; each case is
 * packed from `root` with its own probe in `resources/testharnessreport.js`.
 */
export async function runNativeCases({
  cases,
  stage,
  expected,
  oxreactBin,
  runtimeBin,
  gpuAdapter = null,
  env = null,
  timeoutMs = 30_000,
  viewportForCase,
  workPrefix = "wpt-",
  onResult = null,
}) {
  const target = path.join(repoRoot, "target");
  fs.mkdirSync(target, { recursive: true });
  const work = fs.mkdtempSync(path.join(target, workPrefix));
  try {
    const { root, resources, htmlFor } = stage(work);
    const reportPath = path.join(resources, "testharnessreport.js");
    const upstreamReport = fs.readFileSync(reportPath, "utf8");
    const results = [];
    for (const id of cases) {
      const { file, variant } = splitCase(id);
      const pack = path.join(work, "case.oxpak");
      let driver;
      let result;
      try {
        fs.writeFileSync(reportPath, upstreamReport + reportProbe(variant));
        await exec(oxreactBin, ["pack", root, "--html", htmlFor(file), "--out", pack], { timeout: timeoutMs });
        driver = await OxreactDriver.launch({
          binaryPath: runtimeBin,
          args: [pack],
          ...(viewportForCase?.(id) ?? { width: 800, height: 600 }),
          gpuAdapter,
          env: env ?? {},
          timeoutMs,
        });
        const dispatcher = new InputDispatcher(nativeBackend(driver));
        const report = await awaitHarness((expr) => driver.eval(expr), dispatcher, timeoutMs);
        result = collectResult(id, report, expected);
      } catch (error) {
        result = errorResult(id, error, expected);
      } finally {
        await driver?.close();
      }
      results.push(result);
      onResult?.(result);
    }
    return results;
  } finally {
    fs.rmSync(work, { force: true, recursive: true });
  }
}
