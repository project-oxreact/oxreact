// SPDX-License-Identifier: MIT
// Canonical interaction trace definitions for M0-M3 and M6:
//   1. counter             — unchanged apps/counter
//   2. conditional-counter — tests/aot/traces/fixtures/conditional-counter
//   3. virtual-list        — unchanged apps/virtual-list
//
// Every step produces a single-key JSON object matching
// crates/oxreact-compact/src/desktop/trace.rs, and every `eval` is a pure
// JSON-returning IIFE that executes identically on Chromium, V8 oxreact-runtime,
// and oxreact-compact.

import path from "node:path";

/**
 * Shared virtual-list content formula (mirrors unchanged apps/virtual-list/src/App.tsx).
 */
export const VIRTUAL_LIST_LEVELS = Object.freeze(["INFO", "INFO", "DEBUG", "INFO", "WARN", "INFO"]);
export const VIRTUAL_LIST_SERVICES = Object.freeze(["gateway", "worker", "storage", "auth", "scheduler", "sync"]);
export const VIRTUAL_LIST_MESSAGES = Object.freeze([
  "Synced shard",
  "Pool warm on node",
  "Cache hit in region",
  "Verified token",
  "Compacted segment",
  "Flushed metrics",
  "Rebalanced group",
  "Health check ok",
]);
export const VIRTUAL_LIST_ROW_COUNT = 10_000;
export const VIRTUAL_LIST_ROW_HEIGHT = 40;

export function expectedVirtualRow(index) {
  const totalSec = 14 * 3600 + 22 * 60 + index;
  const hours = Math.floor(totalSec / 3600) % 24;
  const minutes = Math.floor(totalSec / 60) % 60;
  const seconds = totalSec % 60;
  const time = `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
  const level = VIRTUAL_LIST_LEVELS[index % VIRTUAL_LIST_LEVELS.length];
  const service = VIRTUAL_LIST_SERVICES[index % VIRTUAL_LIST_SERVICES.length];
  const message = VIRTUAL_LIST_MESSAGES[index % VIRTUAL_LIST_MESSAGES.length];
  return {
    index,
    time,
    level,
    service,
    label: `${message} #${index + 1}`,
    expectedTranslateY: index * VIRTUAL_LIST_ROW_HEIGHT,
  };
}

// ---------------------------------------------------------------------------
// Shared JS snapshot expressions (strictly single expressions, JSON-safe)
// ---------------------------------------------------------------------------

const COUNTER_SNAPSHOT_EXPR = `(() => {
  const r = (sel) => {
    const el = document.querySelector(sel);
    if (!el) return null;
    const b = el.getBoundingClientRect();
    return { x: Math.round(b.x), y: Math.round(b.y), width: Math.round(b.width), height: Math.round(b.height) };
  };
  const incRect = r('[data-testid="inc"]');
  const hitEl = incRect ? document.elementFromPoint(incRect.x + incRect.width / 2, incRect.y + incRect.height / 2) : null;
  const hitButton = hitEl && hitEl.closest ? hitEl.closest('[data-testid]') : null;
  const ae = document.activeElement;
  return {
    count: document.querySelector('[data-testid="count"]')?.textContent?.trim() ?? null,
    incText: document.querySelector('[data-testid="inc"]')?.textContent?.trim() ?? null,
    decText: document.querySelector('[data-testid="dec"]')?.textContent?.trim() ?? null,
    historyTitle: document.querySelector('.history-title')?.textContent?.trim() ?? null,
    history: Array.from(document.querySelectorAll('[data-testid="history-item"]'), (el) => el.textContent.trim()),
    step1Pressed: document.querySelector('[data-testid="step-1"]')?.getAttribute('aria-pressed') ?? null,
    step5Pressed: document.querySelector('[data-testid="step-5"]')?.getAttribute('aria-pressed') ?? null,
    step10Pressed: document.querySelector('[data-testid="step-10"]')?.getAttribute('aria-pressed') ?? null,
    activeTestId: ae?.getAttribute?.('data-testid') ?? null,
    activeText: ae?.textContent?.trim() ?? null,
    hitIncTestId: hitButton?.getAttribute?.('data-testid') ?? null,
    viewport: { width: Math.round(window.innerWidth), height: Math.round(window.innerHeight) },
    rects: {
      card: r('.card'),
      count: r('[data-testid="count"]'),
      dec: r('[data-testid="dec"]'),
      inc: incRect,
      reset: r('[data-testid="reset"]'),
      history: r('[data-testid="history"]'),
    },
  };
})()`;

