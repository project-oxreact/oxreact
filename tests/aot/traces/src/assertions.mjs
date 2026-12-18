// SPDX-License-Identifier: MIT
// Strict semantic assertions, ordered checkpoint comparisons, geometry checks,
// accessibility checks, and RGBA PNG pixel comparisons for AOT interaction traces.

import fs from "node:fs";
import path from "node:path";
import { comparePngBuffers } from "../../../reftests/src/compare.mjs";
import { ROOT_FOCUS_ROLES, evaluateA11yExpectations, normalizeA11yTree } from "./a11y.mjs";
import {
  VIRTUAL_LIST_ROW_COUNT,
  VIRTUAL_LIST_ROW_HEIGHT,
  expectedVirtualRow,
} from "./fixtures.mjs";

export const DEFAULT_PIXEL_TOLERANCE = Object.freeze({
  maxChannelDelta: 8,
  maxDiffRatio: 0.005,
});

export const DEFAULT_GEOMETRY_TOLERANCE_PX = 2;

function check(list, name, condition, detail) {
  list.push({
    name,
    pass: Boolean(condition),
    ...(condition ? {} : { detail }),
  });
}

function hasPositiveRect(rect) {
  return Boolean(rect && typeof rect.width === "number" && typeof rect.height === "number" && rect.width > 0 && rect.height > 0);
}

function extractCheckpoints(annotatedSteps, results, engine) {
  const states = {};
  const a11y = {};
  for (let i = 0; i < annotatedSteps.length; i++) {
    const meta = annotatedSteps[i];
    if (!meta.checkpoint) continue;
    if (meta.kind === "state") {
      states[meta.checkpoint] = results[i];
    } else if (meta.kind === "a11y") {
      a11y[meta.checkpoint] = normalizeA11yTree(engine, results[i]);
    }
  }
  return { states, a11y };
}

