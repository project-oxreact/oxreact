// SPDX-License-Identifier: MIT
// apps/lib-emotion: @emotion/react and @emotion/styled in a production
// build, where emotion inserts every rule with CSSStyleSheet.insertRule.
// Checks the css prop, styled components with props, a Global style, a
// theme switch through ThemeProvider and a keyframes animation that is
// captured only after its animationend.

import assert from "node:assert/strict";
import { createRecorder, probeStyles, waitForExpr } from "../scripts/library-helpers.mjs";

const BUTTON = ["background-color", "color", "border-top-color", "border-top-left-radius", "padding-top", "padding-left", "font-size", "font-weight"];

async function snapshot(driver) {
  const page = await driver.eval(`(() => {
    const text = (sel) => document.querySelector(sel)?.textContent ?? null;
    return {
      sheets: Array.from(document.querySelectorAll("style[data-emotion]"), (style) => ({
        key: style.getAttribute("data-emotion"),
        text: style.textContent.length,
        rules: style.sheet ? style.sheet.cssRules.length : null,
      })),
      classes: {
        primary: document.querySelector('[data-testid="sample-primary"]').className,
        fill: document.querySelector('[data-testid="fill"]').className,
        card: document.querySelector('[data-testid="buttons-card"]').className,
      },
      pressed: Array.from(document.querySelectorAll("[aria-pressed]"), (el) => el.getAttribute("aria-pressed")),
      progress: text('[data-testid="progress-label"]'),
      toast: document.querySelector('[data-testid="toast"]')?.dataset.state ?? null,
      sizeAttr: document.querySelector('[data-testid="sample-primary"]').getAttribute("size"),
    };
  })()`);
  const styles = await probeStyles(driver, {
    body: { selector: "body", props: ["background-color", "color", "margin-top"] },
    primary: { selector: '[data-testid="sample-primary"]', props: BUTTON },
    neutral: { selector: '[data-testid="sample-neutral"]', props: BUTTON },
    card: {
      selector: '[data-testid="buttons-card"]',
      props: ["background-color", "border-top-color", "border-top-left-radius", "box-shadow", "padding-left"],
    },
    heading: { selector: '[data-testid="buttons-card"] h2', props: ["font-size", "margin-bottom"] },
    // The rect carries the fill's width: getComputedStyle's used width is
    // snapped to 1/64 px in Chromium but not in Strange Quark.
    fill: { selector: '[data-testid="fill"]', props: ["background-color", "height"] },
    toast: {
      selector: '[data-testid="toast"]',
      props: ["opacity", "transform", "position", "background-color", "color", "animation-name", "animation-duration", "animation-fill-mode"],
    },
  });
  return { ...page, styles };
}

async function run(driver, { screenshotDir = null } = {}) {
  const { checkpoints, screenshots, record, snap } = createRecorder(driver, { screenshotDir, snapshot });

  await driver.waitForSelector('[data-testid="sample-primary"]');
  await driver.waitForIdle();

  const initial = await record("initial");
  assert.equal(initial.styles.body.style["background-color"], "rgb(245, 243, 255)");
  assert.equal(initial.styles.primary.style["font-size"], "14px");
  assert.equal(initial.sizeAttr, null, "shouldForwardProp keeps size off the DOM");
  assert.ok(initial.sheets.length >= 2, "emotion keeps a cache sheet and a Global sheet");
  await snap("emotion-light");

  // Props: a new size inserts new rules for both sample buttons.
  await driver.click('[data-testid="size-lg"]');
  await driver.waitForIdle();
  const large = await record("size-lg");
  assert.equal(large.styles.primary.style["font-size"], "16px");

  // A width per value: each click inserts one more rule.
  for (let i = 0; i < 3; i++) await driver.click('[data-testid="more"]');
  await driver.waitForIdle();
  const progressed = await record("progress-60");
  assert.equal(progressed.progress, "Progress 60%");

  // ThemeProvider: every themed rule and the Global body style change.
  await driver.click('[data-testid="toggle-theme"]');
  await driver.waitForIdle();
  const dark = await record("theme-dark");
  assert.equal(dark.styles.body.style["background-color"], "rgb(30, 27, 75)");
  await snap("emotion-dark");

  // keyframes: wait for animationend, then capture the settled toast.
  await driver.click('[data-testid="notify"]');
  await waitForExpr(driver, `document.querySelector('[data-testid="toast"]')?.dataset.state === "settled"`, {
    what: "the toast's animationend",
  });
  await driver.waitForIdle();
  const toast = await record("toast-settled");
  assert.equal(toast.styles.toast.style.opacity, "1");
  await snap("emotion-toast");

  await driver.click('[data-testid="dismiss"]');
  await driver.click('[data-testid="toggle-theme"]');
  await driver.click('[data-testid="size-sm"]');
  await driver.waitForIdle();
  const final = await record("final");
  assert.equal(final.toast, null);
  assert.equal(final.styles.primary.style["font-size"], "12px");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-emotion",
  dir: "apps/lib-emotion",
  libraries: ["@emotion/react", "@emotion/styled"],
  script: run,
};