const CONDITIONAL_COUNTER_SNAPSHOT_EXPR = `(() => {
  const r = (sel) => {
    const el = document.querySelector(sel);
    if (!el) return null;
    const b = el.getBoundingClientRect();
    return { x: Math.round(b.x), y: Math.round(b.y), width: Math.round(b.width), height: Math.round(b.height) };
  };
  const ae = document.activeElement;
  const incRect = r('[data-testid="inc"]');
  const hitEl = incRect ? document.elementFromPoint(incRect.x + incRect.width / 2, incRect.y + incRect.height / 2) : null;
  const hitBtn = hitEl && hitEl.closest ? hitEl.closest('[data-testid]') : null;
  return {
    rootChildCount: document.getElementById('root')?.childElementCount ?? -1,
    appMountedAttr: document.body.getAttribute('data-app-mounted'),
    appUnmountedAttr: document.body.getAttribute('data-app-unmounted'),
    count: document.querySelector('[data-testid="count"]')?.textContent?.trim() ?? null,
    belowThresholdPresent: document.querySelector('[data-testid="below-threshold"]') !== null,
    thresholdBannerPresent: document.querySelector('[data-testid="threshold-banner"]') !== null,
    thresholdText: document.querySelector('[data-testid="threshold-banner"]')?.textContent?.trim() ?? null,
    detailsPanelPresent: document.querySelector('[data-testid="details-panel"]') !== null,
    detailsCopy: document.querySelector('[data-testid="details-copy"]')?.textContent?.trim() ?? null,
    detailsConfirmedPresent: document.querySelector('[data-testid="details-confirmed"]') !== null,
    toggleExpanded: document.querySelector('[data-testid="toggle-details"]')?.getAttribute('aria-expanded') ?? null,
    growPressed: document.querySelector('[data-testid="grow-and-measure"]')?.getAttribute('aria-pressed') ?? null,
    geometryReadout: document.querySelector('[data-testid="geometry-readout"]')?.textContent?.trim() ?? null,
    lifecycleCountText: document.querySelector('[data-testid="lifecycle-count"]')?.textContent?.trim() ?? null,
    lifecycle: Array.from(document.querySelectorAll('[data-testid="lifecycle-item"]'), (el) => el.textContent.trim()),
    activeTestId: ae?.getAttribute?.('data-testid') ?? null,
    activeText: ae?.textContent?.trim() ?? null,
    hitIncTestId: hitBtn?.getAttribute?.('data-testid') ?? null,
    viewport: { width: Math.round(window.innerWidth), height: Math.round(window.innerHeight) },
    rects: {
      card: r('.card'),
      inc: incRect,
      thresholdBanner: r('[data-testid="threshold-banner"]'),
      detailsPanel: r('[data-testid="details-panel"]'),
      measuredBox: r('[data-testid="measured-box"]'),
    },
  };
})()`;