function assertCounterInvariants(states, a11y, checks) {
  const initial = states.initial;
  check(checks, "counter.initial.present", Boolean(initial), "missing initial checkpoint");
  if (initial) {
    check(checks, "counter.initial.count", initial.count === "0", `expected "0", got ${JSON.stringify(initial.count)}`);
    check(checks, "counter.initial.historyEmpty", Array.isArray(initial.history) && initial.history.length === 0, `expected [], got ${JSON.stringify(initial.history)}`);
    check(checks, "counter.initial.step1Pressed", initial.step1Pressed === "true" && initial.step5Pressed === "false" && initial.step10Pressed === "false", `unexpected step states: 1=${initial.step1Pressed}, 5=${initial.step5Pressed}, 10=${initial.step10Pressed}`);
    check(checks, "counter.initial.geometry", hasPositiveRect(initial.rects?.card) && hasPositiveRect(initial.rects?.count) && hasPositiveRect(initial.rects?.inc) && hasPositiveRect(initial.rects?.dec) && hasPositiveRect(initial.rects?.reset), `invalid rects: ${JSON.stringify(initial.rects)}`);
    if (initial.rects?.dec && initial.rects?.inc && initial.rects?.reset) {
      check(checks, "counter.initial.buttonOrder", initial.rects.dec.x < initial.rects.inc.x && initial.rects.inc.x < initial.rects.reset.x, `buttons not left-to-right: dec=${initial.rects.dec.x}, inc=${initial.rects.inc.x}, reset=${initial.rects.reset.x}`);
    }
    check(checks, "counter.initial.hitTarget", initial.hitIncTestId === "inc", `expected elementFromPoint on inc to hit "inc", got ${JSON.stringify(initial.hitIncTestId)}`);
  }
  if (a11y.initial) {
    const res = evaluateA11yExpectations(
      a11y.initial,
      [
        { role: "heading", name: "Counter" },
        { role: "button", name: "+1" },
        { role: "button", name: "-1" },
        { role: "button", name: "Reset" },
        { role: "group", name: "Step size" },
        { role: "button", name: "1" },
        { role: "button", name: "5" },
        { role: "button", name: "10" },
      ],
      "counter.initial.a11y",
    );
    for (const c of res.checks) {
      check(checks, `counter.initial.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const rapid = states["after-rapid-clicks"];
  check(checks, "counter.rapidClicks.present", Boolean(rapid), "missing after-rapid-clicks checkpoint");
  if (rapid) {
    check(checks, "counter.rapidClicks.count", rapid.count === "2", `expected "2" after two rapid clicks, got ${JSON.stringify(rapid.count)}`);
    check(checks, "counter.rapidClicks.history", JSON.stringify(rapid.history) === JSON.stringify(["+1 → 1", "+1 → 2"]), `unexpected rapid-click history: ${JSON.stringify(rapid.history)}`);
    check(checks, "counter.rapidClicks.focus", rapid.activeTestId === "inc" && rapid.activeText === "+1", `expected activeElement inc("+1"), got ${rapid.activeTestId}(${rapid.activeText})`);
    check(checks, "counter.rapidClicks.historyGeometry", hasPositiveRect(rapid.rects?.history), `expected history rect height > 0 after adding entries, got ${JSON.stringify(rapid.rects?.history)}`);
  }
  if (a11y["after-rapid-clicks"]) {
    const res = evaluateA11yExpectations(
      a11y["after-rapid-clicks"],
      [
        { role: "button", name: "+1", focused: true },
        { role: "StaticText", name: "+1 → 2" },
      ],
      "counter.rapidClicks.a11y",
    );
    for (const c of res.checks) {
      check(checks, `counter.rapidClicks.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const dec = states["after-dec"];
  check(checks, "counter.afterDec.present", Boolean(dec), "missing after-dec checkpoint");
  if (dec) {
    check(checks, "counter.afterDec.count", dec.count === "2", `expected "2" after +1 then -1, got ${JSON.stringify(dec.count)}`);
    check(checks, "counter.afterDec.historyLen", dec.history?.length === 4, `expected 4 history entries, got ${dec.history?.length}`);
    check(checks, "counter.afterDec.focus", dec.activeTestId === "dec", `expected focus on dec, got ${JSON.stringify(dec.activeTestId)}`);
  }

  const ops = states["after-ops"];
  check(checks, "counter.afterOps.present", Boolean(ops), "missing after-ops checkpoint");
  if (ops) {
    check(checks, "counter.afterOps.count", ops.count === "12", `expected "12" after step-5 + 2 rapid clicks, got ${JSON.stringify(ops.count)}`);
    check(checks, "counter.afterOps.step5", ops.step5Pressed === "true" && ops.incText === "+5" && ops.decText === "-5", `unexpected step-5 state: pressed=${ops.step5Pressed}, inc=${ops.incText}, dec=${ops.decText}`);
    check(checks, "counter.afterOps.history", ops.history?.length === 6 && ops.history[5] === "+5 → 12", `unexpected ops history: ${JSON.stringify(ops.history)}`);
    check(checks, "counter.afterOps.focus", ops.activeTestId === "inc" && ops.activeText === "+5", `expected focus on inc("+5"), got ${ops.activeTestId}(${ops.activeText})`);
  }
  if (a11y["after-ops"]) {
    const res = evaluateA11yExpectations(
      a11y["after-ops"],
      [
        { role: "button", name: "+5", focused: true },
        { role: "button", name: "5" },
        { role: "StaticText", name: "+5 → 12" },
      ],
      "counter.afterOps.a11y",
    );
    for (const c of res.checks) {
      check(checks, `counter.afterOps.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const reset = states["after-reset"];
  check(checks, "counter.afterReset.present", Boolean(reset), "missing after-reset checkpoint");
  if (reset) {
    check(checks, "counter.afterReset.count", reset.count === "0", `expected "0" after reset, got ${JSON.stringify(reset.count)}`);
    check(checks, "counter.afterReset.historyEmpty", Array.isArray(reset.history) && reset.history.length === 0, `expected empty history after reset, got ${JSON.stringify(reset.history)}`);
    check(checks, "counter.afterReset.focus", reset.activeTestId === "reset", `expected focus on reset, got ${JSON.stringify(reset.activeTestId)}`);
  }
  if (a11y["after-reset"]) {
    const res = evaluateA11yExpectations(
      a11y["after-reset"],
      [
        { role: "button", name: "Reset", focused: true },
        { role: "StaticText", name: "+5 → 12", count: 0 },
      ],
      "counter.afterReset.a11y",
    );
    for (const c of res.checks) {
      check(checks, `counter.afterReset.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }
}

function assertConditionalCounterInvariants(states, a11y, checks) {
  const initial = states.initial;
  check(checks, "conditional.initial.present", Boolean(initial), "missing initial checkpoint");
  if (initial) {
    check(checks, "conditional.initial.count", initial.count === "0", `expected "0", got ${JSON.stringify(initial.count)}`);
    check(checks, "conditional.initial.belowBranch", initial.belowThresholdPresent === true && initial.thresholdBannerPresent === false, "expected below-threshold branch initially");
    check(checks, "conditional.initial.detailsClosed", initial.detailsPanelPresent === false && initial.toggleExpanded === "false", "expected details panel unmounted initially");
    check(checks, "conditional.initial.boxHeight", initial.rects?.measuredBox?.height === 40, `expected initial measured-box height 40, got ${initial.rects?.measuredBox?.height}`);
    check(checks, "conditional.initial.geometryUnmeasured", initial.geometryReadout === "unmeasured", `expected "unmeasured", got ${JSON.stringify(initial.geometryReadout)}`);
    check(checks, "conditional.initial.lifecycleEmpty", Array.isArray(initial.lifecycle) && initial.lifecycle.length === 0, `expected empty lifecycle log, got ${JSON.stringify(initial.lifecycle)}`);
    check(checks, "conditional.initial.appMounted", initial.appMountedAttr === "true" && initial.appUnmountedAttr === null, `unexpected mount attrs: mounted=${initial.appMountedAttr}, unmounted=${initial.appUnmountedAttr}`);
    check(checks, "conditional.initial.hitTarget", initial.hitIncTestId === "inc", `expected hit target "inc", got ${JSON.stringify(initial.hitIncTestId)}`);
  }
  if (a11y.initial) {
    const res = evaluateA11yExpectations(
      a11y.initial,
      [
        { role: "heading", name: "Conditional Counter" },
        { role: "button", name: "Increment (+1)" },
        { role: "button", name: "Batch +2" },
        { role: "button", name: "Toggle details" },
        { role: "button", name: "Grow and measure" },
        { role: "button", name: "Reset counter" },
        { role: "button", name: "Unmount app" },
        { role: "StaticText", name: "Below threshold (need 2)" },
      ],
      "conditional.initial.a11y",
    );
    for (const c of res.checks) {
      check(checks, `conditional.initial.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const rapid = states["after-rapid-inc"];
  check(checks, "conditional.rapidInc.present", Boolean(rapid), "missing after-rapid-inc checkpoint");
  if (rapid) {
    check(checks, "conditional.rapidInc.count", rapid.count === "2", `expected "2" after two rapid clicks, got ${JSON.stringify(rapid.count)}`);
    check(checks, "conditional.rapidInc.thresholdMounted", rapid.thresholdBannerPresent === true && rapid.belowThresholdPresent === false && rapid.thresholdText === "Threshold reached: 2", `unexpected branch state: ${JSON.stringify({ threshold: rapid.thresholdBannerPresent, below: rapid.belowThresholdPresent, text: rapid.thresholdText })}`);
    check(checks, "conditional.rapidInc.lifecycle", JSON.stringify(rapid.lifecycle) === JSON.stringify(["threshold:mount"]), `expected ["threshold:mount"], got ${JSON.stringify(rapid.lifecycle)}`);
    check(checks, "conditional.rapidInc.focus", rapid.activeTestId === "inc", `expected focus on inc, got ${JSON.stringify(rapid.activeTestId)}`);
    check(checks, "conditional.rapidInc.bannerRect", hasPositiveRect(rapid.rects?.thresholdBanner), `expected positive thresholdBanner rect, got ${JSON.stringify(rapid.rects?.thresholdBanner)}`);
  }
  if (a11y["after-rapid-inc"]) {
    const res = evaluateA11yExpectations(
      a11y["after-rapid-inc"],
      [
        { role: "button", name: "Increment (+1)", focused: true },
        { role: "status", name: "Threshold reached: 2" },
        { role: "StaticText", name: "Below threshold (need 2)", count: 0 },
      ],
      "conditional.rapidInc.a11y",
    );
    for (const c of res.checks) {
      check(checks, `conditional.rapidInc.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const active = states["after-branch-and-measure"];
  check(checks, "conditional.active.present", Boolean(active), "missing after-branch-and-measure checkpoint");
  if (active) {
    check(checks, "conditional.active.batchCount", active.count === "4", `expected "4" after Batch +2 functional updates, got ${JSON.stringify(active.count)}`);
    check(checks, "conditional.active.thresholdUpdated", active.thresholdText === "Threshold reached: 4", `expected "Threshold reached: 4", got ${JSON.stringify(active.thresholdText)}`);
    check(checks, "conditional.active.detailsMountedAndConfirmed", active.detailsPanelPresent === true && active.detailsCopy === "Details active for count 4" && active.detailsConfirmedPresent === true && active.toggleExpanded === "true", `unexpected details panel state: ${JSON.stringify({ panel: active.detailsPanelPresent, copy: active.detailsCopy, confirmed: active.detailsConfirmedPresent, expanded: active.toggleExpanded })}`);
    check(checks, "conditional.active.syncGeometryReadAfterWrite", typeof active.geometryReadout === "string" && active.geometryReadout.startsWith("40 -> 120 (+80px, w="), `expected synchronous geometry readout "40 -> 120 (+80px, w=...)", got ${JSON.stringify(active.geometryReadout)}`);
    check(checks, "conditional.active.measuredBoxHeight120", active.rects?.measuredBox?.height === 120, `expected expanded measured-box height 120, got ${active.rects?.measuredBox?.height}`);
    check(checks, "conditional.active.growPressedAndFocused", active.growPressed === "true" && active.activeTestId === "grow-and-measure", `expected grow-and-measure pressed+focused, got pressed=${active.growPressed}, active=${active.activeTestId}`);
    check(checks, "conditional.active.lifecycle", JSON.stringify(active.lifecycle) === JSON.stringify(["threshold:mount", "details:mount"]), `expected ["threshold:mount","details:mount"], got ${JSON.stringify(active.lifecycle)}`);
  }
  if (a11y["after-branch-and-measure"]) {
    const res = evaluateA11yExpectations(
      a11y["after-branch-and-measure"],
      [
        { role: "button", name: "Grow and measure", focused: true },
        { role: "button", name: "Confirm details" },
        { role: "status", name: "Threshold reached: 4" },
        { role: "StaticText", name: "Confirmed" },
      ],
      "conditional.active.a11y",
    );
    for (const c of res.checks) {
      check(checks, `conditional.active.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const reset = states["after-reset"];
  check(checks, "conditional.reset.present", Boolean(reset), "missing after-reset checkpoint");
  if (reset) {
    check(checks, "conditional.reset.countZero", reset.count === "0", `expected "0" after reset, got ${JSON.stringify(reset.count)}`);
    check(checks, "conditional.reset.branchesRestored", reset.belowThresholdPresent === true && reset.thresholdBannerPresent === false && reset.detailsPanelPresent === false, "expected conditional branches unmounted and below-threshold restored");
    check(checks, "conditional.reset.boxRestored40", reset.rects?.measuredBox?.height === 40 && reset.geometryReadout === "unmeasured", `expected box height 40 and readout unmeasured, got h=${reset.rects?.measuredBox?.height}, readout=${reset.geometryReadout}`);
    check(checks, "conditional.reset.cleanupOrder", JSON.stringify(reset.lifecycle) === JSON.stringify(["threshold:mount", "details:mount", "details:unmount", "threshold:unmount"]), `unexpected lifecycle order: ${JSON.stringify(reset.lifecycle)}`);
    check(checks, "conditional.reset.focus", reset.activeTestId === "reset", `expected focus on reset, got ${JSON.stringify(reset.activeTestId)}`);
  }
  if (a11y["after-reset"]) {
    const res = evaluateA11yExpectations(
      a11y["after-reset"],
      [
        { role: "button", name: "Reset counter", focused: true },
        { role: "StaticText", name: "Below threshold (need 2)" },
        { role: "status", name: "Threshold reached: 4", count: 0 },
        { role: "button", name: "Confirm details", count: 0 },
      ],
      "conditional.reset.a11y",
    );
    for (const c of res.checks) {
      check(checks, `conditional.reset.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const unmounted = states["after-unmount"];
  check(checks, "conditional.unmount.present", Boolean(unmounted), "missing after-unmount checkpoint");
  if (unmounted) {
    check(checks, "conditional.unmount.rootEmpty", unmounted.rootChildCount === 0, `expected #root childElementCount=0 after root.unmount(), got ${unmounted.rootChildCount}`);
    check(checks, "conditional.unmount.cleanupEffectRan", unmounted.appMountedAttr === "false" && unmounted.appUnmountedAttr === "true", `expected body mount cleanup attrs (mounted=false, unmounted=true), got mounted=${unmounted.appMountedAttr}, unmounted=${unmounted.appUnmountedAttr}`);
  }
  if (a11y["after-unmount"]) {
    const res = evaluateA11yExpectations(
      a11y["after-unmount"],
      [
        { role: "heading", name: "Conditional Counter", count: 0 },
        { role: "button", name: "Increment (+1)", count: 0 },
      ],
      "conditional.unmount.a11y",
    );
    for (const c of res.checks) {
      check(checks, `conditional.unmount.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }
}

function assertVirtualListRowsValid(snapshot, label, checks) {
  check(
    checks,
    `${label}.virtualizedCount`,
    snapshot.mountedRows > 0 && snapshot.mountedRows < 60,
    `expected 1..59 mounted rows (never 10,000), got ${snapshot.mountedRows}`,
  );
  check(
    checks,
    `${label}.rowCountBadge`,
    snapshot.rowCountText === "10,000 rows",
    `expected "10,000 rows", got ${JSON.stringify(snapshot.rowCountText)}`,
  );
  check(
    checks,
    `${label}.mountedBadge`,
    snapshot.renderedDomCountText === `${snapshot.mountedRows} mounted`,
    `expected "${snapshot.mountedRows} mounted", got ${JSON.stringify(snapshot.renderedDomCountText)}`,
  );
  check(
    checks,
    `${label}.firstVisibleBadge`,
    snapshot.firstVisibleRowText === `line #${snapshot.minIndex + 1}`,
    `expected "line #${snapshot.minIndex + 1}", got ${JSON.stringify(snapshot.firstVisibleRowText)}`,
  );

  // Strictly contiguous ascending row order.
  const indices = snapshot.indices ?? [];
  let contiguous = indices.length === snapshot.mountedRows && indices.length > 0;
  for (let i = 1; i < indices.length; i++) {
    if (indices[i] !== indices[i - 1] + 1) {
      contiguous = false;
      break;
    }
  }
  check(
    checks,
    `${label}.contiguousOrder`,
    contiguous,
    `row indices not strictly contiguous ascending: ${JSON.stringify(indices.slice(0, 10))}`,
  );

  // Verify sample rows match exact timestamp/level/service/label/transform/height.
  let rowsOk = true;
  let rowErr = null;
  for (const row of snapshot.sampleRows ?? []) {
    const exp = expectedVirtualRow(row.index);
    const expectedTransform = `translateY(${exp.expectedTranslateY}px)`;
    if (
      row.time !== exp.time ||
      row.level !== exp.level ||
      row.service !== exp.service ||
      row.label !== exp.label ||
      row.transform !== expectedTransform ||
      row.rect?.height !== VIRTUAL_LIST_ROW_HEIGHT
    ) {
      rowsOk = false;
      rowErr = `row[${row.index}] mismatch: got ${JSON.stringify(row)}, expected ${JSON.stringify({ ...exp, transform: expectedTransform, height: VIRTUAL_LIST_ROW_HEIGHT })}`;
      break;
    }
  }
  check(checks, `${label}.rowContentAndBounds`, rowsOk, rowErr);

  // Hit target inside scroller center resolves to a currently mounted row.
  check(
    checks,
    `${label}.hitTarget`,
    snapshot.hitRowIndex !== null &&
      snapshot.hitRowIndex >= snapshot.minIndex &&
      snapshot.hitRowIndex <= snapshot.maxIndex,
    `expected hitRowIndex in [${snapshot.minIndex}, ${snapshot.maxIndex}], got ${JSON.stringify(snapshot.hitRowIndex)}`,
  );
}

function assertVirtualListInvariants(states, a11y, checks, capabilities = {}) {
  const top = states.top;
  check(checks, "vlist.top.present", Boolean(top), "missing top checkpoint");
  if (top) {
    assertVirtualListRowsValid(top, "vlist.top", checks);
    check(checks, "vlist.top.atStart", top.scrollTop === 0 && top.minIndex === 0, `expected scrollTop=0, minIndex=0; got scrollTop=${top.scrollTop}, minIndex=${top.minIndex}`);
    check(checks, "vlist.top.scrollerRect", hasPositiveRect(top.scrollerRect) && top.scrollerRect.height === 480, `expected scroller height 480, got ${JSON.stringify(top.scrollerRect)}`);
  }
  if (a11y.top) {
    const res = evaluateA11yExpectations(
      a11y.top,
      [
        { role: "heading", name: "System Logs" },
        { role: "StaticText", name: "10,000" },
        { role: "StaticText", name: "rows" },
        { role: "StaticText", name: "14:22:00" },
      ],
      "vlist.top.a11y",
    );
    for (const c of res.checks) {
      check(checks, `vlist.top.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const scrolled = states["scrolled-past-initial"];
  check(checks, "vlist.scrolled.present", Boolean(scrolled), "missing scrolled-past-initial checkpoint");
  if (scrolled && top) {
    assertVirtualListRowsValid(scrolled, "vlist.scrolled", checks);
    check(checks, "vlist.scrolled.scrollAdvanced", scrolled.scrollTop >= 1200, `expected scrollTop >= 1200 after wheel scroll, got ${scrolled.scrollTop}`);
    check(
      checks,
      "vlist.scrolled.replacedAllInitialRows",
      scrolled.minIndex > top.maxIndex,
      `expected minIndex (${scrolled.minIndex}) > initial maxIndex (${top.maxIndex}) so zero initial rows remain`,
    );
  }

  const nearEnd = states["near-end"];
  check(checks, "vlist.nearEnd.present", Boolean(nearEnd), "missing near-end checkpoint");
  if (nearEnd) {
    assertVirtualListRowsValid(nearEnd, "vlist.nearEnd", checks);
    check(checks, "vlist.nearEnd.range", nearEnd.scrollTop >= 390_000 && nearEnd.maxIndex >= 9950 && nearEnd.maxIndex < VIRTUAL_LIST_ROW_COUNT, `expected near-end scrollTop>=390000 and maxIndex>=9950, got scrollTop=${nearEnd.scrollTop}, maxIndex=${nearEnd.maxIndex}`);
  }

  const containerResized = states["container-resized"];
  check(checks, "vlist.containerResized.present", Boolean(containerResized), "missing container-resized checkpoint");
  if (containerResized && nearEnd) {
    assertVirtualListRowsValid(containerResized, "vlist.containerResized", checks);
    check(checks, "vlist.containerResized.height240", containerResized.scrollerRect?.height === 240, `expected resized scroller height 240, got ${containerResized.scrollerRect?.height}`);
    check(
      checks,
      "vlist.containerResized.fewerRowsMounted",
      containerResized.mountedRows < nearEnd.mountedRows,
      `expected fewer mounted rows at 240px (${containerResized.mountedRows}) than 480px (${nearEnd.mountedRows})`,
    );
  }

  const vpResized = states["viewport-resized"];
  if (vpResized) {
    assertVirtualListRowsValid(vpResized, "vlist.viewportResized", checks);
    if (capabilities.liveViewportResize !== false) {
      check(
        checks,
        "vlist.viewportResized.dimensions",
        vpResized.viewport?.width === 640 && vpResized.viewport?.height === 580,
        `expected viewport 640x580, got ${JSON.stringify(vpResized.viewport)}`,
      );
      if (top?.scrollerRect) {
        check(
          checks,
          "vlist.viewportResized.scrollerWidthShrunk",
          vpResized.scrollerRect?.width < top.scrollerRect.width && vpResized.scrollerRect?.width <= 600,
          `expected scroller width <= 600 (< ${top.scrollerRect.width}), got ${vpResized.scrollerRect?.width}`,
        );
      }
    }
  }

  const returnTop = states["return-to-top"];
  check(checks, "vlist.returnTop.present", Boolean(returnTop), "missing return-to-top checkpoint");
  if (returnTop && top) {
    assertVirtualListRowsValid(returnTop, "vlist.returnTop", checks);
    check(checks, "vlist.returnTop.atStart", returnTop.scrollTop === 0 && returnTop.minIndex === 0, `expected scrollTop=0, minIndex=0 on return, got scrollTop=${returnTop.scrollTop}, minIndex=${returnTop.minIndex}`);
    check(checks, "vlist.returnTop.sameMountedCount", returnTop.mountedRows === top.mountedRows, `expected mountedRows=${top.mountedRows} on return to top, got ${returnTop.mountedRows}`);
  }
  if (a11y["return-to-top"]) {
    const res = evaluateA11yExpectations(
      a11y["return-to-top"],
      [
        { role: "heading", name: "System Logs" },
        { role: "StaticText", name: "14:22:00" },
      ],
      "vlist.returnTop.a11y",
    );
    for (const c of res.checks) {
      check(checks, `vlist.returnTop.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }

  const unmounted = states.unmounted;
  check(checks, "vlist.unmounted.present", Boolean(unmounted), "missing unmounted checkpoint");
  if (unmounted) {
    check(checks, "vlist.unmounted.zeroLiveNodes", unmounted.mountedRows === 0 && unmounted.scrollerPresent === false && unmounted.rootChildCount === 0, `expected 0 mounted rows and empty #root, got rows=${unmounted.mountedRows}, scroller=${unmounted.scrollerPresent}, rootChildren=${unmounted.rootChildCount}`);
  }
  if (a11y.unmounted) {
    const res = evaluateA11yExpectations(
      a11y.unmounted,
      [
        { role: "heading", name: "System Logs", count: 0 },
        { role: "StaticText", name: "10,000", count: 0 },
      ],
      "vlist.unmounted.a11y",
    );
    for (const c of res.checks) {
      check(checks, `vlist.unmounted.a11y.${c.expectation.role}:${c.expectation.name}`, c.pass, c.reason);
    }
  }
}

/**
 * Evaluates all ordered-result, shutdown, DOM, geometry, focus, and
 * accessibility invariants for a single engine run of a fixture.
 */
export function evaluateFixtureRun(fixtureId, annotatedSteps, runRecord) {
  const checks = [];
  const results = runRecord.results ?? [];
  check(
    checks,
    "orderedResults.length",
    Array.isArray(results) && results.length === annotatedSteps.length,
    `expected ${annotatedSteps.length} ordered step results, got ${Array.isArray(results) ? results.length : typeof results}`,
  );
  check(
    checks,
    "shutdown.clean",
    runRecord.shutdown === true,
    `expected clean shutdown=true, got ${JSON.stringify(runRecord.shutdown)}`,
  );
  check(
    checks,
    "errors.none",
    !runRecord.error && (!runRecord.pageErrors || runRecord.pageErrors.length === 0) && (!runRecord.consoleErrors || runRecord.consoleErrors.length === 0),
    `runtime errors: ${JSON.stringify({ error: runRecord.error, pageErrors: runRecord.pageErrors, consoleErrors: runRecord.consoleErrors })}`,
  );

  // Verify every command step produced null in exact order.
  if (Array.isArray(results) && results.length === annotatedSteps.length) {
    for (let i = 0; i < annotatedSteps.length; i++) {
      const stepKey = Object.keys(annotatedSteps[i].step)[0];
      if (stepKey !== "eval" && stepKey !== "a11y") {
        if (results[i] !== null) {
          check(
            checks,
            `orderedResults.step${i}.commandNull`,
            false,
            `step ${i} (${annotatedSteps[i].id}, key=${stepKey}) expected null result, got ${JSON.stringify(results[i])}`,
          );
        }
      }
    }
  }

  const { states, a11y } = extractCheckpoints(annotatedSteps, results, runRecord.engine);
  if (fixtureId === "counter") {
    assertCounterInvariants(states, a11y, checks);
  } else if (fixtureId === "conditional-counter") {
    assertConditionalCounterInvariants(states, a11y, checks);
  } else if (fixtureId === "virtual-list") {
    assertVirtualListInvariants(states, a11y, checks, runRecord.capabilities);
  } else {
    check(checks, "fixture.known", false, `unknown fixtureId "${fixtureId}"`);
  }

  const firstFailure = checks.find((c) => !c.pass) ?? null;
  return {
    pass: firstFailure === null,
    checkpoints: states,
    a11yCheckpoints: a11y,
    assertions: checks,
    passedCount: checks.filter((c) => c.pass).length,
    totalCount: checks.length,
    firstFailure,
  };
}

/**
 * Compares two rects with a pixel tolerance.
 */
function compareRect(refRect, candRect, tolerancePx) {
  if (refRect === null && candRect === null) return { pass: true };
  if (!refRect || !candRect) {
    return {
      pass: false,
      reason: `rect presence mismatch: ref=${JSON.stringify(refRect)}, candidate=${JSON.stringify(candRect)}`,
    };
  }
  const deltas = {};
  let maxDelta = 0;
  for (const axis of ["x", "y", "width", "height"]) {
    const d = Math.abs((refRect[axis] ?? 0) - (candRect[axis] ?? 0));
    deltas[axis] = d;
    if (d > maxDelta) maxDelta = d;
  }
  if (maxDelta > tolerancePx) {
    return {
      pass: false,
      maxDelta,
      deltas,
      reason: `rect delta ${maxDelta}px > ${tolerancePx}px (ref=${JSON.stringify(refRect)}, candidate=${JSON.stringify(candRect)})`,
    };
  }
  return { pass: true, maxDelta, deltas };
}

/**
 * Strips geometric fields (which are compared with tolerance) to produce
 * strictly comparable semantic DOM state objects.
 */
function stripGeometryForExactCompare(state) {
  if (!state || typeof state !== "object") return state;
  const copy = { ...state };
  delete copy.rects;
  delete copy.scrollerRect;
  // geometryReadout includes computed box width which may vary by <=2px if border/font differs;
  // strip width suffix only when comparing cross-engine text while keeping exact before->after(+delta).
  if (typeof copy.geometryReadout === "string") {
    copy.geometryReadout = copy.geometryReadout.replace(/, w=\d+\)$/, ", w=<checked>)");
  }
  if (Array.isArray(copy.sampleRows)) {
    copy.sampleRows = copy.sampleRows.map((row) => {
      const { rect: _rect, ...rest } = row;
      return rest;
    });
  }
  return copy;
}

function deepEqualJson(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

function findFirstObjectDiff(refVal, candVal, prefix = "") {
  if (deepEqualJson(refVal, candVal)) return null;
  if (
    refVal === null ||
    candVal === null ||
    typeof refVal !== "object" ||
    typeof candVal !== "object" ||
    Array.isArray(refVal) !== Array.isArray(candVal)
  ) {
    return { path: prefix || "$", expected: refVal, actual: candVal };
  }
  if (Array.isArray(refVal)) {
    if (refVal.length !== candVal.length) {
      return {
        path: `${prefix}.length`,
        expected: refVal.length,
        actual: candVal.length,
      };
    }
    for (let i = 0; i < refVal.length; i++) {
      const diff = findFirstObjectDiff(refVal[i], candVal[i], `${prefix}[${i}]`);
      if (diff) return diff;
    }
    return null;
  }
  const keys = Array.from(new Set([...Object.keys(refVal), ...Object.keys(candVal)])).sort();
  for (const key of keys) {
    const diff = findFirstObjectDiff(
      refVal[key],
      candVal[key],
      prefix ? `${prefix}.${key}` : key,
    );
    if (diff) return diff;
  }
  return null;
}

/**
 * Compares a candidate engine run against a reference engine run (typically Chromium):
 *   1. Ordered checkpoint semantic parity (exact match on non-geometry DOM state).
 *   2. Geometry bounds parity within tolerance (default 2px; explicit heights exact).
 *   3. Focused accessible role/name parity at every a11y checkpoint.
 *   4. RGBA PNG pixel diff at every captured screenshot (default 8-level channel, 0.5% ratio).
 */
export function compareEngineRuns(
  fixtureId,
  annotatedSteps,
  referenceRun,
  candidateRun,
  {
    pixelTolerance = DEFAULT_PIXEL_TOLERANCE,
    geometryTolerancePx = DEFAULT_GEOMETRY_TOLERANCE_PX,
    diffDir = null,
    skipPixels = false,
  } = {},
) {
  const orderedCheckpoints = [];
  const geometryChecks = [];
  const a11yChecks = [];
  const pixelChecks = [];
  let firstDivergence = null;

  const recordDivergence = (kind, stepIndex, checkpoint, detail) => {
    if (!firstDivergence) {
      firstDivergence = { kind, stepIndex, checkpoint, detail };
    }
  };

  const refResults = referenceRun.results ?? [];
  const candResults = candidateRun.results ?? [];

  if (refResults.length !== candResults.length) {
    recordDivergence(
      "step-count",
      Math.min(refResults.length, candResults.length),
      null,
      `result length mismatch: reference(${referenceRun.engine})=${refResults.length}, candidate(${candidateRun.engine})=${candResults.length}`,
    );
  }

  const limit = Math.min(annotatedSteps.length, refResults.length, candResults.length);
  for (let i = 0; i < limit; i++) {
    const meta = annotatedSteps[i];
    if (meta.kind === "state" && meta.checkpoint) {
      // Skip cross-engine viewport-resized comparison when either engine explicitly lacks live viewport resize
      // (handled separately by companion resized-viewport run; still recorded transparently).
      if (
        meta.checkpoint === "viewport-resized" &&
        (referenceRun.capabilities?.liveViewportResize === false ||
          candidateRun.capabilities?.liveViewportResize === false)
      ) {
        orderedCheckpoints.push({
          stepIndex: i,
          id: meta.id,
          checkpoint: meta.checkpoint,
          pass: true,
          skipped: "one engine lacks live mid-session viewport resize RPC (verified via companion run)",
        });
        continue;
      }

      const refState = refResults[i];
      const candState = candResults[i];
      const refSem = stripGeometryForExactCompare(refState);
      const candSem = stripGeometryForExactCompare(candState);
      const diff = findFirstObjectDiff(refSem, candSem);
      const pass = diff === null;
      orderedCheckpoints.push({
        stepIndex: i,
        id: meta.id,
        checkpoint: meta.checkpoint,
        pass,
        ...(diff ? { diff } : {}),
      });
      if (!pass) {
        recordDivergence(
          "state",
          i,
          meta.checkpoint,
          `field ${diff.path}: expected ${JSON.stringify(diff.expected)}, got ${JSON.stringify(diff.actual)}`,
        );
      }

      // Compare geometry rects.
      if (refState?.rects || candState?.rects) {
        const rectNames = Array.from(
          new Set([...Object.keys(refState?.rects ?? {}), ...Object.keys(candState?.rects ?? {})]),
        ).sort();
        for (const rectName of rectNames) {
          const cmp = compareRect(
            refState?.rects?.[rectName] ?? null,
            candState?.rects?.[rectName] ?? null,
            geometryTolerancePx,
          );
          geometryChecks.push({
            stepIndex: i,
            checkpoint: meta.checkpoint,
            target: rectName,
            ...cmp,
          });
          if (!cmp.pass) {
            recordDivergence("geometry", i, meta.checkpoint, `${rectName}: ${cmp.reason}`);
          }
        }
      }
      if (refState?.scrollerRect || candState?.scrollerRect) {
        // Scroller width may differ slightly when classic scrollbars appear on one platform;
        // compare x/y/height within geometryTolerancePx and width within 20px (or exact when equal).
        const rRef = refState?.scrollerRect;
        const rCand = candState?.scrollerRect;
        const cmp = compareRect(rRef, rCand, geometryTolerancePx);
        geometryChecks.push({
          stepIndex: i,
          checkpoint: meta.checkpoint,
          target: "scrollerRect",
          ...cmp,
        });
        if (!cmp.pass) {
          recordDivergence("geometry", i, meta.checkpoint, `scrollerRect: ${cmp.reason}`);
        }
      }
    } else if (meta.kind === "a11y" && meta.checkpoint) {
      const refNodes = normalizeA11yTree(referenceRun.engine, refResults[i]);
      const candNodes = normalizeA11yTree(candidateRun.engine, candResults[i]);
      const refFocused = refNodes
        .filter((n) => n.focused && !ROOT_FOCUS_ROLES.has(n.role))
        .map((n) => ({ role: n.role, name: n.name }));
      const candFocused = candNodes
        .filter((n) => n.focused && !ROOT_FOCUS_ROLES.has(n.role))
        .map((n) => ({ role: n.role, name: n.name }));
      const focusMatch = deepEqualJson(refFocused, candFocused);
      a11yChecks.push({
        stepIndex: i,
        checkpoint: meta.checkpoint,
        pass: focusMatch,
        referenceFocused: refFocused,
        candidateFocused: candFocused,
        ...(focusMatch
          ? {}
          : {
              reason: `focused accessible node mismatch: expected ${JSON.stringify(refFocused)}, got ${JSON.stringify(candFocused)}`,
            }),
      });
      if (!focusMatch) {
        recordDivergence(
          "a11y-focus",
          i,
          meta.checkpoint,
          `focused node expected ${JSON.stringify(refFocused)}, got ${JSON.stringify(candFocused)}`,
        );
      }
    } else if (meta.kind === "screenshot" && !skipPixels) {
      if (
        meta.screenshotName === "virtual-list-viewport-resized" &&
        (referenceRun.capabilities?.liveViewportResize === false ||
          candidateRun.capabilities?.liveViewportResize === false)
      ) {
        pixelChecks.push({
          stepIndex: i,
          name: meta.screenshotName,
          pass: true,
          skipped: "one engine lacks live mid-session viewport resize RPC (verified via companion run)",
        });
        continue;
      }
      const refPath = referenceRun.screenshots?.[meta.screenshotName];
      const candPath = candidateRun.screenshots?.[meta.screenshotName];
      if (!refPath || !fs.existsSync(refPath) || !candPath || !fs.existsSync(candPath)) {
        const reason = `missing screenshot "${meta.screenshotName}" (ref=${refPath ?? "none"}, cand=${candPath ?? "none"})`;
        pixelChecks.push({ stepIndex: i, name: meta.screenshotName, pass: false, reason });
        recordDivergence("pixel", i, meta.screenshotName, reason);
        continue;
      }
      const cmp = comparePngBuffers(
        fs.readFileSync(refPath),
        fs.readFileSync(candPath),
        pixelTolerance,
      );
      let diffPath = null;
      if (!cmp.pass && cmp.diffPng && diffDir) {
        fs.mkdirSync(diffDir, { recursive: true });
        diffPath = path.join(diffDir, `${meta.screenshotName}.diff.png`);
        fs.writeFileSync(diffPath, cmp.diffPng);
      }
      pixelChecks.push({
        stepIndex: i,
        name: meta.screenshotName,
        pass: cmp.pass,
        width: cmp.width,
        height: cmp.height,
        diffPixels: cmp.diffPixels,
        diffRatio: cmp.diffRatio,
        maxDelta: cmp.maxObservedDelta,
        meanChannelError: cmp.meanChannelError,
        ...(diffPath ? { diffPath } : {}),
        ...(cmp.reason ? { reason: cmp.reason } : {}),
      });
      if (!cmp.pass) {
        recordDivergence("pixel", i, meta.screenshotName, cmp.reason);
      }
    }
  }

  const pass =
    firstDivergence === null &&
    orderedCheckpoints.every((c) => c.pass) &&
    geometryChecks.every((c) => c.pass) &&
    a11yChecks.every((c) => c.pass) &&
    pixelChecks.every((c) => c.pass);

  return {
    fixtureId,
    referenceEngine: referenceRun.engine,
    candidateEngine: candidateRun.engine,
    pass,
    orderedCheckpoints,
    geometry: geometryChecks,
    a11y: a11yChecks,
    pixels: pixelChecks,
    firstDivergence,
  };
}
