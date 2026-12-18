// SPDX-License-Identifier: MIT
// Unit, negative, and runner integration tests for scripts/aot/traces.mjs
// and tests/aot/traces/src/*.mjs.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { PNG } from "pngjs";

import {
  evaluateA11yExpectations,
  normalizeA11yTree,
} from "./src/a11y.mjs";
import {
  compareEngineRuns,
  evaluateFixtureRun,
} from "./src/assertions.mjs";
import {
  FIXTURE_IDS,
  FIXTURE_SPECS,
  expectedVirtualRow,
} from "./src/fixtures.mjs";
import {
  probeCompactDescriptor,
  runCompactTrace,
} from "./src/runners.mjs";
import {
  validateAcceptanceReport,
  validateCompactDescriptor,
  validateCompactTraceOutput,
  validateTraceStep,
  validateTraceSteps,
} from "./src/schema.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "../../..");
const CLI_PATH = path.join(REPO_ROOT, "scripts/aot/traces.mjs");

function makeSolidPng(width, height, rgba) {
  const png = new PNG({ width, height });
  for (let i = 0; i < png.data.length; i += 4) {
    png.data[i] = rgba[0];
    png.data[i + 1] = rgba[1];
    png.data[i + 2] = rgba[2];
    png.data[i + 3] = rgba[3];
  }
  return PNG.sync.write(png);
}

function makeFakeExecutable(dir, name, scriptBody) {
  const filePath = path.join(dir, name);
  fs.writeFileSync(filePath, `#!/usr/bin/env node\n${scriptBody}\n`, { mode: 0o755 });
  fs.chmodSync(filePath, 0o755);
  return filePath;
}