const VIRTUAL_LIST_SNAPSHOT_EXPR = `(() => {
  const scroller = document.querySelector('[data-testid="scroll-container"]');
  const sr = scroller ? scroller.getBoundingClientRect() : null;
  const scrollerRect = sr ? { x: Math.round(sr.x), y: Math.round(sr.y), width: Math.round(sr.width), height: Math.round(sr.height) } : null;
  const rowEls = Array.from(document.querySelectorAll('[data-testid="virtual-row"]'));
  const rows = rowEls.map((el) => {
    const b = el.getBoundingClientRect();
    return {
      index: Number(el.getAttribute('data-index')),
      time: el.querySelector('.row-time')?.textContent?.trim() ?? '',
      level: el.querySelector('.row-level')?.textContent?.trim() ?? '',
      service: el.querySelector('.row-service')?.textContent?.trim() ?? '',
      label: el.querySelector('.row-label')?.textContent?.trim() ?? '',
      transform: el.style?.transform ?? '',
      rect: { x: Math.round(b.x), y: Math.round(b.y), width: Math.round(b.width), height: Math.round(b.height) },
    };
  });
  const indices = rows.map((row) => row.index);
  let hitRowIndex = null;
  if (scrollerRect && scrollerRect.width > 0 && scrollerRect.height > 0) {
    const cx = Math.min(window.innerWidth - 2, Math.max(1, scrollerRect.x + scrollerRect.width / 2));
    const cy = Math.min(window.innerHeight - 2, Math.max(1, scrollerRect.y + scrollerRect.height / 2));
    const hit = document.elementFromPoint(cx, cy);
    const hitRow = hit && hit.closest ? hit.closest('[data-testid="virtual-row"]') : null;
    if (hitRow) hitRowIndex = Number(hitRow.getAttribute('data-index'));
  }
  const ae = document.activeElement;
  return {
    rootChildCount: document.getElementById('root')?.childElementCount ?? -1,
    scrollerPresent: scroller !== null,
    rowCountText: document.querySelector('[data-testid="row-count"]')?.textContent?.trim() ?? null,
    renderedDomCountText: document.querySelector('[data-testid="rendered-dom-count"]')?.textContent?.trim() ?? null,
    firstVisibleRowText: document.querySelector('[data-testid="first-visible-row"]')?.textContent?.trim() ?? null,
    scrollTop: scroller ? Math.round(scroller.scrollTop) : null,
    mountedRows: rows.length,
    minIndex: indices.length > 0 ? Math.min(...indices) : -1,
    maxIndex: indices.length > 0 ? Math.max(...indices) : -1,
    indices,
    sampleRows: rows.length <= 6 ? rows : [...rows.slice(0, 3), ...rows.slice(-2)],
    hitRowIndex,
    activeTag: ae?.tagName?.toLowerCase?.() ?? null,
    viewport: { width: Math.round(window.innerWidth), height: Math.round(window.innerHeight) },
    scrollerRect,
  };
})()`;

/**
 * Snapshot expression for tests/aot/traces/fixtures/interaction-a11y.
 */
const INTERACTION_A11Y_SNAPSHOT_EXPR = `(() => {
  const r = (sel) => {
    const el = document.querySelector(sel);
    if (!el) return null;
    const b = el.getBoundingClientRect();
    return { x: Math.round(b.x), y: Math.round(b.y), width: Math.round(b.width), height: Math.round(b.height) };
  };
  const ae = document.activeElement;
  const nameInput = document.querySelector('[data-testid="name-input"]');
  const imeInput = document.querySelector('[data-testid="ime-input"]');
  const agree = document.querySelector('[data-testid="agree-checkbox"]');
  const submit = document.querySelector('[data-testid="action-submit"]');
  const sel = window.getSelection ? window.getSelection() : null;
  return {
    rootChildCount: document.getElementById('root')?.childElementCount ?? -1,
    mountedAttr: document.body.getAttribute('data-interaction-mounted'),
    unmountedAttr: document.body.getAttribute('data-interaction-unmounted'),
    bannerText: document.querySelector('[data-testid="present-banner"]')?.textContent?.trim() ?? null,
    pressPressed: document.querySelector('[data-testid="toggle-press"]')?.getAttribute('aria-pressed') ?? null,
    disclosureExpanded: document.querySelector('[data-testid="toggle-disclosure"]')?.getAttribute('aria-expanded') ?? null,
    disclosureControls: document.querySelector('[data-testid="toggle-disclosure"]')?.getAttribute('aria-controls') ?? null,
    disclosureDetails: document.querySelector('[data-testid="toggle-disclosure"]')?.getAttribute('aria-details') ?? null,
    disclosurePresent: document.querySelector('[data-testid="disclosure-region"]') !== null,
    agreedChecked: agree ? Boolean(agree.checked) : null,
    submitDisabled: submit ? Boolean(submit.disabled) : null,
    nameValue: nameInput ? String(nameInput.value) : null,
    nameInvalid: nameInput?.getAttribute('aria-invalid') ?? null,
    nameSelectionStart: nameInput ? nameInput.selectionStart : null,
    nameSelectionEnd: nameInput ? nameInput.selectionEnd : null,
    imeValue: imeInput ? String(imeInput.value) : null,
    imeStatus: document.querySelector('[data-testid="ime-status"]')?.textContent?.trim() ?? null,
    selectedText: sel ? sel.toString() : '',
    revisionText: document.querySelector('[data-testid="revision-badge"]')?.textContent?.trim() ?? null,
    activeTestId: ae?.getAttribute?.('data-testid') ?? null,
    activeId: ae?.id || null,
    eventLog: Array.isArray(window.__interactionLog) ? window.__interactionLog.slice() : [],
    viewport: { width: Math.round(window.innerWidth), height: Math.round(window.innerHeight) },
    rects: {
      card: r('.card'),
      banner: r('[data-testid="present-banner"]'),
      disclosure: r('[data-testid="disclosure-region"]'),
    },
  };
})()`;

