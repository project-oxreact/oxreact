// SPDX-License-Identifier: MIT
// Small helpers the library app scripts share. Everything here goes through
// the AppDriver contract, so it runs unchanged on ChromiumDriver and
// SquarkDriver.

import path from "node:path";

/**
 * Collects checkpoints and screenshots. `snapshot(driver)` returns the DOM
 * state one checkpoint records; it must be plain JSON.
 */
export function createRecorder(driver, { screenshotDir = null, snapshot }) {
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
    /**
     * Takes a screenshot. By default it first parks the pointer in a corner
     * and drops focus, so neither a hover style nor a caret depends on where
     * the last interaction ended; pass `park: false` or `blur: false` where
     * moving the pointer or blurring would change what the app shows.
     */
    async snap(name, { park = true, blur = true } = {}) {
      if (!screenshotDir) return;
      if (park) await driver.move(1, 1);
      if (blur) {
        await driver.eval(
          "document.activeElement && document.activeElement !== document.body ? (document.activeElement.blur(), true) : false",
        );
      }
      await driver.waitForIdle();
      const file = path.join(screenshotDir, `${name}.png`);
      await driver.screenshot(file);
      screenshots[name] = file;
    },
  };
}

/** Polls `expr` (a JavaScript expression) until it evaluates truthy. */
export async function waitFor(driver, expr, { timeoutMs = 10_000, what = expr } = {}) {
  const deadline = Date.now() + timeoutMs;
  while (true) {
    if (await driver.eval(`!!(${expr})`)) return;
    if (Date.now() >= deadline) throw new Error(`Timed out after ${timeoutMs}ms waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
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

/** Text of every element matching `selector`, trimmed, in document order. */
export function textsOf(driver, selector) {
  return driver.eval(
    `Array.from(document.querySelectorAll(${JSON.stringify(selector)}), (el) => el.textContent.replace(/\\s+/g, " ").trim())`,
  );
}

/** Trimmed text of the first element matching `selector`, or null. */
export async function textOf(driver, selector) {
  const text = await driver.queryText(selector);
  return text === null ? null : text.replace(/\s+/g, " ").trim();
}
