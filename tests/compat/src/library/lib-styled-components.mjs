// SPDX-License-Identifier: MIT
// apps/lib-styled-components: styled-components 6 in a production build,
// where it inserts every rule with CSSStyleSheet.insertRule. Checks styled
// elements, attrs (including an attrs chain), transient props,
// createGlobalStyle and ThemeProvider, and new rules inserted as tags are
// added.

import assert from "node:assert/strict";
import { blurActive, createRecorder, probeStyles } from "../scripts/library-helpers.mjs";

const BUTTON = ["background-color", "color", "border-top-color", "border-top-style", "border-top-left-radius", "padding-left", "font-weight"];

async function snapshot(driver) {
  const page = await driver.eval(`(() => {
    const el = (id) => document.querySelector('[data-testid="' + id + '"]');
    const attrs = (node, names) => Object.fromEntries(names.map((name) => [name, node.getAttribute(name)]));
    return {
      sheets: Array.from(document.querySelectorAll("style[data-styled]"), (style) => ({
        active: style.getAttribute("data-styled"),
        version: style.getAttribute("data-styled-version"),
        text: style.textContent.length,
        rules: style.sheet ? style.sheet.cssRules.length : null,
      })),
      count: el("tag-count").textContent,
      tags: Array.from(el("tags").children, (li) => li.firstChild.textContent),
      value: el("input").value,
      attrs: {
        add: attrs(el("add"), ["type"]),
        toggle: attrs(el("toggle-theme"), ["type"]),
        input: attrs(el("input"), ["type", "placeholder", "spellcheck", "autocomplete", "aria-invalid"]),
      },
      classes: {
        add: el("add").className,
        input: el("input").className,
        tags: Array.from(el("tags").children, (li) => li.className),
      },
    };
  })()`);
  const styles = await probeStyles(driver, {
    body: { selector: "body", props: ["background-color", "color", "margin-top"] },
    panel: { selector: '[data-testid="tags-panel"]', props: ["background-color", "border-top-color", "border-top-left-radius"] },
    add: { selector: '[data-testid="add"]', props: BUTTON },
    toggle: { selector: '[data-testid="toggle-variant"]', props: BUTTON },
    input: { selector: '[data-testid="input"]', props: ["border-top-color", "background-color", "color", "padding-left"] },
    tags: {
      selector: '[data-testid="tags"] > li',
      all: true,
      props: ["display", "background-color", "color", "border-top-left-radius", "padding-left"],
    },
    // Sizes come from the rects: used px values from flex layout carry f32
    // noise in Strange Quark (17.999998px for width: 18px).
    remove: { selector: '[data-testid="tags"] button', props: ["background-color", "border-top-left-radius"] },
  });
  return { ...page, styles };
}

async function run(driver, { screenshotDir = null } = {}) {
  const { checkpoints, screenshots, record, snap } = createRecorder(driver, { screenshotDir, snapshot });

  await driver.waitForSelector('[data-testid="tags"]');
  await driver.waitForIdle();

  const initial = await record("initial");
  assert.deepEqual(initial.tags, ["react", "css"]);
  assert.equal(initial.attrs.add.type, "submit", "the attrs chain overrides type");
  assert.equal(initial.attrs.toggle.type, "button");
  assert.equal(initial.sheets.length, 1);
  assert.equal(initial.sheets[0].text, 0, "production builds insert rules through the CSSOM");
  assert.ok(initial.sheets[0].rules > 0);
  await snap("styled-light");

  // An empty submit: a props-driven border colour inserts a new rule.
  await driver.click('[data-testid="add"]');
  await driver.waitForIdle();
  const invalid = await record("invalid");
  assert.equal(invalid.attrs.input["aria-invalid"], "true");
  assert.equal(invalid.styles.input.style["border-top-color"], "rgb(220, 38, 38)");

  // Enter submits the form; the new tag's hue is a new rule.
  await driver.click('[data-testid="input"]');
  await driver.type("vite");
  await driver.press("Enter");
  await driver.waitForIdle();
  const entered = await record("tag-entered");
  assert.deepEqual(entered.tags, ["react", "css", "vite"]);
  assert.equal(entered.value, "");
  assert.ok(entered.sheets[0].rules > invalid.sheets[0].rules);

  await driver.type("squark");
  await driver.click('[data-testid="add"]');
  await driver.waitForIdle();
  await blurActive(driver);
  await driver.waitForIdle();
  const clicked = await record("tag-clicked");
  assert.deepEqual(clicked.tags, ["react", "css", "vite", "squark"]);
  await snap("styled-tags");

  // Transient prop: the Add button switches to the outline variant.
  await driver.click('[data-testid="toggle-variant"]');
  await driver.waitForIdle();
  const outline = await record("variant-outline");
  assert.equal(outline.styles.add.style["border-top-style"], "dashed");

  // ThemeProvider and createGlobalStyle: body and every themed rule change.
  await driver.click('[data-testid="toggle-theme"]');
  await driver.waitForIdle();
  const dark = await record("theme-dark");
  assert.equal(dark.styles.body.style["background-color"], "rgb(4, 47, 46)");

  await driver.click('[data-testid="remove-css"]');
  await driver.waitForIdle();
  const removed = await record("tag-removed");
  assert.deepEqual(removed.tags, ["react", "vite", "squark"]);
  await snap("styled-dark");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-styled-components",
  dir: "apps/lib-styled-components",
  libraries: ["styled-components"],
  script: run,
};