const INTERACTION_FIRST_PRESENT_EXPR = `(() => ({
  bannerText: document.querySelector('[data-testid="present-banner"]')?.textContent?.trim() ?? null,
  bannerActive: document.querySelector('[data-testid="present-banner"]')?.classList?.contains('active') ?? false,
  revisionText: document.querySelector('[data-testid="revision-badge"]')?.textContent?.trim() ?? null,
}))()`;

function shotStep(id, screenshotName, screenshotDir) {
  return {
    id,
    kind: "screenshot",
    screenshotName,
    step: { screenshot: path.join(screenshotDir, `${screenshotName}.png`) },
  };
}

/**
 * Trace specs keyed by fixture ID.
 */
export const FIXTURE_SPECS = Object.freeze({
  counter: {
    id: "counter",
    sourceDir: "apps/counter",
    unmodifiedUpstream: true,
    transport: "batch-or-control",
    milestones: ["M0", "M2", "M3"],
    description:
      "Unchanged apps/counter covering rapid clicks, functional state updates, step switching, focus, accessible names, geometry, hit targets, reset, pixels, and clean shutdown.",
    defaultViewport: { width: 800, height: 600, dpr: 1 },
    buildSteps({ screenshotDir = null, skipPixels = false } = {}) {
      const steps = [
        { id: "initial-state", checkpoint: "initial", kind: "state", step: { eval: COUNTER_SNAPSHOT_EXPR } },
        { id: "initial-a11y", checkpoint: "initial", kind: "a11y", step: { a11y: true } },
      ];
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("initial-shot", "counter-initial", screenshotDir));
      }
      // Two rapid consecutive clicks with zero wait between them.
      steps.push(
        { id: "rapid-inc-1", kind: "action", step: { click: '[data-testid="inc"]' } },
        { id: "rapid-inc-2", kind: "action", step: { click: '[data-testid="inc"]' } },
        { id: "after-rapid-clicks-state", checkpoint: "after-rapid-clicks", kind: "state", step: { eval: COUNTER_SNAPSHOT_EXPR } },
        { id: "after-rapid-clicks-a11y", checkpoint: "after-rapid-clicks", kind: "a11y", step: { a11y: true } },
        // Third increment (+1 -> 3), then decrement (-1 -> 2).
        { id: "inc-3", kind: "action", step: { click: '[data-testid="inc"]' } },
        { id: "dec-1", kind: "action", step: { click: '[data-testid="dec"]' } },
        { id: "after-dec-state", checkpoint: "after-dec", kind: "state", step: { eval: COUNTER_SNAPSHOT_EXPR } },
        // Switch step to 5, then two rapid increments (+5, +5 -> 12).
        { id: "step-5", kind: "action", step: { click: '[data-testid="step-5"]' } },
        { id: "rapid-step5-inc-1", kind: "action", step: { click: '[data-testid="inc"]' } },
        { id: "rapid-step5-inc-2", kind: "action", step: { click: '[data-testid="inc"]' } },
        { id: "after-ops-state", checkpoint: "after-ops", kind: "state", step: { eval: COUNTER_SNAPSHOT_EXPR } },
        { id: "after-ops-a11y", checkpoint: "after-ops", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("after-ops-shot", "counter-after-ops", screenshotDir));
      }
      // Reset -> 0 and empty history.
      steps.push(
        { id: "reset-click", kind: "action", step: { click: '[data-testid="reset"]' } },
        { id: "after-reset-state", checkpoint: "after-reset", kind: "state", step: { eval: COUNTER_SNAPSHOT_EXPR } },
        { id: "after-reset-a11y", checkpoint: "after-reset", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("after-reset-shot", "counter-after-reset", screenshotDir));
      }
      return steps;
    },
  },

  "conditional-counter": {
    id: "conditional-counter",
    sourceDir: "tests/aot/traces/fixtures/conditional-counter",
    unmodifiedUpstream: false,
    transport: "batch-or-control",
    milestones: ["M0", "M2", "M5", "M7"],
    description:
      "Conditional React 19 counter verifying two rapid clicks, batched functional state updates, conditional branch mount/unmount cleanup, synchronous geometry read after DOM write, focus/accessible names, React root.unmount(), pixels, and clean shutdown.",
    defaultViewport: { width: 800, height: 600, dpr: 1 },
    buildSteps({ screenshotDir = null, skipPixels = false } = {}) {
      const steps = [
        { id: "initial-state", checkpoint: "initial", kind: "state", step: { eval: CONDITIONAL_COUNTER_SNAPSHOT_EXPR } },
        { id: "initial-a11y", checkpoint: "initial", kind: "a11y", step: { a11y: true } },
      ];
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("initial-shot", "conditional-initial", screenshotDir));
      }
      // Two rapid clicks (no wait) -> count 2, mounts conditional ThresholdBanner.
      steps.push(
        { id: "rapid-inc-1", kind: "action", step: { click: '[data-testid="inc"]' } },
        { id: "rapid-inc-2", kind: "action", step: { click: '[data-testid="inc"]' } },
        { id: "after-rapid-inc-state", checkpoint: "after-rapid-inc", kind: "state", step: { eval: CONDITIONAL_COUNTER_SNAPSHOT_EXPR } },
        { id: "after-rapid-inc-a11y", checkpoint: "after-rapid-inc", kind: "a11y", step: { a11y: true } },
        // Batched functional updates (+1, +1 in one handler) -> count 4.
        { id: "batch-inc-click", kind: "action", step: { click: '[data-testid="batch-inc"]' } },
        // Mount conditional DetailsPanel and interact with its focusable button.
        { id: "open-details", kind: "action", step: { click: '[data-testid="toggle-details"]' } },
        { id: "confirm-details", kind: "action", step: { click: '[data-testid="details-confirm"]' } },
        // Synchronous DOM write (40px -> 120px) immediately followed by getBoundingClientRect().
        { id: "grow-and-measure", kind: "action", step: { click: '[data-testid="grow-and-measure"]' } },
        { id: "after-branch-and-measure-state", checkpoint: "after-branch-and-measure", kind: "state", step: { eval: CONDITIONAL_COUNTER_SNAPSHOT_EXPR } },
        { id: "after-branch-and-measure-a11y", checkpoint: "after-branch-and-measure", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("active-shot", "conditional-active", screenshotDir));
      }
      // Unmount DetailsPanel, then reset to unmount ThresholdBanner and restore BelowThresholdNotice.
      steps.push(
        { id: "close-details", kind: "action", step: { click: '[data-testid="toggle-details"]' } },
        { id: "reset-click", kind: "action", step: { click: '[data-testid="reset"]' } },
        { id: "after-reset-state", checkpoint: "after-reset", kind: "state", step: { eval: CONDITIONAL_COUNTER_SNAPSHOT_EXPR } },
        { id: "after-reset-a11y", checkpoint: "after-reset", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("reset-shot", "conditional-reset", screenshotDir));
      }
      // Full React root.unmount() via button handler.
      steps.push(
        { id: "unmount-root-click", kind: "action", step: { click: '[data-testid="unmount-root"]' } },
        { id: "after-unmount-state", checkpoint: "after-unmount", kind: "state", step: { eval: CONDITIONAL_COUNTER_SNAPSHOT_EXPR } },
        { id: "after-unmount-a11y", checkpoint: "after-unmount", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("unmounted-shot", "conditional-unmounted", screenshotDir));
      }
      return steps;
    },
  },

  "virtual-list": {
    id: "virtual-list",
    sourceDir: "apps/virtual-list",
    unmodifiedUpstream: true,
    transport: "batch-or-control",
    milestones: ["M0", "M3", "M6"],
    description:
      "Unchanged apps/virtual-list (10,000 TanStack Virtual rows): top, wheel scroll replacing every initial row, jump near end, ResizeObserver container resize, viewport resize, return to top, DOM teardown/unmount, ordered row labels/bounds/hit targets/a11y/pixels.",
    defaultViewport: { width: 800, height: 600, dpr: 1 },
    resizedViewport: { width: 640, height: 580, dpr: 1 },
    buildSteps({ screenshotDir = null, skipPixels = false, includeViewportResize = true } = {}) {
      const steps = [
        { id: "top-state", checkpoint: "top", kind: "state", step: { eval: VIRTUAL_LIST_SNAPSHOT_EXPR } },
        { id: "top-a11y", checkpoint: "top", kind: "a11y", step: { a11y: true } },
      ];
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("top-shot", "virtual-list-top", screenshotDir));
      }

      // Scroll far enough via real wheel events to replace every initially mounted row.
      // 6 steps * 320px = 1920px (48 rows > ~18 initially mounted rows).
      for (let i = 1; i <= 6; i++) {
        steps.push({ id: `wheel-down-${i}`, kind: "action", step: { wheel: [400, 300, 0, 320] } });
      }
      steps.push(
        { id: "wheel-settle", kind: "action", step: { wait: 80 } },
        { id: "scrolled-state", checkpoint: "scrolled-past-initial", kind: "state", step: { eval: VIRTUAL_LIST_SNAPSHOT_EXPR } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("scrolled-shot", "virtual-list-scrolled", screenshotDir));
      }

      // Jump near the end of the 10,000-row list (row ~9950..9999).
      steps.push(
        {
          id: "jump-near-end",
          kind: "action",
          step: {
            eval: `(() => {
              const el = document.querySelector('[data-testid="scroll-container"]');
              if (!el) throw new Error('missing scroll-container');
              el.scrollTop = 398000;
              el.dispatchEvent(new Event('scroll'));
              return Math.round(el.scrollTop);
            })()`,
          },
        },
        { id: "near-end-settle", kind: "action", step: { wait: 80 } },
        { id: "near-end-state", checkpoint: "near-end", kind: "state", step: { eval: VIRTUAL_LIST_SNAPSHOT_EXPR } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("near-end-shot", "virtual-list-near-end", screenshotDir));
      }

      // Container resize: shrink .scroller height 480px -> 240px to exercise
      // ResizeObserver and verify TanStack Virtual reduces mounted row count.
      steps.push(
        {
          id: "container-resize-shrink",
          kind: "action",
          step: {
            eval: `(() => {
              const el = document.querySelector('[data-testid="scroll-container"]');
              if (!el) throw new Error('missing scroll-container');
              el.style.height = '240px';
              return Math.round(el.getBoundingClientRect().height);
            })()`,
          },
        },
        { id: "container-resize-settle", kind: "action", step: { wait: 80 } },
        { id: "container-resized-state", checkpoint: "container-resized", kind: "state", step: { eval: VIRTUAL_LIST_SNAPSHOT_EXPR } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("container-resized-shot", "virtual-list-container-resized", screenshotDir));
      }

      // Restore container height before viewport resize / return to top.
      steps.push(
        {
          id: "container-resize-restore",
          kind: "action",
          step: {
            eval: `(() => {
              const el = document.querySelector('[data-testid="scroll-container"]');
              if (!el) throw new Error('missing scroll-container');
              el.style.height = '';
              return Math.round(el.getBoundingClientRect().height);
            })()`,
          },
        },
        { id: "container-restore-settle", kind: "action", step: { wait: 50 } },
      );

      // Live viewport resize (640x580 -> restore 800x600).
      if (includeViewportResize) {
        steps.push(
          { id: "viewport-resize-shrink", kind: "resize", viewportResize: [640, 580], step: { resize: [640, 580] } },
          { id: "viewport-resize-settle", kind: "action", step: { wait: 80 } },
          { id: "viewport-resized-state", checkpoint: "viewport-resized", kind: "state", step: { eval: VIRTUAL_LIST_SNAPSHOT_EXPR } },
        );
        if (!skipPixels && screenshotDir) {
          steps.push(shotStep("viewport-resized-shot", "virtual-list-viewport-resized", screenshotDir));
        }
        steps.push(
          { id: "viewport-resize-restore", kind: "resize", viewportResize: [800, 600], step: { resize: [800, 600] } },
          { id: "viewport-restore-settle", kind: "action", step: { wait: 50 } },
        );
      }

      // Return to top (scrollTop = 0).
      steps.push(
        {
          id: "jump-return-top",
          kind: "action",
          step: {
            eval: `(() => {
              const el = document.querySelector('[data-testid="scroll-container"]');
              if (!el) throw new Error('missing scroll-container');
              el.scrollTop = 0;
              el.dispatchEvent(new Event('scroll'));
              return Math.round(el.scrollTop);
            })()`,
          },
        },
        { id: "return-top-settle", kind: "action", step: { wait: 80 } },
        { id: "return-top-state", checkpoint: "return-to-top", kind: "state", step: { eval: VIRTUAL_LIST_SNAPSHOT_EXPR } },
        { id: "return-top-a11y", checkpoint: "return-to-top", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("return-top-shot", "virtual-list-return-top", screenshotDir));
      }

      // Unmount / clean DOM teardown of unmodified app root (no app patches).
      steps.push(
        {
          id: "unmount-dom",
          kind: "action",
          step: {
            eval: `(() => {
              if (window.__oxreactFrameTimeline) window.__oxreactFrameTimeline.stop();
              const root = document.getElementById('root');
              if (!root) throw new Error('missing #root');
              root.replaceChildren();
              return root.childElementCount;
            })()`,
          },
        },
        { id: "unmount-settle", kind: "action", step: { wait: 50 } },
        { id: "unmounted-state", checkpoint: "unmounted", kind: "state", step: { eval: VIRTUAL_LIST_SNAPSHOT_EXPR } },
        { id: "unmounted-a11y", checkpoint: "unmounted", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("unmounted-shot", "virtual-list-unmounted", screenshotDir));
      }

      return steps;
    },
  },

  "interaction-a11y": {
    id: "interaction-a11y",
    sourceDir: "tests/aot/traces/fixtures/interaction-a11y",
    unmodifiedUpstream: false,
    transport: "control",
    milestones: ["M3", "M8"],
    description:
      "Interactive accessibility & input lab covering keyboard Tab/Enter/Space/Escape navigation, focus traversal & restoration, accessible names/roles/state/relations, IME composition, text selection, event ordering across updates, first-present DOM+pixel observation, live resize RPC probe, React unmount, and clean shutdown.",
    defaultViewport: { width: 800, height: 600, dpr: 1 },
    resizedViewport: { width: 640, height: 580, dpr: 1 },
    buildSteps({ screenshotDir = null, skipPixels = false, includeViewportResize = true } = {}) {
      const steps = [
        { id: "initial-state", checkpoint: "initial", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "initial-a11y", checkpoint: "initial", kind: "a11y", step: { a11y: true } },
      ];
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("initial-shot", "interaction-initial", screenshotDir));
      }

      // 1. Pointer click event ordering + aria-pressed + React commit/effect order.
      steps.push(
        { id: "click-pin", kind: "action", step: { click: '[data-testid="toggle-press"]' } },
        { id: "after-pin-state", checkpoint: "after-pin", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "after-pin-a11y", checkpoint: "after-pin", kind: "a11y", step: { a11y: true } },
      );

      // 2. Keyboard Tab -> Show details -> Enter opens disclosure (aria-expanded/controls/details).
      steps.push(
        { id: "tab-to-disclosure", kind: "action", step: { key: "Tab" } },
        { id: "enter-open-disclosure", kind: "action", step: { key: "Enter" } },
        { id: "after-disclosure-open-state", checkpoint: "after-disclosure-open", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "after-disclosure-open-a11y", checkpoint: "after-disclosure-open", kind: "a11y", step: { a11y: true } },
      );

      // 3. Tab past flip-banner (skipping disabled submit) into disclosure-close, then Escape restores focus.
      steps.push(
        { id: "tab-to-flip", kind: "action", step: { key: "Tab" } },
        { id: "tab-to-close", kind: "action", step: { key: "Tab" } },
        { id: "escape-close-disclosure", kind: "action", step: { key: "Escape" } },
        { id: "after-escape-state", checkpoint: "after-escape", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "after-escape-a11y", checkpoint: "after-escape", kind: "a11y", step: { a11y: true } },
      );

      // 4. First-present observation immediately after flipping banner (#e2e8f0 -> #16a34a).
      const firstPresentShot =
        !skipPixels && screenshotDir
          ? path.join(screenshotDir, "interaction-first-present.png")
          : undefined;
      steps.push(
        { id: "click-flip-banner", kind: "action", step: { click: '[data-testid="flip-banner"]' } },
        {
          id: "first-present-banner",
          checkpoint: "first-present",
          kind: "firstPresent",
          screenshotName: firstPresentShot ? "interaction-first-present" : undefined,
          step: {
            firstPresent: {
              label: "banner-flip",
              eval: INTERACTION_FIRST_PRESENT_EXPR,
              ...(firstPresentShot ? { screenshot: firstPresentShot } : {}),
            },
          },
        },
      );

      // 5. Checkbox Space-key activation enabling previously disabled Apply changes button.
      steps.push(
        { id: "focus-agree", kind: "action", step: { eval: `(() => { document.querySelector('[data-testid="agree-checkbox"]').focus(); return document.activeElement?.id ?? null; })()` } },
        { id: "space-agree", kind: "action", step: { key: " " } },
        { id: "after-agree-state", checkpoint: "after-agree", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "after-agree-a11y", checkpoint: "after-agree", kind: "a11y", step: { a11y: true } },
      );

      // 6. Keyboard typing + aria-invalid validation + Shift+ArrowLeft input selection.
      steps.push(
        { id: "click-name-input", kind: "action", step: { click: '[data-testid="name-input"]' } },
        { id: "type-short-name", kind: "action", step: { type: "A" } },
        { id: "tab-blur-name", kind: "action", step: { key: "Tab" } },
        { id: "after-invalid-name-state", checkpoint: "after-invalid-name", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "after-invalid-name-a11y", checkpoint: "after-invalid-name", kind: "a11y", step: { a11y: true } },
        { id: "refocus-name", kind: "action", step: { click: '[data-testid="name-input"]' } },
        { id: "end-name", kind: "action", step: { key: "End" } },
        { id: "type-valid-name", kind: "action", step: { type: "da" } },
        { id: "select-last-char", kind: "action", step: { key: { key: "ArrowLeft", shift: true } } },
        { id: "after-valid-name-state", checkpoint: "after-valid-name", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "after-valid-name-a11y", checkpoint: "after-valid-name", kind: "a11y", step: { a11y: true } },
      );

      // 7. Real IME composition (preedit -> commit -> preedit -> end) + event ordering.
      steps.push(
        { id: "click-ime-input", kind: "action", step: { click: '[data-testid="ime-input"]' } },
        { id: "clear-log-before-ime", kind: "action", step: { eval: `(() => { window.__clearInteractionLog?.(); return true; })()` } },
        { id: "ime-preedit-1", kind: "action", step: { ime: { kind: "preedit", text: "に" } } },
        { id: "during-ime-state", checkpoint: "during-ime", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "ime-commit", kind: "action", step: { ime: { kind: "commit", text: "日本" } } },
        { id: "ime-preedit-2", kind: "action", step: { ime: { kind: "preedit", text: "仮" } } },
        { id: "ime-end", kind: "action", step: { ime: { kind: "end", text: "" } } },
        { id: "after-ime-state", checkpoint: "after-ime", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
      );

      // 8. ContentEditable DOM Selection + selectionchange + focus ordering.
      steps.push(
        { id: "clear-log-before-sel", kind: "action", step: { eval: `(() => { window.__clearInteractionLog?.(); return true; })()` } },
        {
          id: "select-rich-word",
          kind: "action",
          step: {
            eval: `(() => {
              const ed = document.querySelector('[data-testid="rich-editor"]');
              ed.focus();
              const sel = window.getSelection();
              sel.setBaseAndExtent(ed.firstChild, 6, ed.firstChild, 10);
              return sel.toString();
            })()`,
          },
        },
        { id: "after-selection-wait", kind: "action", step: { wait: 40 } },
        { id: "after-selection-state", checkpoint: "after-selection", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("active-shot", "interaction-active", screenshotDir));
      }

      // 9. Live viewport resize RPC probe (640x580 -> 800x600).
      if (includeViewportResize) {
        steps.push(
          { id: "viewport-resize-shrink", kind: "resize", viewportResize: [640, 580], step: { resize: [640, 580] } },
          { id: "viewport-resize-wait", kind: "action", step: { wait: 50 } },
          { id: "viewport-resized-state", checkpoint: "viewport-resized", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
          { id: "viewport-resize-restore", kind: "resize", viewportResize: [800, 600], step: { resize: [800, 600] } },
          { id: "viewport-restore-wait", kind: "action", step: { wait: 50 } },
        );
      }

      // 10. Clean React root.unmount() + cleanup verification.
      steps.push(
        { id: "unmount-root-click", kind: "action", step: { click: '[data-testid="unmount-root"]' } },
        { id: "after-unmount-state", checkpoint: "after-unmount", kind: "state", step: { eval: INTERACTION_A11Y_SNAPSHOT_EXPR } },
        { id: "after-unmount-a11y", checkpoint: "after-unmount", kind: "a11y", step: { a11y: true } },
      );
      if (!skipPixels && screenshotDir) {
        steps.push(shotStep("unmounted-shot", "interaction-unmounted", screenshotDir));
      }

      return steps;
    },
  },
});

export const FIXTURE_IDS = Object.freeze(Object.keys(FIXTURE_SPECS));