function buildValidSyntheticRun(fixtureId, { screenshotDir = null, engine = "quickjs-ng" } = {}) {
  const spec = FIXTURE_SPECS[fixtureId];
  const steps = spec.buildSteps({ screenshotDir, skipPixels: !screenshotDir });
  const screenshots = {};

  const makeVirtualSnapshot = ({
    scrollTop,
    minIndex,
    mountedRows,
    scrollerHeight = 480,
    scrollerWidth = 700,
    viewport = { width: 800, height: 600 },
    unmounted = false,
  }) => {
    if (unmounted) {
      return {
        rootChildCount: 0,
        scrollerPresent: false,
        rowCountText: null,
        renderedDomCountText: null,
        firstVisibleRowText: null,
        scrollTop: null,
        mountedRows: 0,
        minIndex: -1,
        maxIndex: -1,
        indices: [],
        sampleRows: [],
        hitRowIndex: null,
        activeTag: "body",
        viewport,
        scrollerRect: null,
      };
    }
    const indices = Array.from({ length: mountedRows }, (_, i) => minIndex + i);
    const maxIndex = minIndex + mountedRows - 1;
    const toRow = (idx) => {
      const exp = expectedVirtualRow(idx);
      return {
        index: idx,
        time: exp.time,
        level: exp.level,
        service: exp.service,
        label: exp.label,
        transform: `translateY(${exp.expectedTranslateY}px)`,
        rect: { x: 50, y: 80, width: scrollerWidth, height: 40 },
      };
    };
    const sampleIndices = indices.length <= 6 ? indices : [...indices.slice(0, 3), ...indices.slice(-2)];
    return {
      rootChildCount: 1,
      scrollerPresent: true,
      rowCountText: "10,000 rows",
      renderedDomCountText: `${mountedRows} mounted`,
      firstVisibleRowText: `line #${minIndex + 1}`,
      scrollTop,
      mountedRows,
      minIndex,
      maxIndex,
      indices,
      sampleRows: sampleIndices.map(toRow),
      hitRowIndex: minIndex + Math.floor(mountedRows / 2),
      activeTag: "body",
      viewport,
      scrollerRect: { x: 50, y: 60, width: scrollerWidth, height: scrollerHeight },
    };
  };

  const formatA11y = (nodes) => {
    if (engine === "chromium") {
      return {
        version: "HeadlessChrome/159.0",
        frames: [
          {
            id: "main",
            nodes: nodes.map((n) => ({
              ignored: false,
              role: { value: n.role === "Label" ? "StaticText" : n.role.toLowerCase() },
              name: { value: n.role === "Label" ? (n.value ?? n.name) : n.name },
              properties: n.focused ? [{ name: "focused", value: { value: true } }] : [],
            })),
          },
        ],
      };
    }
    if (engine === "v8") {
      let focusId = null;
      const mapped = nodes.map((n, idx) => {
        const id = idx + 1;
        if (n.focused) focusId = id;
        return { id, role: n.role, name: n.name, value: n.value ?? null, children: [] };
      });
      return { focus: focusId, nodes: mapped };
    }
    return nodes;
  };

  const results = steps.map((meta) => {
    const key = Object.keys(meta.step)[0];
    if (key === "screenshot") {
      if (screenshotDir && meta.screenshotName) {
        fs.mkdirSync(path.dirname(meta.step.screenshot), { recursive: true });
        fs.writeFileSync(meta.step.screenshot, makeSolidPng(32, 32, [248, 250, 252, 255]));
        screenshots[meta.screenshotName] = meta.step.screenshot;
      }
      return null;
    }
    if (key !== "eval" && key !== "a11y") return null;

    const result = (() => {

    if (fixtureId === "counter") {
      const baseRects = {
        card: { x: 220, y: 120, width: 360, height: 340 },
        count: { x: 244, y: 170, width: 312, height: 94 },
        dec: { x: 244, y: 280, width: 97, height: 40 },
        inc: { x: 351, y: 280, width: 97, height: 40 },
        reset: { x: 458, y: 280, width: 98, height: 40 },
        history: { x: 244, y: 400, width: 312, height: 24 },
      };
      if (meta.id === "initial-state") {
        return {
          count: "0", incText: "+1", decText: "-1", historyTitle: "History (0)",
          history: [], step1Pressed: "true", step5Pressed: "false", step10Pressed: "false",
          activeTestId: null, activeText: "", hitIncTestId: "inc",
          viewport: { width: 800, height: 600 },
          rects: { ...baseRects, history: { x: 244, y: 400, width: 312, height: 0 } },
        };
      }
      if (meta.id === "initial-a11y") {
        return [
          { role: "Heading", name: "Counter", focused: false, value: "" },
          { role: "Button", name: "+1", focused: false, value: "" },
          { role: "Button", name: "-1", focused: false, value: "" },
          { role: "Button", name: "Reset", focused: false, value: "" },
          { role: "Group", name: "Step size", focused: false, value: "" },
          { role: "Button", name: "1", focused: false, value: "" },
          { role: "Button", name: "5", focused: false, value: "" },
          { role: "Button", name: "10", focused: false, value: "" },
        ];
      }
      if (meta.id === "after-rapid-clicks-state") {
        return {
          count: "2", incText: "+1", decText: "-1", historyTitle: "History (2)",
          history: ["+1 → 1", "+1 → 2"], step1Pressed: "true", step5Pressed: "false", step10Pressed: "false",
          activeTestId: "inc", activeText: "+1", hitIncTestId: "inc",
          viewport: { width: 800, height: 600 }, rects: baseRects,
        };
      }
      if (meta.id === "after-rapid-clicks-a11y") {
        return [
          { role: "Button", name: "+1", focused: true, value: "" },
          { role: "Label", name: "", focused: false, value: "+1 → 2" },
        ];
      }
      if (meta.id === "after-dec-state") {
        return {
          count: "2", incText: "+1", decText: "-1", historyTitle: "History (4)",
          history: ["+1 → 1", "+1 → 2", "+1 → 3", "-1 → 2"],
          step1Pressed: "true", step5Pressed: "false", step10Pressed: "false",
          activeTestId: "dec", activeText: "-1", hitIncTestId: "inc",
          viewport: { width: 800, height: 600 }, rects: baseRects,
        };
      }
      if (meta.id === "after-ops-state") {
        return {
          count: "12", incText: "+5", decText: "-5", historyTitle: "History (6)",
          history: ["+1 → 1", "+1 → 2", "+1 → 3", "-1 → 2", "+5 → 7", "+5 → 12"],
          step1Pressed: "false", step5Pressed: "true", step10Pressed: "false",
          activeTestId: "inc", activeText: "+5", hitIncTestId: "inc",
          viewport: { width: 800, height: 600 }, rects: baseRects,
        };
      }
      if (meta.id === "after-ops-a11y") {
        return [
          { role: "Button", name: "+5", focused: true, value: "" },
          { role: "Button", name: "5", focused: false, value: "" },
          { role: "Label", name: "", focused: false, value: "+5 → 12" },
        ];
      }
      if (meta.id === "after-reset-state") {
        return {
          count: "0", incText: "+5", decText: "-5", historyTitle: "History (0)",
          history: [], step1Pressed: "false", step5Pressed: "true", step10Pressed: "false",
          activeTestId: "reset", activeText: "Reset", hitIncTestId: "inc",
          viewport: { width: 800, height: 600 },
          rects: { ...baseRects, history: { x: 244, y: 400, width: 312, height: 0 } },
        };
      }
      if (meta.id === "after-reset-a11y") {
        return [{ role: "Button", name: "Reset", focused: true, value: "" }];
      }
    }

    if (fixtureId === "conditional-counter") {
      const base = {
        rootChildCount: 1, appMountedAttr: "true", appUnmountedAttr: null,
        count: "0", belowThresholdPresent: true, thresholdBannerPresent: false, thresholdText: null,
        detailsPanelPresent: false, detailsCopy: null, detailsConfirmedPresent: false,
        toggleExpanded: "false", growPressed: "false", geometryReadout: "unmeasured",
        lifecycleCountText: "Lifecycle (0)", lifecycle: [],
        activeTestId: null, activeText: "", hitIncTestId: "inc",
        viewport: { width: 800, height: 600 },
        rects: {
          card: { x: 170, y: 12, width: 460, height: 340 },
          inc: { x: 184, y: 110, width: 138, height: 32 },
          thresholdBanner: null,
          detailsPanel: null,
          measuredBox: { x: 184, y: 220, width: 432, height: 40 },
        },
      };
      if (meta.id === "initial-state") return base;
      if (meta.id === "initial-a11y") {
        return [
          { role: "Heading", name: "Conditional Counter", focused: false, value: "" },
          { role: "Button", name: "Increment (+1)", focused: false, value: "" },
          { role: "Button", name: "Batch +2", focused: false, value: "" },
          { role: "Button", name: "Toggle details", focused: false, value: "" },
          { role: "Button", name: "Grow and measure", focused: false, value: "" },
          { role: "Button", name: "Reset counter", focused: false, value: "" },
          { role: "Button", name: "Unmount app", focused: false, value: "" },
          { role: "Label", name: "", focused: false, value: "Below threshold (need 2)" },
        ];
      }
      if (meta.id === "after-rapid-inc-state") {
        return {
          ...base,
          count: "2", belowThresholdPresent: false, thresholdBannerPresent: true,
          thresholdText: "Threshold reached: 2", lifecycle: ["threshold:mount"],
          lifecycleCountText: "Lifecycle (1)", activeTestId: "inc", activeText: "Increment (+1)",
          rects: { ...base.rects, thresholdBanner: { x: 184, y: 150, width: 432, height: 32 } },
        };
      }
      if (meta.id === "after-rapid-inc-a11y") {
        return [
          { role: "Button", name: "Increment (+1)", focused: true, value: "" },
          { role: "Status", name: "Threshold reached: 2", focused: false, value: "" },
        ];
      }
      if (meta.id === "after-branch-and-measure-state") {
        return {
          ...base,
          count: "4", belowThresholdPresent: false, thresholdBannerPresent: true,
          thresholdText: "Threshold reached: 4", detailsPanelPresent: true,
          detailsCopy: "Details active for count 4", detailsConfirmedPresent: true,
          toggleExpanded: "true", growPressed: "true",
          geometryReadout: "40 -> 120 (+80px, w=432)",
          lifecycle: ["threshold:mount", "details:mount"],
          lifecycleCountText: "Lifecycle (2)",
          activeTestId: "grow-and-measure", activeText: "Grow and measure",
          rects: {
            ...base.rects,
            thresholdBanner: { x: 184, y: 150, width: 432, height: 32 },
            detailsPanel: { x: 184, y: 230, width: 432, height: 74 },
            measuredBox: { x: 184, y: 312, width: 432, height: 120 },
          },
        };
      }
      if (meta.id === "after-branch-and-measure-a11y") {
        return [
          { role: "Button", name: "Grow and measure", focused: true, value: "" },
          { role: "Button", name: "Confirm details", focused: false, value: "" },
          { role: "Status", name: "Threshold reached: 4", focused: false, value: "" },
          { role: "Label", name: "", focused: false, value: "Confirmed" },
        ];
      }
      if (meta.id === "after-reset-state") {
        return {
          ...base,
          count: "0",
          lifecycle: ["threshold:mount", "details:mount", "details:unmount", "threshold:unmount"],
          lifecycleCountText: "Lifecycle (4)",
          activeTestId: "reset", activeText: "Reset counter",
        };
      }
      if (meta.id === "after-reset-a11y") {
        return [
          { role: "Button", name: "Reset counter", focused: true, value: "" },
          { role: "Label", name: "", focused: false, value: "Below threshold (need 2)" },
        ];
      }
      if (meta.id === "after-unmount-state") {
        return {
          ...base,
          rootChildCount: 0, appMountedAttr: "false", appUnmountedAttr: "true",
          count: null, belowThresholdPresent: false, thresholdBannerPresent: false,
          toggleExpanded: null, growPressed: null, geometryReadout: null,
          lifecycleCountText: null, lifecycle: [], hitIncTestId: null,
          rects: { card: null, inc: null, thresholdBanner: null, detailsPanel: null, measuredBox: null },
        };
      }
      if (meta.id === "after-unmount-a11y") {
        return [{ role: "Window", name: "Oxreact Conditional Counter", focused: true, value: "" }];
      }
    }

    if (fixtureId === "virtual-list") {
      if (meta.id === "top-state") return makeVirtualSnapshot({ scrollTop: 0, minIndex: 0, mountedRows: 18 });
      if (meta.id === "top-a11y") {
        return [
          { role: "Heading", name: "System Logs", focused: false, value: "" },
          { role: "Label", name: "", focused: false, value: "10,000" },
          { role: "Label", name: "", focused: false, value: "rows" },
          { role: "Label", name: "", focused: false, value: "14:22:00" },
        ];
      }
      if (meta.id === "scrolled-state") return makeVirtualSnapshot({ scrollTop: 1920, minIndex: 42, mountedRows: 24 });
      if (meta.id === "jump-near-end") return 398000;
      if (meta.id === "near-end-state") return makeVirtualSnapshot({ scrollTop: 398000, minIndex: 9944, mountedRows: 24 });
      if (meta.id === "container-resize-shrink") return 240;
      if (meta.id === "container-resized-state") {
        return makeVirtualSnapshot({ scrollTop: 398000, minIndex: 9944, mountedRows: 18, scrollerHeight: 240 });
      }
      if (meta.id === "container-resize-restore") return 480;
      if (meta.id === "viewport-resized-state") {
        return makeVirtualSnapshot({
          scrollTop: 398000, minIndex: 9944, mountedRows: 24,
          scrollerHeight: 480, scrollerWidth: 600, viewport: { width: 640, height: 580 },
        });
      }
      if (meta.id === "jump-return-top") return 0;
      if (meta.id === "return-top-state") return makeVirtualSnapshot({ scrollTop: 0, minIndex: 0, mountedRows: 18 });
      if (meta.id === "return-top-a11y") {
        return [
          { role: "Heading", name: "System Logs", focused: false, value: "" },
          { role: "Label", name: "", focused: false, value: "14:22:00" },
        ];
      }
      if (meta.id === "unmount-dom") return 0;
      if (meta.id === "unmounted-state") return makeVirtualSnapshot({ unmounted: true });
      if (meta.id === "unmounted-a11y") {
        return [{ role: "Window", name: "System Logs", focused: true, value: "" }];
      }
    }
    return null;
    })();
    return key === "a11y" ? formatA11y(result ?? []) : result;
  });

  return {
    steps,
    run: {
      engine,
      capabilities: { liveViewportResize: true },
      stepCount: steps.length,
      results,
      screenshots,
      error: null,
      shutdown: true,
    },
  };
}

