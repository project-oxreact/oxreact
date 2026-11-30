// SPDX-License-Identifier: MIT
// apps/lib-css-modules: Vite-compiled CSS Modules. Checks hashed class names,
// `composes` (local and from another module), `:global` selectors and a
// theme switched by toggling classes, through computed styles and rects.

import assert from "node:assert/strict";
import { createRecorder, probeStyles } from "../scripts/library-helpers.mjs";

const BOX = ["background-color", "color", "border-top-color", "border-top-left-radius", "box-shadow"];

async function snapshot(driver) {
  const classes = await driver.eval(`(() => {
    const cls = (sel) => document.querySelector(sel)?.className ?? null;
    return {
      shell: cls('[data-testid="shell"]'),
      card: cls('[data-testid="card-alpha"]'),
      selected: cls('[data-testid="card-beta"]'),
      primary: cls('[data-testid="toggle-compact"]'),
      danger: cls('[data-testid="toggle-paused"]'),
      ghost: cls('[data-testid="toggle-theme"]'),
      body: document.body.className,
    };
  })()`);
  const status = (await driver.queryText('[data-testid="status"]'))?.trim() ?? null;
  const styles = await probeStyles(driver, {
    shell: { selector: '[data-testid="shell"]', props: ["background-color", "color", "--accent", "padding-left"] },
    cards: {
      selector: '[data-testid^="card-"]',
      all: true,
      props: [...BOX, "padding-top", "padding-left", "outline-style", "outline-color", "outline-offset"],
    },
    cardBody: { selector: '[data-testid="card-alpha"] p', props: ["display", "color", "font-size", "line-height"] },
    badge: { selector: '[data-testid="card-gamma"] span', props: ["background-color", "font-weight", "border-top-left-radius"] },
    primary: { selector: '[data-testid="toggle-compact"]', props: [...BOX, "padding-left", "font-weight"] },
    danger: { selector: '[data-testid="toggle-paused"]', props: BOX },
    ghost: { selector: '[data-testid="toggle-theme"]', props: [...BOX, "border-top-width"] },
    status: { selector: '[data-testid="status"]', props: ["color", "font-style", "font-size"] },
  });
  return { classes, status, styles };
}

async function run(driver, { screenshotDir = null } = {}) {
  const { checkpoints, screenshots, record, snap } = createRecorder(driver, { screenshotDir, snapshot });

  await driver.waitForSelector('[data-testid="shell"]');
  await driver.waitForIdle();

  const initial = await record("initial");
  assert.match(initial.classes.card, /^_card_\S+ _surface_\S+ _raised_\S+$/, "card composes surface and raised");
  assert.match(initial.classes.danger, /^_danger_\S+ _base_\S+ _raised_\S+$/, "danger composes base and raised");
  assert.equal(initial.styles.shell.style["background-color"], "rgb(248, 250, 252)");
  assert.equal(initial.styles.cards.length, 3);
  await snap("css-modules-light");

  // Select a card: a second local class adds an outline.
  await driver.click('[data-testid="card-beta"]');
  await driver.waitForIdle();
  const selected = await record("card-selected");
  assert.equal(selected.status, "Light / comfortable / beta selected");
  assert.equal(selected.styles.cards[1].style["outline-style"], "solid");

  // Theme switch: the global class on the module's root swaps every custom property.
  await driver.click('[data-testid="toggle-theme"]');
  await driver.waitForIdle();
  const dark = await record("theme-dark");
  assert.match(dark.classes.shell, /\btheme-dark\b/);
  assert.equal(dark.styles.shell.style["background-color"], "rgb(15, 23, 42)");
  assert.equal(dark.styles.badge.style["font-weight"], "700");
  await snap("css-modules-dark");

  // Compact: a local class on the root restyles descendants and hides card bodies.
  await driver.click('[data-testid="toggle-compact"]');
  await driver.waitForIdle();
  const compact = await record("compact");
  assert.equal(compact.styles.cardBody.style.display, "none");

  // Pause: the app toggles a global class on <body> through classList.
  await driver.click('[data-testid="toggle-paused"]');
  await driver.waitForIdle();
  const paused = await record("paused");
  assert.equal(paused.classes.body, "is-paused");
  assert.equal(paused.styles.status.style["font-style"], "italic");
  await snap("css-modules-compact-paused");

  // Back to light and comfortable, selection cleared, unpaused.
  await driver.click('[data-testid="toggle-theme"]');
  await driver.click('[data-testid="toggle-compact"]');
  await driver.click('[data-testid="toggle-paused"]');
  await driver.click('[data-testid="clear"]');
  await driver.waitForIdle();
  const reset = await record("reset");
  assert.equal(reset.status, "Light / comfortable / nothing selected");
  assert.deepEqual(reset.styles, initial.styles);

  return { checkpoints, screenshots };
}

export default {
  name: "lib-css-modules",
  dir: "apps/lib-css-modules",
  libraries: ["vite"],
  script: run,
};
