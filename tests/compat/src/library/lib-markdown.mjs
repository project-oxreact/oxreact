// SPDX-License-Identifier: MIT
// apps/lib-markdown: marked turns textarea input into HTML, DOMPurify
// sanitizes it, and React inserts it with dangerouslySetInnerHTML. Checks
// the sanitized markup (an XSS and mXSS payload must be stripped exactly as
// in Chromium), tables, code blocks, nested lists and live typing.

import assert from "node:assert/strict";
import { blurActive, createRecorder, probeStyles } from "../scripts/library-helpers.mjs";

const P = '[data-testid="preview"]';
const all = (selector) => selector.split(",").map((part) => `${P} ${part.trim()}`).join(", ");

async function snapshot(driver) {
  const page = await driver.eval(`(() => {
    const preview = document.querySelector(${JSON.stringify(P)});
    return {
      html: preview.innerHTML,
      blocks: Array.from(preview.children, (el) => el.localName),
      editorLength: document.querySelector('[data-testid="editor"]').value.length,
      removed: document.querySelector('[data-testid="removed"]').textContent,
      xss: window.__xss ?? null,
    };
  })()`);
  const styles = await probeStyles(driver, {
    blocks: { selector: `${P} > *`, all: true, props: ["display", "margin-bottom"] },
    headings: { selector: all("h1, h2, h3"), all: true, props: ["font-size", "font-weight", "margin-top", "line-height"] },
    lists: { selector: all("ul, ol"), all: true, props: ["list-style-type", "padding-left", "margin-bottom"] },
    items: { selector: all("li"), all: true, props: ["display", "list-style-position"] },
    cells: { selector: all("th, td"), all: true, props: ["text-align", "font-weight", "vertical-align", "background-color"] },
    code: { selector: all("code"), all: true, props: ["font-family", "font-size", "background-color", "white-space"] },
    pre: { selector: all("pre"), all: true, props: ["background-color", "color", "white-space", "font-family"] },
    quote: {
      selector: all("blockquote"),
      all: true,
      props: ["border-left-width", "border-left-style", "border-left-color", "padding-left", "margin-left", "color"],
    },
    links: { selector: all("a"), all: true, props: ["color", "text-decoration-line", "cursor"] },
    inline: { selector: all("strong, em, b, u"), all: true, props: ["font-weight", "font-style", "text-decoration-line"] },
    styled: { selector: all("p[style]"), all: true, props: ["color"] },
    svg: { selector: all("svg, circle"), all: true, props: ["display", "fill"] },
    buttons: { selector: all("button"), all: true, props: ["display", "font-size"] },
  });
  return { ...page, styles };
}

async function run(driver, { screenshotDir = null } = {}) {
  const { checkpoints, screenshots, record, snap } = createRecorder(driver, { screenshotDir, snapshot });

  await driver.waitForSelector(`${P} table`);
  await driver.waitForIdle();

  const sample = await record("sample");
  assert.deepEqual(sample.blocks, ["h1", "p", "ul", "table", "pre", "blockquote"]);
  assert.equal(sample.removed, "Sanitizer removed nothing");
  assert.equal(sample.styles.cells.length, 9);
  await snap("markdown-sample");

  // The payload: scripts, handlers, javascript: URLs, an iframe and an mXSS
  // vector. DOMPurify's verdict depends on how the DOM parses each piece.
  await driver.click('[data-testid="load-payload"]');
  await driver.waitForIdle();
  const payload = await record("payload");
  assert.equal(payload.xss, null);
  assert.doesNotMatch(payload.html, /<script|<iframe|onmouseover|onload|onclick|javascript:/i);
  assert.match(payload.removed, /^Sanitizer removed \d+: /);

  // Hover the bold text and click the link whose javascript: URL was removed.
  const bold = await driver.queryRect(`${P} b`);
  await driver.move(bold.x + bold.width / 2, bold.y + bold.height / 2);
  await driver.click(`${P} a`);
  await driver.click(`${P} p[style]`);
  await driver.waitForIdle();
  const poked = await record("payload-poked");
  assert.equal(poked.xss, null, "no stripped handler ran");
  await snap("markdown-payload");

  // Live typing: clear, then write markdown and inline HTML key by key.
  await driver.click('[data-testid="clear"]');
  await driver.waitForIdle();
  await driver.click('[data-testid="editor"]');
  await driver.type("### Typed live");
  await driver.press("Enter");
  await driver.press("Enter");
  await driver.type("1. **bold** item");
  await driver.press("Enter");
  await driver.type("2. `code` item");
  await driver.press("Enter");
  await driver.press("Enter");
  await driver.type('<u onclick="__xss=10">kept</u>');
  await driver.waitForIdle();
  await blurActive(driver);
  await driver.click(`${P} u`);
  await driver.waitForIdle();
  const typed = await record("typed");
  assert.deepEqual(typed.blocks, ["h3", "ol", "p"]);
  assert.equal(typed.xss, null);
  assert.equal(typed.removed, "Sanitizer removed 1: u@onclick");
  await snap("markdown-typed");

  // Back to the sample: the same markup as at start.
  await driver.click('[data-testid="load-sample"]');
  await driver.waitForIdle();
  const again = await record("sample-again");
  assert.equal(again.html, sample.html);

  return { checkpoints, screenshots };
}

export default {
  name: "lib-markdown",
  dir: "apps/lib-markdown",
  libraries: ["marked", "dompurify"],
  script: run,
};