// ---------------------------------------------------------------------------
// 1. Schema validation (positive + negatives)
// ---------------------------------------------------------------------------

test("all canonical fixture traces conform strictly to desktop/trace.rs step schema", () => {
  for (const fixtureId of FIXTURE_IDS) {
    const annotated = FIXTURE_SPECS[fixtureId].buildSteps({
      screenshotDir: "/tmp/example-shots",
      skipPixels: false,
    });
    const raw = annotated.map((s) => s.step);
    const res = validateTraceSteps(raw);
    assert.equal(res.valid, true, `${fixtureId} trace invalid: ${res.errors.join("; ")}`);
  }
});

test("trace step validator rejects malformed, multi-key, ambiguous, and out-of-range steps", () => {
  const invalidSteps = [
    null,
    "click",
    {},
    { click: "button", wait: 10 },
    { unknown: true },
    { eval: "   " },
    { click: "" },
    { click: [1] },
    { click: [1, Number.NaN] },
    { wheel: [0, 0, 0] },
    { resize: [0, 600] },
    { resize: [800.5, 600] },
    { resize: [20000, 600] },
    { wait: -1 },
    { wait: 1.5 },
    { screenshot: "" },
    { a11y: false },
  ];
  for (const bad of invalidSteps) {
    assert.equal(
      validateTraceStep(bad).valid,
      false,
      `expected step to be rejected: ${JSON.stringify(bad)}`,
    );
  }
  assert.equal(validateTraceSteps([]).valid, false);
  assert.equal(validateTraceSteps("not-an-array").valid, false);
});

