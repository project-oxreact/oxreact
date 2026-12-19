// SPDX-License-Identifier: MIT
// Unit, negative, and runner integration tests for scripts/aot/traces.mjs
// and tests/aot/traces/src/*.mjs.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { PNG } from "pngjs";

import { SCHEMA } from "../../../scripts/aot/release-lib.mjs";
import { parseCliArgs } from "../../../scripts/aot/traces.mjs";
import { descriptorForHost } from "../release/helpers.mjs";

import {
  detectA11yRichness,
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
import { prepareFixtureFonts, verifyFixtureFonts } from "./src/fonts.mjs";
import { observeChromiumInput } from "./src/presentation.mjs";
import { buildAccessibilityEvidence } from "./src/release-evidence.mjs";
import {
  probeCompactDescriptor,
  runCompactTrace,
} from "./src/runners.mjs";
import {
  validateAcceptanceReport,
  validateAccessibilityEvidence,
  validateCompactDescriptor,
  validateCompactTraceOutput,
  validateTraceStep,
  validateTraceSteps,
} from "./src/schema.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "../../..");
const CLI_PATH = path.join(REPO_ROOT, "scripts/aot/traces.mjs");
const RELEASE_GATE_PATH = path.join(REPO_ROOT, "scripts/aot/release-gate.mjs");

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
    if (key !== "eval" && key !== "a11y" && key !== "firstPresent") return null;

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
    if (fixtureId === "interaction-a11y") {
      const base = {
        rootChildCount: 1,
        mountedAttr: "true",
        unmountedAttr: null,
        bannerText: "Standby",
        pressPressed: "false",
        disclosureExpanded: "false",
        disclosureControls: "disclosure-region",
        disclosureDetails: null,
        disclosurePresent: false,
        agreedChecked: false,
        submitDisabled: true,
        nameValue: "",
        nameInvalid: "false",
        nameSelectionStart: 0,
        nameSelectionEnd: 0,
        imeValue: "",
        imeStatus: "committed:",
        selectedText: "",
        revisionText: "Revision 0",
        activeTestId: null,
        activeId: null,
        eventLog: [],
        viewport: { width: 800, height: 600 },
        rects: {
          card: { x: 40, y: 16, width: 720, height: 340 },
          banner: { x: 590, y: 32, width: 148, height: 32 },
          disclosure: null,
        },
      };
      if (meta.id === "initial-state") return base;
      if (meta.id === "initial-a11y") {
        return {
          focus: null,
          nodes: [
            { id: 1, role: "Heading", name: "Interaction and Accessibility Lab", level: 1 },
            { id: 2, role: "Button", name: "Pin mode", checked: "False" },
            { id: 3, role: "Button", name: "Show details", expanded: false },
            { id: 4, role: "Button", name: "Apply changes", disabled: true },
            { id: 5, role: "CheckBox", name: "Accept updates", checked: "False" },
            { id: 6, role: "TextInput", name: "Display name", description: "Enter at least 2 characters", invalid: "False" },
            { id: 7, role: "TextInput", name: "Composition field" },
            { id: 8, role: "TextInput", name: "Editable text" },
          ],
        };
      }
      if (meta.id === "after-pin-state") {
        return {
          ...base,
          pressPressed: "true",
          activeTestId: "toggle-press",
          activeId: "toggle-press",
          revisionText: "Revision 1",
          eventLog: [
            "pointerdown:toggle-press",
            "mousedown:toggle-press",
            "focus:toggle-press",
            "pointerup:toggle-press",
            "mouseup:toggle-press",
            "click:toggle-press",
            "layout-effect:1",
            "effect:1",
          ],
        };
      }
      if (meta.id === "after-pin-a11y") {
        return { focus: 2, nodes: [{ id: 2, role: "Button", name: "Pin mode", checked: "True" }] };
      }
      if (meta.id === "after-disclosure-open-state") {
        return {
          ...base,
          pressPressed: "true",
          disclosureExpanded: "true",
          disclosureDetails: "disclosure-region",
          disclosurePresent: true,
          activeTestId: "toggle-disclosure",
          activeId: "toggle-disclosure",
          rects: { ...base.rects, disclosure: { x: 56, y: 120, width: 688, height: 48 } },
        };
      }
      if (meta.id === "after-disclosure-open-a11y") {
        return {
          focus: 3,
          nodes: [
            { id: 3, role: "Button", name: "Show details", expanded: true, controls: [10], details: [10] },
            { id: 10, role: "Region", authorId: "disclosure-region", name: "Disclosure details" },
            { id: 11, role: "Button", name: "Close details" },
          ],
        };
      }
      if (meta.id === "after-escape-state") {
        return {
          ...base,
          pressPressed: "true",
          disclosureExpanded: "false",
          disclosurePresent: false,
          activeTestId: "toggle-disclosure",
          activeId: "toggle-disclosure",
          eventLog: ["focus:flip-banner", "keydown:Escape", "close:disclosure"],
        };
      }
      if (meta.id === "after-escape-a11y") {
        return { focus: 3, nodes: [{ id: 3, role: "Button", name: "Show details", expanded: false }] };
      }
      if (meta.id === "first-present-banner") {
        if (screenshotDir && meta.step.firstPresent?.screenshot) {
          fs.mkdirSync(path.dirname(meta.step.firstPresent.screenshot), { recursive: true });
          fs.writeFileSync(meta.step.firstPresent.screenshot, makeSolidPng(40, 40, [22, 163, 74, 255]));
          screenshots[meta.screenshotName] = meta.step.firstPresent.screenshot;
        }
        return {
          label: "banner-flip",
          frameIdBefore: 4,
          frameIdAfter: 5,
          frameDelta: 1,
          presentedAtMs: 42.5,
          latencyMs: 3.1,
          value: { bannerText: "Presented #1", bannerActive: true, revisionText: "Revision 4" },
        };
      }
      if (meta.id === "after-agree-state") {
        return { ...base, agreedChecked: true, submitDisabled: false, activeTestId: "agree-checkbox" };
      }
      if (meta.id === "after-agree-a11y") {
        return {
          focus: 5,
          nodes: [
            { id: 5, role: "CheckBox", name: "Accept updates", checked: "True" },
            { id: 4, role: "Button", name: "Apply changes", disabled: false },
          ],
        };
      }
      if (meta.id === "after-invalid-name-state") {
        return { ...base, nameValue: "A", nameInvalid: "true" };
      }
      if (meta.id === "after-invalid-name-a11y") {
        return {
          focus: null,
          nodes: [{ id: 6, role: "TextInput", name: "Display name", invalid: "True", description: "Enter at least 2 characters" }],
        };
      }
      if (meta.id === "after-valid-name-state") {
        return {
          ...base,
          nameValue: "Ada",
          nameInvalid: "false",
          nameSelectionStart: 2,
          nameSelectionEnd: 3,
          activeTestId: "name-input",
        };
      }
      if (meta.id === "after-valid-name-a11y") {
        return {
          focus: 6,
          nodes: [{ id: 6, role: "TextInput", name: "Display name", invalid: "False" }],
        };
      }
      if (meta.id === "during-ime-state") {
        return {
          ...base,
          imeStatus: "composing",
          eventLog: ["compositionstart:", "compositionupdate:に"],
        };
      }
      if (meta.id === "after-ime-state") {
        return {
          ...base,
          imeValue: "日本",
          imeStatus: "committed:日本",
          eventLog: ["compositionstart:", "compositionupdate:に", "compositionend:日本", "input:ime:日本"],
        };
      }
      if (meta.id === "after-selection-state") {
        return {
          ...base,
          selectedText: "beta",
          activeTestId: "rich-editor",
          eventLog: ["focus:rich-editor", "selectionchange:beta"],
        };
      }
      if (meta.id === "viewport-resized-state") {
        return { ...base, viewport: { width: 640, height: 580 } };
      }
      if (meta.id === "after-unmount-state") {
        return {
          ...base,
          rootChildCount: 0,
          mountedAttr: "false",
          unmountedAttr: "true",
          bannerText: null,
          rects: { card: null, banner: null, disclosure: null },
        };
      }
      if (meta.id === "after-unmount-a11y") {
        return { focus: 0, nodes: [{ id: 0, role: "Window", name: "Interaction and Accessibility Lab" }] };
      }
    }

    return null;
    })();
    if (key === "a11y") {
      if (result && !Array.isArray(result) && Array.isArray(result.nodes)) return result;
      return formatA11y(result ?? []);
    }
    return result;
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

