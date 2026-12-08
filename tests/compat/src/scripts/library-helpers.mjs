// SPDX-License-Identifier: MIT
// Helpers shared by the library compat scripts in ../library/ and the
// workbench script. They use only the AppDriver contract, so a script runs
// unchanged on ChromiumDriver and OxreactDriver.

import path from "node:path";

/**
 * Computed styles and rects for each entry of `spec`, read in the page in one
 * evaluation: `{ key: { selector, props, all? } }`. A rect is
 * `[x, y, width, height]` rounded to whole pixels, since layout units differ
 * below a pixel between engines. With `all`, every match is read.
 */
export async function probeStyles(driver, spec) {
  return driver.eval(`(() => {
    const spec = ${JSON.stringify(spec)};
    const read = (el, props) => {
      const style = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      return {
        rect: [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)],
        style: Object.fromEntries(props.map((p) => [p, style.getPropertyValue(p)])),
      };
    };
    const out = {};
    for (const [key, { selector, props = [], all = false }] of Object.entries(spec)) {
      if (all) {
        out[key] = Array.from(document.querySelectorAll(selector), (el) => read(el, props));
      } else {
        const el = document.querySelector(selector);
        out[key] = el ? read(el, props) : null;
      }
    }
    return out;
  })()`);
}

/** Polls `expr` in the page until it is truthy, and returns its value. */
export async function waitForExpr(driver, expr, { timeoutMs = 10_000, intervalMs = 50, what = expr } = {}) {
  const deadline = Date.now() + timeoutMs;
  while (true) {
    const value = await driver.eval(expr);
    if (value) return value;
    if (Date.now() >= deadline) throw new Error(`Timed out after ${timeoutMs}ms waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, intervalMs));
  }
}

/**
 * Waits until no web font is loading and two frames have passed with the
 * set still loaded, so text is laid out in its final faces.
 */
export async function waitForFonts(driver, { timeoutMs = 15_000 } = {}) {
  const loaded = `(() => !document.fonts || document.fonts.status === "loaded")()`;
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    await waitForExpr(driver, loaded, { timeoutMs: Math.max(1, deadline - Date.now()), what: "fonts to load" });
    await driver.waitForIdle(2);
    if (await driver.eval(loaded)) return;
  }
}

/** Blurs the focused element so no caret or focus ring lands in a screenshot. */
export async function blurActive(driver) {
  await driver.eval(`(() => { document.activeElement?.blur?.(); return true; })()`);
}

/**
 * Collects checkpoints and screenshots the way compare-apps.mjs expects:
 * `record(name)` stores `snapshot(driver)`, which must be plain JSON, under
 * `name`; `snap(name)` writes `<screenshotDir>/<name>.png`.
 *
 * With `settle`, each screenshot first parks the pointer in a corner, drops
 * focus and waits for the frame, so neither a hover style nor a caret
 * depends on where the last interaction ended. A call can opt out with
 * `snap(name, { park: false })` or `{ blur: false }` where moving the pointer
 * or blurring would change what the app shows.
 */
export function createRecorder(driver, { screenshotDir = null, snapshot, settle = false }) {
  const checkpoints = [];
  const screenshots = {};
  return {
    checkpoints,
    screenshots,
    async record(name) {
      const state = await snapshot(driver);
      checkpoints.push({ name, state });
      return state;
    },
    async snap(name, { park = settle, blur = settle } = {}) {
      if (!screenshotDir) return;
      if (park) await driver.move(1, 1);
      if (blur) await blurActive(driver);
      if (settle) await driver.waitForIdle();
      const file = path.join(screenshotDir, `${name}.png`);
      await driver.screenshot(file);
      screenshots[name] = file;
    },
  };
}

/** Polls `expr` (a JavaScript expression) until it evaluates truthy. */
export async function waitFor(driver, expr, { timeoutMs = 10_000, what = expr } = {}) {
  await waitForExpr(driver, `!!(${expr})`, { timeoutMs, intervalMs: 25, what });
}

/**
 * Selects an option of a `<select>` the way Playwright's selectOption does:
 * sets the value, then dispatches bubbling `input` and `change` events.
 */
export async function selectOption(driver, selector, value) {
  const ok = await driver.eval(`(() => {
    const select = document.querySelector(${JSON.stringify(selector)});
    if (!select) return false;
    select.value = ${JSON.stringify(value)};
    select.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    select.dispatchEvent(new Event("change", { bubbles: true }));
    return select.value === ${JSON.stringify(value)};
  })()`);
  if (!ok) throw new Error(`could not select ${value} in ${selector}`);
}