test("compact descriptor and output validators reject V8 spoofing, unclean shutdown, and shifted results", () => {
  const validDesc = {
    schema: 1,
    engine: "quickjs-ng",
    arch: "x86_64",
    os: "linux",
    runtime: "compact",
    parser: true,
  };
  assert.equal(validateCompactDescriptor(validDesc).valid, true);
  assert.equal(validateCompactDescriptor({ ...validDesc, engine: "v8" }).valid, false);
  assert.equal(validateCompactDescriptor({ ...validDesc, engine: "V8-13.0" }).valid, false);
  assert.equal(validateCompactDescriptor({ ...validDesc, schema: 0 }).valid, false);
  assert.equal(validateCompactDescriptor({ ...validDesc, runtime: "v8" }).valid, false);

  const steps = [{ eval: "1+1" }, { click: "button" }, { a11y: true }];
  const goodOut = {
    engine: "quickjs-ng",
    descriptor: validDesc,
    bytecodeManifest: false,
    results: [2, null, [{ role: "Button", name: "+1", focused: true }]],
    shutdown: true,
  };
  assert.equal(validateCompactTraceOutput(goodOut, steps, { expectedMode: "source" }).valid, true);

  // Negatives:
  assert.equal(validateCompactTraceOutput({ ...goodOut, engine: "v8" }, steps).valid, false);
  assert.equal(validateCompactTraceOutput({ ...goodOut, shutdown: false }, steps).valid, false);
  assert.equal(validateCompactTraceOutput({ ...goodOut, results: [2, null] }, steps).valid, false);
  assert.equal(
    validateCompactTraceOutput({ ...goodOut, results: [2, "unexpected-non-null", []] }, steps).valid,
    false,
  );
  assert.equal(
    validateCompactTraceOutput(goodOut, steps, { expectedMode: "bytecode" }).valid,
    false,
  );
  assert.equal(
    validateCompactTraceOutput(
      { ...goodOut, bytecodeManifest: true },
      steps,
      { expectedMode: "source" },
    ).valid,
    false,
  );
});