test("all canonical fixture traces conform strictly to their transport step schema", () => {
  for (const fixtureId of FIXTURE_IDS) {
    const spec = FIXTURE_SPECS[fixtureId];
    const annotated = spec.buildSteps({
      screenshotDir: "/tmp/example-shots",
      skipPixels: false,
    });
    const raw = annotated.map((s) => s.step);
    const res = validateTraceSteps(raw, { allowInteractive: spec.transport === "control" });
    assert.equal(res.valid, true, `${fixtureId} trace invalid: ${res.errors.join("; ")}`);
    if (spec.transport === "control") {
      // Batch desktop/trace.rs schema must reject control-only steps like key/ime/firstPresent.
      assert.equal(validateTraceSteps(raw, { allowInteractive: false }).valid, false);
    }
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

test("synthetic valid runs pass all invariants for all four fixtures", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-traces-synth-"));
  try {
    for (const fixtureId of FIXTURE_IDS) {
      const { steps, run } = buildValidSyntheticRun(fixtureId, {
        screenshotDir: path.join(tmp, fixtureId),
        engine: fixtureId === "interaction-a11y" ? "v8" : "quickjs-ng",
      });
      const res = evaluateFixtureRun(fixtureId, steps, run);
      assert.equal(
        res.pass,
        true,
        `${fixtureId} synthetic run failed: ${JSON.stringify(res.firstFailure)}`,
      );
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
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

// ---------------------------------------------------------------------------
// 7. Interactive schema, rich a11y state/relations, IME/selection/first-present
//    negatives, and real release-gate integration tests
// ---------------------------------------------------------------------------

test("interactive step schema accepts key/type/ime/drag/firstPresent and rejects malformed values", () => {
  const validInteractive = [
    { key: "Tab" },
    { key: { key: "ArrowLeft", shift: true } },
    { type: "Ada" },
    { ime: { kind: "preedit", text: "に" } },
    { ime: { kind: "commit", text: "日本" } },
    { ime: { kind: "end", text: "" } },
    { drag: [[10, 10], [50, 50]] },
    { firstPresent: { label: "flip", eval: "1" } },
  ];
  assert.equal(validateTraceSteps(validInteractive, { allowInteractive: true }).valid, true);

  const invalidInteractive = [
    { key: "" },
    { key: { key: "Tab", shift: "yes" } },
    { type: "" },
    { ime: { kind: "bogus", text: "x" } },
    { drag: [[10, 10]] },
    { firstPresent: 123 },
    { firstPresent: { eval: "  " } },
  ];
  for (const bad of invalidInteractive) {
    assert.equal(
      validateTraceStep(bad, 0, { allowInteractive: true }).valid,
      false,
      `expected interactive step rejected: ${JSON.stringify(bad)}`,
    );
  }
});

test("rich a11y normalizer aligns state/relations across Chromium CDP & AccessKit and flags basic/unsupported payloads honestly", () => {
  const cdpTree = {
    frames: [
      {
        nodes: [
          {
            ignored: false,
            nodeId: "n1",
            role: { value: "button" },
            name: { value: "Show details" },
            properties: [
              { name: "focused", value: { value: true } },
              { name: "expanded", value: { value: true } },
              { name: "controls", value: { relatedNodes: [{ idref: "disclosure-region" }] } },
              { name: "details", value: { relatedNodes: [{ idref: "disclosure-region" }] } },
            ],
          },
          {
            ignored: false,
            nodeId: "n2",
            role: { value: "textbox" },
            name: { value: "Display name" },
            description: { value: "Enter at least 2 characters" },
            properties: [{ name: "invalid", value: { value: "true" } }],
          },
        ],
      },
    ],
  };
  const akTree = {
    focus: 1,
    nodes: [
      { id: 1, role: "Button", name: "Show details", expanded: true, controls: [9], details: [9] },
      { id: 9, role: "Region", authorId: "disclosure-region", name: "Disclosure details" },
      { id: 2, role: "TextInput", name: "Display name", description: "Enter at least 2 characters", invalid: "True" },
    ],
  };
  const basicCompact = [
    { role: "Button", name: "Show details", focused: true, value: null },
    { role: "TextInput", name: "Display name", focused: false, value: "" },
  ];

  const expectations = [
    { role: "button", name: "Show details", focused: true, expanded: true, controls: ["disclosure-region"], details: ["disclosure-region"] },
    { role: "textbox", name: "Display name", description: "Enter at least 2 characters", invalid: "true" },
  ];

  assert.equal(detectA11yRichness("chromium", cdpTree), "full");
  assert.equal(detectA11yRichness("v8", akTree), "full");
  assert.equal(detectA11yRichness("compact", basicCompact), "basic");
  assert.equal(detectA11yRichness("compact", { __unsupported: true, hostError: "unsupported" }), "unsupported");

  for (const [eng, raw] of [["chromium", cdpTree], ["v8", akTree]]) {
    const res = evaluateA11yExpectations(normalizeA11yTree(eng, raw), expectations, eng, { richness: "full" });
    assert.equal(res.pass, true, `${eng} failed: ${JSON.stringify(res.checks)}`);
    assert.equal(res.unsupportedCount, 0);
  }

  // Basic compact payload must NOT false-pass rich state/relations assertions!
  const basicRes = evaluateA11yExpectations(
    normalizeA11yTree("compact", basicCompact),
    expectations,
    "compact-basic",
    { richness: "basic" },
  );
  assert.equal(basicRes.pass, false);
  assert.equal(basicRes.unsupportedCount, 2);

  // Unsupported sentinel must report unsupported rather than passing.
  const unsupRes = evaluateA11yExpectations([], expectations, "compact-unsup", {
    richness: "unsupported",
    unsupportedReason: "unsupported compact control method a11y.dump",
  });
  assert.equal(unsupRes.pass, false);
  assert.equal(unsupRes.unsupportedCount, 2);
});

test("interaction-a11y negative regressions catch event ordering, keyboard/a11y relations, stale first-present, IME, and selection bugs", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-traces-inter-neg-"));
  try {
    // 1. Out-of-order React commit/effect events (effect before layout-effect)
    const orderBug = buildValidSyntheticRun("interaction-a11y", { screenshotDir: path.join(tmp, "b1"), engine: "v8" });
    const pinIdx = orderBug.steps.findIndex((s) => s.id === "after-pin-state");
    orderBug.run.results[pinIdx].eventLog = [
      "pointerdown:toggle-press", "mousedown:toggle-press", "pointerup:toggle-press",
      "mouseup:toggle-press", "click:toggle-press", "effect:1", "layout-effect:1",
    ];
    let evalRes = evaluateFixtureRun("interaction-a11y", orderBug.steps, orderBug.run);
    assert.equal(evalRes.pass, false);
    assert.equal(evalRes.firstFailure.name, "interaction.afterPin.eventOrder");

    // 2. Missing aria-details relation in AccessKit tree
    const relBug = buildValidSyntheticRun("interaction-a11y", { screenshotDir: path.join(tmp, "b2"), engine: "v8" });
    const openA11yIdx = relBug.steps.findIndex((s) => s.id === "after-disclosure-open-a11y");
    relBug.run.results[openA11yIdx].nodes[0].details = [];
    evalRes = evaluateFixtureRun("interaction-a11y", relBug.steps, relBug.run);
    assert.equal(evalRes.pass, false);
    assert.equal(evalRes.firstFailure.name, "interaction.disclosureOpen.a11y.button:Show details");

    // 3. Stale first-present observation (non-monotonic frameId + missing green banner pixels)
    const fpBug = buildValidSyntheticRun("interaction-a11y", { screenshotDir: path.join(tmp, "b3"), engine: "v8" });
    const fpIdx = fpBug.steps.findIndex((s) => s.id === "first-present-banner");
    fpBug.run.results[fpIdx].frameIdAfter = fpBug.run.results[fpIdx].frameIdBefore;
    fs.writeFileSync(fpBug.run.screenshots["interaction-first-present"], makeSolidPng(40, 40, [226, 232, 240, 255]));
    evalRes = evaluateFixtureRun("interaction-a11y", fpBug.steps, fpBug.run);
    assert.equal(evalRes.pass, false);
    assert.equal(evalRes.firstFailure.name, "interaction.firstPresent.frameMonotonic");
    assert.equal(evalRes.assertions.find((a) => a.name === "interaction.firstPresent.greenPixelsVisible")?.pass, false);

    // 4. Broken IME commit (dropped compositionend / wrong text)
    const imeBug = buildValidSyntheticRun("interaction-a11y", { screenshotDir: path.join(tmp, "b4"), engine: "v8" });
    const imeIdx = imeBug.steps.findIndex((s) => s.id === "after-ime-state");
    imeBug.run.results[imeIdx].imeValue = "に";
    evalRes = evaluateFixtureRun("interaction-a11y", imeBug.steps, imeBug.run);
    assert.equal(evalRes.pass, false);
    assert.equal(evalRes.firstFailure.name, "interaction.ime.committedValue");

    // 5. Broken selectionchange ordering
    const selBug = buildValidSyntheticRun("interaction-a11y", { screenshotDir: path.join(tmp, "b5"), engine: "v8" });
    const selIdx = selBug.steps.findIndex((s) => s.id === "after-selection-state");
    selBug.run.results[selIdx].eventLog = ["focus:rich-editor"];
    evalRes = evaluateFixtureRun("interaction-a11y", selBug.steps, selBug.run);
    assert.equal(evalRes.pass, false);
    assert.equal(evalRes.firstFailure.name, "interaction.selection.eventOrder");

    // 6. Compact losing live window.resize MUST still fail/report unsupported (never weakened),
    // while V8 reference defers 640x580 resize to its companion run without blocking paired runs.
    const compactNoResize = buildValidSyntheticRun("interaction-a11y", { screenshotDir: path.join(tmp, "b6"), engine: "quickjs-ng" });
    compactNoResize.run.capabilities = { liveViewportResize: false };
    evalRes = evaluateFixtureRun("interaction-a11y", compactNoResize.steps, compactNoResize.run);
    assert.equal(evalRes.pass, false);
    assert.equal(evalRes.firstFailure.name, "interaction.viewportResized.dimensions");
    assert.equal(evalRes.firstFailure.unsupported, true);

    const v8NoResize = buildValidSyntheticRun("interaction-a11y", { screenshotDir: path.join(tmp, "b7"), engine: "v8" });
    v8NoResize.run.capabilities = { liveViewportResize: false };
    evalRes = evaluateFixtureRun("interaction-a11y", v8NoResize.steps, v8NoResize.run);
    assert.equal(evalRes.pass, true);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("release-gate accessibility.json is fail-closed and integrates directly with scripts/aot/release-gate.mjs", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-traces-gate-"));
  try {
    // Build a complete synthetic all-passing 4-fixture suite for compact.
    const fixtures = {};
    for (const fixtureId of FIXTURE_IDS) {
      const { steps, run } = buildValidSyntheticRun(fixtureId, {
        screenshotDir: path.join(tmp, "shots", fixtureId),
        engine: fixtureId === "interaction-a11y" ? "v8" : "quickjs-ng",
      });
      const ev = evaluateFixtureRun(fixtureId, steps, run);
      assert.equal(ev.pass, true, `unexpected synthetic fail on ${fixtureId}: ${JSON.stringify(ev.firstFailure)}`);
      fixtures[fixtureId] = {
        pass: true,
        runs: {
          compact: {
            ...run,
            engine: "quickjs-ng",
            pass: true,
            assertions: ev.assertions,
            stageTimings: { totalRunMs: 10, p50StepMs: 1, p95StepMs: 2, maxStepMs: 3, hostStageBreakdownAvailable: false },
          },
        },
        comparisons: {
          compact_vs_chromium: {
            pass: true,
            firstDivergence: null,
            pixels: Object.keys(run.screenshots).map((name) => ({ name, pass: true, diffRatio: 0.001 })),
          },
        },
      };
    }

    const commonArgs = {
      generatedAt: new Date().toISOString(),
      variant: "C",
      environment: { platformId: "linux-x64", gitRevision: "8".repeat(40), chromium: { version: "159.0" } },
      binaries: { compact: { path: "/tmp/oxreact-compact", sha256: "a".repeat(64), bytes: 1000 } },
      viewport: { width: 800, height: 600, dpr: 1 },
      pixelTolerance: { maxChannelDelta: 8, maxDiffRatio: 0.005 },
      pixelChecks: "enabled",
      noReference: false,
      enginesRequested: ["chromium", "compact"],
    };

    const passingDoc = buildAccessibilityEvidence({ ...commonArgs, fixtures });
    assert.equal(passingDoc.ok, true);
    assert.equal(passingDoc.verdict, "pass");
    assert.equal(passingDoc.status, "passing");
    assert.equal(validateAccessibilityEvidence(passingDoc).valid, true);

    const passPath = path.join(tmp, "accessibility-pass.json");
    fs.writeFileSync(passPath, JSON.stringify(passingDoc, null, 2));
    execFileSync(process.execPath, [CLI_PATH, "validate-accessibility", "--report", passPath], {
      encoding: "utf8",
      timeout: 15_000,
    });

    // Bind the accessibility result to the same revision and compact binary
    // as the paired build and the M8 matrix. Other release gates are separate.
    const evidencePath = path.join(tmp, "evidence.json");
    const stubMatrix = path.join(tmp, "matrix.json");
    const descriptor = descriptorForHost({ os: "linux", arch: "x86_64", abi: "gnu" });
    fs.writeFileSync(evidencePath, JSON.stringify({
      schema: SCHEMA.evidence,
      platform: passingDoc.platform,
      ok: true,
      source: {
        gitRevision: passingDoc.gitRevision,
        lockfiles: Object.fromEntries(["Cargo.lock", "package-lock.json", "rust-toolchain.toml"].map(
          (name) => [name, { present: true, sha256: "c".repeat(64) }],
        )),
      },
      artifacts: {
        compact: {
          artifact: { size: 1000, sha256: passingDoc.binary.sha256 },
          expectedBuildCommand: "cargo build --profile dist -p oxreact-compact --bin oxreact-compact",
          formatMatchesHost: true,
          format: { arch: descriptor.arch },
          descriptor: { ok: true, descriptor },
        },
        reference: {
          artifact: { size: 2000, sha256: "b".repeat(64) },
          expectedBuildCommand: "cargo build --profile dist -p oxreact-host --bin oxreact-runtime",
          formatMatchesHost: true,
          versionCheck: { ok: true },
        },
      },
    }));
    fs.writeFileSync(stubMatrix, JSON.stringify({
      schemaVersion: 1,
      runtime: {
        requestedKind: "compact", variant: "C",
        verification: { valid: true, detectedEngine: "quickjs-ng", sha256: passingDoc.binary.sha256 },
      },
      trackedResults: { unchanged: true },
      gates: { milestone: "M8" },
    }));
    const gateArgs = [RELEASE_GATE_PATH, "--platforms", passingDoc.platform, "--evidence", evidencePath,
      "--matrix", stubMatrix, "--mode", "report", "--json"];

    // Real release-gate.mjs invocation must record passing accessibility evidence
    // (zero failures, explicit pass detail from accessibility-pass.json).
    const gatePassRaw = execFileSync(
      process.execPath,
      [...gateArgs, "--accessibility", passPath],
      { encoding: "utf8", timeout: 20_000 },
    );
    const gatePass = JSON.parse(gatePassRaw);
    const a11yCritPass = gatePass.criteria.find((c) => c.id === "accessibility-and-input");
    const paired = gatePass.criteria.find((c) => c.id === "paired-build-evidence");
    assert.equal(paired.status, "pass", JSON.stringify(paired.failures));
    assert.equal(a11yCritPass.status, "pass");
    assert.equal(
      a11yCritPass?.failures?.some((f) => f.includes("accessibility")),
      false,
      `unexpected accessibility failure: ${JSON.stringify(a11yCritPass?.failures)}`,
    );
    assert.ok(
      a11yCritPass?.details?.some((d) => d.includes("accessibility/input evidence passed from")),
      `expected release-gate pass detail, got ${JSON.stringify(a11yCritPass)}`,
    );

    // Now simulate unsupported a11y.dump on compact -> MUST yield verdict="blocked", ok=false,
    // and release-gate.mjs MUST record a failure on accessibility-and-input!
    const blockedFixtures = structuredClone(fixtures);
    blockedFixtures["interaction-a11y"].runs.compact.assertions =
      blockedFixtures["interaction-a11y"].runs.compact.assertions.map((a) =>
        a.name.includes(".a11y.")
          ? { ...a, pass: false, unsupported: true, detail: "host lacks a11y.dump RPC" }
          : a,
      );
    blockedFixtures["interaction-a11y"].runs.compact.unsupportedCapabilities = [
      { rpc: "a11y.dump", stepIndex: 1, stepId: "initial-a11y", hostError: "unsupported compact control method a11y.dump" },
    ];
    const blockedDoc = buildAccessibilityEvidence({ ...commonArgs, fixtures: blockedFixtures });
    assert.equal(blockedDoc.ok, false);
    assert.equal(blockedDoc.verdict, "blocked");
    assert.equal(blockedDoc.categories.stateAndRelations.status, "blocked");
    assert.equal(validateAccessibilityEvidence(blockedDoc).valid, true);

    const blockedPath = path.join(tmp, "accessibility-blocked.json");
    fs.writeFileSync(blockedPath, JSON.stringify(blockedDoc, null, 2));
    const gateBlockedRaw = execFileSync(
      process.execPath,
      [...gateArgs, "--accessibility", blockedPath],
      { encoding: "utf8", timeout: 20_000 },
    );
    const gateBlocked = JSON.parse(gateBlockedRaw);
    const a11yCritBlocked = gateBlocked.criteria.find((c) => c.id === "accessibility-and-input");
    assert.equal(a11yCritBlocked?.status, "fail");
    assert.ok(
      a11yCritBlocked?.failures?.some((f) => f.includes("did not pass")),
      `expected release-gate rejection, got ${JSON.stringify(a11yCritBlocked)}`,
    );

    // Tampered accessibility.json claiming ok=true while a category is blocked must fail validator!
    const tampered = { ...blockedDoc, ok: true, verdict: "pass", status: "passing" };
    assert.equal(validateAccessibilityEvidence(tampered).valid, false);
    const tamperedPath = path.join(tmp, "accessibility-tampered.json");
    fs.writeFileSync(tamperedPath, JSON.stringify(tampered, null, 2));
    assert.throws(() => {
      execFileSync(process.execPath, [CLI_PATH, "validate-accessibility", "--report", tamperedPath], {
        encoding: "utf8",
        stdio: "pipe",
        timeout: 15_000,
      });
    });
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("trace CLI rejects ambiguous viewport dimensions and device scale", () => {
  for (const [key, value] of [["width", "0"], ["height", "2.5"], ["dpr", "-1"], ["dpr", "Infinity"]]) {
    assert.throws(() => parseCliArgs(["run", `--${key}`, value]), new RegExp(`--${key}`));
  }
  const opts = parseCliArgs(["run"]);
  assert.deepEqual([opts.width, opts.height, opts.dpr], [800, 600, 1]);
});

test("upstream builds retain their own CSS and only test fixtures package the pinned fonts", (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-trace-fonts-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const html = "<html><head></head><body>App</body></html>";
  fs.writeFileSync(path.join(dir, "index.html"), html);
  for (const id of ["counter", "virtual-list"]) {
    const fonts = prepareFixtureFonts(FIXTURE_SPECS[id], dir);
    assert.deepEqual(fonts, { policy: "app", assets: [] });
    assert.deepEqual(fs.readdirSync(dir), ["index.html"]);
    assert.equal(fs.readFileSync(path.join(dir, "index.html"), "utf8"), html);
  }

  const assets = path.join(dir, "assets");
  fs.mkdirSync(assets);
  const source = path.join(REPO_ROOT, "tests/reftests/cases/r1/_assets/fonts");
  for (const style of ["Regular", "Bold"]) {
    fs.copyFileSync(path.join(source, `LiberationSans-${style}.woff2`), path.join(assets, `${style}.woff2`));
  }
  const spec = FIXTURE_SPECS["conditional-counter"];
  const fonts = prepareFixtureFonts(spec, dir);
  assert.deepEqual(fs.readFileSync(path.join(dir, fonts.license)), fs.readFileSync(path.join(source, "OFL-Liberation.txt")));
  const pack = { fontAssets: fs.readdirSync(assets).map((file) => `/assets/${file}`) };
  const rendered = {
    ".title": [{ isCustomFont: true, postScriptName: "LiberationSans-Bold", glyphCount: 3 }],
    ".lifecycle-title": [{ isCustomFont: true, postScriptName: "LiberationSans", glyphCount: 1 }],
  };
  verifyFixtureFonts(fonts, pack, rendered);
  assert.throws(() => verifyFixtureFonts(fonts, { fontAssets: [] }, rendered), /Missing fixture asset/);
  rendered[".title"][0].isCustomFont = false;
  assert.throws(() => verifyFixtureFonts(fonts, pack, rendered), /did not render/);
  fs.writeFileSync(path.join(assets, "Regular.woff2"), "corrupt");
  assert.throws(() => prepareFixtureFonts(spec, dir), /Missing or changed/);
});

test("first presentation keeps an incorrect first image even when the next frame is green", async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-trace-frame-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const screenshot = path.join(dir, "first.png");
  const cdp = new EventEmitter();
  const stale = makeSolidPng(40, 40, [226, 232, 240, 255]);
  const green = makeSolidPng(40, 40, [22, 163, 74, 255]);
  const emit = (timestamp, png) => cdp.emit("Page.screencastFrame", {
    metadata: { timestamp }, data: png.toString("base64"), sessionId: 1,
  });
  const commands = [];
  cdp.send = async (method, params) => {
    commands.push([method, params]);
    if (method === "Browser.getWindowForTarget") return { windowId: 7 };
    if (method === "Page.startScreencast") emit(1, green);
  };
  const page = {
    viewportSize: () => ({ width: 40, height: 40 }),
    evaluateHandle: async () => ({
      evaluate: async () => ({ inputAt: 2000, animationAt: 2004, value: "first DOM" }),
      dispose: async () => {},
    }),
  };
  const dispatch = async () => {
    emit(1.9, green);
    emit(2.125, stale);
    emit(2.25, green);
  };
  const frame = await observeChromiumInput(page, cdp, "click", { screenshot }, dispatch, 1_000, "darwin");
  assert.deepEqual(commands.slice(0, 3), [
    ["Browser.getWindowForTarget", undefined],
    ["Browser.setContentsSize", { windowId: 7, width: 40, height: 40 }],
    ["Page.startScreencast", { format: "png", everyNthFrame: 1 }],
  ]);
  assert.deepEqual(frame, { at: 2125, latencyMs: 125, value: "first DOM" });
  assert.deepEqual(fs.readFileSync(screenshot), stale);
  assert.equal(cdp.listenerCount("Page.screencastFrame"), 0);
  commands.length = 0;
  await assert.rejects(
    observeChromiumInput(page, cdp, "click", { screenshot }, async () => {}, 25, "linux"),
    /Timed out observing first input frame/,
  );
  assert.equal(commands[0][0], "Page.startScreencast");
  assert.equal(cdp.listenerCount("Page.screencastFrame"), 0);
});

test("macOS first presentation fails before input if the viewport cannot be captured", async () => {
  const cdp = new EventEmitter();
  const page = { viewportSize: () => ({ width: 800, height: 600 }) };
  const commands = [];
  cdp.send = async (method, params) => {
    commands.push(method);
    if (method === "Browser.getWindowForTarget") return { windowId: 17 };
    assert.deepEqual(params, { windowId: 17, width: 800, height: 600 });
    throw new Error("window unavailable");
  };
  await assert.rejects(
    observeChromiumInput(page, cdp, "click", { screenshot: "unused.png" }, assert.fail, 1_000, "darwin"),
    /window unavailable/,
  );
  assert.deepEqual(commands, ["Browser.getWindowForTarget", "Browser.setContentsSize"]);
  assert.equal(cdp.listenerCount("Page.screencastFrame"), 0);
});