// ---------------------------------------------------------------------------
// 2. Accessibility normalization (positive + negatives)
// ---------------------------------------------------------------------------

test("accessibility normalizer aligns Chromium CDP, V8 a11y.dump, and compact AccessKit", () => {
  const chromium = normalizeA11yTree("chromium", {
    frames: [
      {
        nodes: [
          { ignored: false, role: { value: "heading" }, name: { value: "Counter" }, properties: [] },
          {
            ignored: false,
            role: { value: "button" },
            name: { value: "+1" },
            properties: [{ name: "focused", value: { value: true } }],
          },
          { ignored: false, role: { value: "StaticText" }, name: { value: "+1 → 2" }, properties: [] },
          { ignored: true, role: { value: "button" }, name: { value: "Hidden" }, properties: [] },
        ],
      },
    ],
  });
  const v8 = normalizeA11yTree("v8", {
    focus: 2,
    nodes: [
      { id: 1, role: "Heading", name: "Counter", value: null, children: [] },
      { id: 2, role: "Button", name: "+1", value: null, children: [] },
      { id: 3, role: "Label", name: null, value: "+1 → 2", children: [] },
      { id: 4, role: "TextRun", name: null, value: "+1 → 2", children: [] },
    ],
  });
  const compact = normalizeA11yTree("compact", [
    { role: "Heading", name: "Counter", focused: false, value: null },
    { role: "Button", name: "+1", focused: true, value: null },
    { role: "Label", name: "", focused: false, value: "+1 → 2" },
    { role: "TextRun", name: "", focused: false, value: "+1 → 2" },
  ]);

  const expectations = [
    { role: "heading", name: "Counter" },
    { role: "button", name: "+1", focused: true },
    { role: "StaticText", name: "+1 → 2" },
    { role: "button", name: "Hidden", count: 0 },
  ];
  for (const [label, nodes] of [["chromium", chromium], ["v8", v8], ["compact", compact]]) {
    const res = evaluateA11yExpectations(nodes, expectations, label);
    assert.equal(res.pass, true, `${label} failed: ${JSON.stringify(res.checks.filter((c) => !c.pass))}`);
  }

  // Negative: wrong focus must fail.
  const wrongFocus = evaluateA11yExpectations(
    compact,
    [{ role: "button", name: "+1", focused: false }],
    "negative-focus",
  );
  assert.equal(wrongFocus.pass, false);
});

// ---------------------------------------------------------------------------
// 3. Fixture invariant assertions (positive + comprehensive negatives)
// ---------------------------------------------------------------------------

test("synthetic valid runs pass all invariants for all three fixtures", () => {
  for (const fixtureId of FIXTURE_IDS) {
    const { steps, run } = buildValidSyntheticRun(fixtureId);
    const res = evaluateFixtureRun(fixtureId, steps, run);
    assert.equal(
      res.pass,
      true,
      `${fixtureId} synthetic run failed: ${JSON.stringify(res.firstFailure)}`,
    );
  }
});

test("negative counter mutations catch stale rapid clicks, focus loss, and unclean shutdown", () => {
  // Stale closure rapid click (1 instead of 2)
  const { steps, run } = buildValidSyntheticRun("counter");
  const rapidIdx = steps.findIndex((s) => s.id === "after-rapid-clicks-state");
  run.results[rapidIdx] = { ...run.results[rapidIdx], count: "1" };
  let evalRes = evaluateFixtureRun("counter", steps, run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "counter.rapidClicks.count");

  // Unclean shutdown
  const clean = buildValidSyntheticRun("counter");
  clean.run.shutdown = false;
  evalRes = evaluateFixtureRun("counter", clean.steps, clean.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "shutdown.clean");

  // Misaligned command result
  const shifted = buildValidSyntheticRun("counter");
  const clickIdx = shifted.steps.findIndex((s) => s.id === "rapid-inc-1");
  shifted.run.results[clickIdx] = "not-null";
  evalRes = evaluateFixtureRun("counter", shifted.steps, shifted.run);
  assert.equal(evalRes.pass, false);
  assert.match(evalRes.firstFailure.name, /commandNull/);
});

test("negative conditional-counter mutations catch missing branch, stale geometry read, and skipped unmount cleanup", () => {
  // Missing conditional child branch at count 2
  const branchBug = buildValidSyntheticRun("conditional-counter");
  const rapidIdx = branchBug.steps.findIndex((s) => s.id === "after-rapid-inc-state");
  branchBug.run.results[rapidIdx] = {
    ...branchBug.run.results[rapidIdx],
    thresholdBannerPresent: false,
    belowThresholdPresent: true,
  };
  let evalRes = evaluateFixtureRun("conditional-counter", branchBug.steps, branchBug.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "conditional.rapidInc.thresholdMounted");

  // Stale synchronous geometry read after DOM write
  const geomBug = buildValidSyntheticRun("conditional-counter");
  const activeIdx = geomBug.steps.findIndex((s) => s.id === "after-branch-and-measure-state");
  geomBug.run.results[activeIdx] = {
    ...geomBug.run.results[activeIdx],
    geometryReadout: "40 -> 40 (+0px, w=432)",
  };
  evalRes = evaluateFixtureRun("conditional-counter", geomBug.steps, geomBug.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "conditional.active.syncGeometryReadAfterWrite");

  // Missing unmount cleanup effect
  const unmountBug = buildValidSyntheticRun("conditional-counter");
  const unmountIdx = unmountBug.steps.findIndex((s) => s.id === "after-unmount-state");
  unmountBug.run.results[unmountIdx] = {
    ...unmountBug.run.results[unmountIdx],
    appUnmountedAttr: null,
  };
  evalRes = evaluateFixtureRun("conditional-counter", unmountBug.steps, unmountBug.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "conditional.unmount.cleanupEffectRan");
});

test("negative virtual-list mutations catch broken virtualization, overlapping rows, bad order, bad resize, and leaked rows on unmount", () => {
  // Non-virtualized snapshot (e.g. 100 rows mounted)
  const bloat = buildValidSyntheticRun("virtual-list");
  const topIdx = bloat.steps.findIndex((s) => s.id === "top-state");
  bloat.run.results[topIdx] = { ...bloat.run.results[topIdx], mountedRows: 120 };
  let evalRes = evaluateFixtureRun("virtual-list", bloat.steps, bloat.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "vlist.top.virtualizedCount");

  // Out-of-order row indices
  const orderBug = buildValidSyntheticRun("virtual-list");
  orderBug.run.results[topIdx] = {
    ...orderBug.run.results[topIdx],
    indices: [0, 2, 1, ...orderBug.run.results[topIdx].indices.slice(3)],
  };
  evalRes = evaluateFixtureRun("virtual-list", orderBug.steps, orderBug.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "vlist.top.contiguousOrder");

  // Wheel scroll failed to replace all initial rows
  const overlap = buildValidSyntheticRun("virtual-list");
  const scrolledIdx = overlap.steps.findIndex((s) => s.id === "scrolled-state");
  overlap.run.results[scrolledIdx] = {
    ...overlap.run.results[scrolledIdx],
    minIndex: 10,
    firstVisibleRowText: "line #11",
    indices: Array.from({ length: 24 }, (_, i) => 10 + i),
    hitRowIndex: 20,
    sampleRows: [10, 11, 12, 32, 33].map((idx) => {
      const exp = expectedVirtualRow(idx);
      return {
        index: idx, time: exp.time, level: exp.level, service: exp.service, label: exp.label,
        transform: `translateY(${exp.expectedTranslateY}px)`,
        rect: { x: 50, y: 80, width: 700, height: 40 },
      };
    }),
  };
  evalRes = evaluateFixtureRun("virtual-list", overlap.steps, overlap.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "vlist.scrolled.replacedAllInitialRows");

  // Container resize failed to reduce mounted rows
  const resizeBug = buildValidSyntheticRun("virtual-list");
  const resizedIdx = resizeBug.steps.findIndex((s) => s.id === "container-resized-state");
  resizeBug.run.results[resizedIdx] = {
    ...resizeBug.run.results[resizedIdx],
    mountedRows: 24,
    renderedDomCountText: "24 mounted",
    indices: Array.from({ length: 24 }, (_, i) => 9944 + i),
  };
  evalRes = evaluateFixtureRun("virtual-list", resizeBug.steps, resizeBug.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "vlist.containerResized.fewerRowsMounted");

  // Unmount leaked live rows
  const leak = buildValidSyntheticRun("virtual-list");
  const unmountIdx = leak.steps.findIndex((s) => s.id === "unmounted-state");
  leak.run.results[unmountIdx] = { ...leak.run.results[unmountIdx], mountedRows: 3 };
  evalRes = evaluateFixtureRun("virtual-list", leak.steps, leak.run);
  assert.equal(evalRes.pass, false);
  assert.equal(evalRes.firstFailure.name, "vlist.unmounted.zeroLiveNodes");
});

// ---------------------------------------------------------------------------
// 4. Cross-engine comparator tests (state, geometry, focus, pixel diff PNG)
// ---------------------------------------------------------------------------

test("cross-engine comparator passes identical runs and pinpoints state, geometry, focus, and pixel divergences", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-traces-cmp-"));
  try {
    const refDir = path.join(tmp, "ref");
    const candDir = path.join(tmp, "cand");
    const diffDir = path.join(tmp, "diff");

    const ref = buildValidSyntheticRun("counter", { screenshotDir: refDir, engine: "chromium" });
    const cand = buildValidSyntheticRun("counter", { screenshotDir: candDir, engine: "quickjs-ng" });

    // 1. Exact match passes
    let cmp = compareEngineRuns("counter", ref.steps, ref.run, cand.run, { diffDir });
    assert.equal(cmp.pass, true);
    assert.equal(cmp.firstDivergence, null);

    // 2. State divergence detected with exact field path
    const stateMut = structuredClone(cand.run);
    const opsIdx = ref.steps.findIndex((s) => s.id === "after-ops-state");
    stateMut.results[opsIdx].count = "999";
    cmp = compareEngineRuns("counter", ref.steps, ref.run, stateMut, { diffDir });
    assert.equal(cmp.pass, false);
    assert.equal(cmp.firstDivergence.kind, "state");
    assert.equal(cmp.firstDivergence.checkpoint, "after-ops");
    assert.match(cmp.firstDivergence.detail, /count/);

    // 3. Geometry divergence (>2px delta) detected
    const geomMut = structuredClone(cand.run);
    const initIdx = ref.steps.findIndex((s) => s.id === "initial-state");
    geomMut.results[initIdx].rects.inc.width += 15;
    cmp = compareEngineRuns("counter", ref.steps, ref.run, geomMut, { diffDir });
    assert.equal(cmp.pass, false);
    assert.equal(cmp.firstDivergence.kind, "geometry");

    // 4. Focus/a11y divergence detected
    const focusMut = structuredClone(cand.run);
    const rapidA11yIdx = ref.steps.findIndex((s) => s.id === "after-rapid-clicks-a11y");
    focusMut.results[rapidA11yIdx] = [
      { role: "Button", name: "Reset", focused: true, value: "" },
    ];
    cmp = compareEngineRuns("counter", ref.steps, ref.run, focusMut, { diffDir });
    assert.equal(cmp.pass, false);
    assert.equal(cmp.firstDivergence.kind, "a11y-focus");

    // 5. Pixel corruption detected and diff PNG written
    const badPng = makeSolidPng(32, 32, [255, 0, 0, 255]);
    fs.writeFileSync(cand.run.screenshots["counter-initial"], badPng);
    cmp = compareEngineRuns("counter", ref.steps, ref.run, cand.run, { diffDir });
    assert.equal(cmp.pass, false);
    assert.equal(cmp.firstDivergence.kind, "pixel");
    assert.equal(fs.existsSync(path.join(diffDir, "counter-initial.diff.png")), true);

    // 6. Viewport resize comparison is gracefully skipped when either reference or candidate
    // reports capabilities.liveViewportResize === false (preventing false 800x600 vs 640x580 diff).
    const v8Vl = buildValidSyntheticRun("virtual-list", { screenshotDir: path.join(tmp, "v8vl"), engine: "v8" });
    v8Vl.run.capabilities = { liveViewportResize: false };
    const compactVl = buildValidSyntheticRun("virtual-list", { screenshotDir: path.join(tmp, "cvl"), engine: "quickjs-ng" });
    fs.writeFileSync(compactVl.run.screenshots["virtual-list-viewport-resized"], makeSolidPng(64, 48, [0, 0, 0, 255]));
    const vlCmp = compareEngineRuns("virtual-list", v8Vl.steps, v8Vl.run, compactVl.run, { diffDir });
    assert.equal(vlCmp.pass, true);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

// ---------------------------------------------------------------------------
// 5. Compact binary runner tests (positive + V8 spoofing + error negatives)
// ---------------------------------------------------------------------------

test("runCompactTrace verifies descriptor, ordered results, screenshots, and rejects spoofed or broken binaries", async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-traces-compact-"));
  try {
    const validPngBase64 = makeSolidPng(16, 16, [248, 250, 252, 255]).toString("base64");
    const fakeGood = makeFakeExecutable(
      tmp,
      "fake-compact-good",
      `
      const fs = require("node:fs");
      const args = process.argv.slice(2);
      const desc = { schema: 1, engine: "quickjs-ng", arch: "x86_64", os: "linux", runtime: "compact", parser: true };
      if (args.includes("--aot-descriptor")) {
        console.log(JSON.stringify(desc));
        process.exit(0);
      }
      const traceIdx = args.indexOf("--trace");
      const steps = JSON.parse(fs.readFileSync(args[traceIdx + 1], "utf8"));
      const results = steps.map((step) => {
        const k = Object.keys(step)[0];
        if (k === "eval") return { ok: true };
        if (k === "a11y") return [{ role: "Button", name: "+1", focused: true, value: null }];
        if (k === "screenshot") {
          fs.writeFileSync(step[k], Buffer.from(${JSON.stringify(validPngBase64)}, "base64"));
          return null;
        }
        return null;
      });
      console.log(JSON.stringify({ engine: "quickjs-ng", descriptor: desc, bytecodeManifest: false, results, shutdown: true }));
      `,
    );

    const shotFile = path.join(tmp, "shots/s1.png");
    const annotated = [
      { id: "e1", kind: "state", step: { eval: "({ ok: true })" } },
      { id: "c1", kind: "action", step: { click: "button" } },
      { id: "a1", kind: "a11y", step: { a11y: true } },
      { id: "s1", kind: "screenshot", screenshotName: "s1", step: { screenshot: shotFile } },
    ];
    const goodRes = await runCompactTrace({
      compactBin: fakeGood,
      packPath: fakeGood,
      annotatedSteps: annotated,
      traceFilePath: path.join(tmp, "trace.json"),
      compactMode: "source",
    });
    assert.equal(goodRes.error, null);
    assert.equal(goodRes.engine, "quickjs-ng");
    assert.equal(goodRes.shutdown, true);
    assert.equal(goodRes.results.length, 4);
    assert.equal(fs.existsSync(shotFile), true);

    // Negative: requesting bytecode mode on source-only pack fails!
    const modeMismatch = await runCompactTrace({
      compactBin: fakeGood,
      packPath: fakeGood,
      annotatedSteps: annotated,
      traceFilePath: path.join(tmp, "trace-mode.json"),
      compactMode: "bytecode",
    });
    assert.match(modeMismatch.error, /expected bytecode compact pack/);

    // Negative: binary reporting V8 in --aot-descriptor is rejected immediately!
    const fakeV8 = makeFakeExecutable(
      tmp,
      "fake-compact-v8",
      `console.log(JSON.stringify({ schema: 1, engine: "v8", arch: "x86_64", os: "linux", runtime: "compact" }));`,
    );
    await assert.rejects(() => probeCompactDescriptor(fakeV8), /illegally reports V8/);

    // Negative: binary returning truncated results fails validation!
    const fakeShort = makeFakeExecutable(
      tmp,
      "fake-compact-short",
      `
      const args = process.argv.slice(2);
      const desc = { schema: 1, engine: "quickjs-ng", arch: "x86_64", os: "linux", runtime: "compact" };
      if (args.includes("--aot-descriptor")) { console.log(JSON.stringify(desc)); process.exit(0); }
      console.log(JSON.stringify({ engine: "quickjs-ng", descriptor: desc, bytecodeManifest: false, results: [1], shutdown: true }));
      `,
    );
    const shortRes = await runCompactTrace({
      compactBin: fakeShort,
      packPath: fakeShort,
      annotatedSteps: annotated,
      traceFilePath: path.join(tmp, "trace-short.json"),
    });
    assert.match(shortRes.error, /ordered result length mismatch/);

    // Negative: missing binary fails closed!
    await assert.rejects(
      () => probeCompactDescriptor(path.join(tmp, "does-not-exist")),
      /Binary not found/,
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

// ---------------------------------------------------------------------------
// 6. CLI commands (`emit-trace`, `validate-report`, invalid args)
// ---------------------------------------------------------------------------

test("CLI emit-trace and validate-report work and reject invalid inputs", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-traces-cli-"));
  try {
    const outTrace = path.join(tmp, "counter.trace.json");
    const emitStdout = execFileSync(
      process.execPath,
      [CLI_PATH, "emit-trace", "--fixture", "counter", "--out", outTrace],
      { encoding: "utf8", timeout: 15_000 },
    );
    const meta = JSON.parse(emitStdout);
    assert.equal(meta.fixture, "counter");
    const steps = JSON.parse(fs.readFileSync(outTrace, "utf8"));
    assert.equal(validateTraceSteps(steps).valid, true);

    // Valid report passes validate-report
    const goodReport = path.join(tmp, "good-report.json");
    fs.writeFileSync(
      goodReport,
      JSON.stringify({
        schemaVersion: 1,
        generatedAt: new Date().toISOString(),
        viewport: { width: 800, height: 600, dpr: 1 },
        fixtures: {
          counter: {
            pass: true,
            runs: {
              chromium: { pass: true, engine: "chromium" },
              compact: { pass: true, engine: "quickjs-ng" },
            },
          },
        },
        summary: { pass: true },
      }),
    );
    execFileSync(
      process.execPath,
      [CLI_PATH, "validate-report", "--report", goodReport],
      { encoding: "utf8", timeout: 15_000 },
    );

    // Invalid report (compact claiming v8) fails validate-report with nonzero exit!
    const badReport = path.join(tmp, "bad-report.json");
    fs.writeFileSync(
      badReport,
      JSON.stringify({
        schemaVersion: 1,
        generatedAt: new Date().toISOString(),
        viewport: { width: 800, height: 600, dpr: 1 },
        fixtures: {
          counter: {
            pass: true,
            runs: { compact: { pass: true, engine: "v8" } },
          },
        },
        summary: { pass: true },
      }),
    );
    assert.equal(
      validateAcceptanceReport(JSON.parse(fs.readFileSync(badReport, "utf8"))).valid,
      false,
    );
    assert.throws(() => {
      execFileSync(
        process.execPath,
        [CLI_PATH, "validate-report", "--report", badReport],
        { encoding: "utf8", stdio: "pipe", timeout: 15_000 },
      );
    });

    // Unknown engine CLI arg exits nonzero
    assert.throws(() => {
      execFileSync(
        process.execPath,
        [CLI_PATH, "run", "--engines", "bogus"],
        { encoding: "utf8", stdio: "pipe", timeout: 15_000 },
      );
    });
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
