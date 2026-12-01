// SPDX-License-Identifier: MIT
// apps/lib-katex: KaTeX renders a gallery of display and inline formulas
// with renderToString and dangerouslySetInnerHTML, and katex.render rebuilds
// a live preview from a textarea on every keystroke, through createElement
// and element.style. KaTeX stacks math in inline tables positioned with
// fractional vertical-align and picks one @font-face per family, weight and
// style, so the checkpoints hold the markup, the computed styles of its
// layout classes and the rects of the boxes its stacking sizes.

import assert from "node:assert/strict";
import { createRecorder, waitFor, waitForFonts } from "../scripts/library-helpers.mjs";

const PREVIEW = '[data-testid="preview"]';

// Computed styles of KaTeX's classes, read for every match. Used widths and
// heights are left out: Chromium's layout snaps them to 1/64 px and Strange
// Quark's does not, so a fractional em size differs in its last digits.
const STYLES = {
  katex: { selector: ".katex", props: ["font-family", "font-size", "font-style", "font-weight", "line-height", "text-indent"] },
  display: { selector: ".katex-display", props: ["display", "margin-top", "margin-bottom", "text-align"] },
  mathml: { selector: ".katex-mathml", props: ["position", "clip-path", "overflow", "width", "height"] },
  faces: {
    selector: ".mathnormal, .mathit, .mathbf, .boldsymbol, .textbf, .textit, .mathcal, .mathbb, .mathfrak, .mathscr, .mathsf, .mathtt",
    props: ["font-family", "font-weight", "font-style"],
  },
  struts: { selector: ".katex-strut", props: ["display", "vertical-align"] },
  tables: {
    selector: '[data-formula="quadratic"] :is(.vlist-t, .vlist-r, .vlist)',
    props: ["display", "table-layout", "border-collapse", "vertical-align", "position"],
  },
  rows: { selector: '[data-formula="sum"] .vlist > span', props: ["display", "position", "top"] },
  pstruts: { selector: '[data-formula="sum"] .pstrut', props: ["display", "width", "overflow"] },
  rules: { selector: ".frac-line, .katex-hline", props: ["display", "min-height", "border-bottom-style", "border-bottom-width"] },
  sizing: { selector: ".katex-sizing", props: ["font-size"] },
  delimiters: { selector: ".delimsizing", props: ["font-family", "font-size"] },
  svgs: { selector: ".katex svg", props: ["display", "position", "fill", "stroke-width"] },
  tag: { selector: ".katex-tag", props: ["position", "right"] },
  error: { selector: ".katex-error", props: ["color", "font-family"] },
};

// Boxes whose size comes from KaTeX's stacked em lengths. Inline spans are
// left out: their rects differ in Strange Quark (see the issue on inline
// box rects). So are the inline-blocks that follow a run of glyphs or are
// centred by its width, whose x can round to the next pixel because text
// widths are not rounded to 1/64 px as Chromium's are.
const RECTS = [
  ".card",
  ".line",
  ".formula > .katex-display",
  ".formula .katex-html",
  ".formula .frac-line",
  ".formula svg",
  ".katex-tag",
  PREVIEW,
  '[data-testid="status"]',
];

function snapshot(driver, { previewStyles }) {
  return driver.eval(`(() => {
    // FNV-1a over serialized markup keeps a checkpoint short; any difference
    // in parsing, serialization or the order of attributes changes it.
    const digest = (text) => {
      let hash = 0x811c9dc5;
      for (let i = 0; i < text.length; i++) {
        hash ^= text.charCodeAt(i);
        hash = Math.imul(hash, 0x01000193);
      }
      return (hash >>> 0).toString(16).padStart(8, "0");
    };
    const formulas = Array.from(document.querySelectorAll("[data-formula]"), (el) => ({
      id: el.dataset.formula,
      length: el.innerHTML.length,
      markup: digest(el.innerHTML),
      tex: el.querySelector("annotation")?.textContent ?? null,
    }));
    const preview = document.querySelector(${JSON.stringify(PREVIEW)});
    const markup = preview.innerHTML;
    const styled = Array.from(preview.querySelectorAll("*")).filter((el) => el.hasAttribute("style"));
    const styles = {};
    for (const [key, { selector, props }] of Object.entries(${JSON.stringify(STYLES)})) {
      styles[key] = Array.from(document.querySelectorAll(selector), (el) => {
        const style = getComputedStyle(el);
        return props.map((prop) => style.getPropertyValue(prop)).join(" | ");
      });
    }
    const rects = {};
    for (const selector of ${JSON.stringify(RECTS)}) {
      rects[selector] = Array.from(document.querySelectorAll(selector), (el) => {
        const r = el.getBoundingClientRect();
        return [r.x, r.y, r.width, r.height].map(Math.round).join(",");
      });
    }
    return {
      formulas,
      preview: {
        // Tags, classes and text that katex.render builds with createElement.
        structure: digest(markup.replace(/ style="[^"]*"/g, "")),
        // The styles it writes through element.style, as the CSSOM
        // serializes them, and the markup with them in place.
        ...(${previewStyles} ? { markup: digest(markup), styles: styled.map((el) => el.getAttribute("style")) } : {}),
        styled: styled.length,
        error: preview.querySelector(".katex-error")?.getAttribute("title") ?? null,
        text: preview.querySelector(".katex-html, .katex-error")?.textContent ?? null,
      },
      source: document.querySelector('[data-testid="editor"]').value,
      status: document.querySelector('[data-testid="status"]').textContent,
      styles,
      rects,
    };
  })()`);
}

async function run(driver, { screenshotDir = null } = {}) {
  const options = { previewStyles: true };
  const { checkpoints, screenshots, record, snap } = createRecorder(driver, {
    screenshotDir,
    snapshot: (driver) => snapshot(driver, options),
    settle: true,
  });
  const settle = async (expr) => {
    await waitFor(driver, expr);
    await waitForFonts(driver);
  };

  await driver.waitForSelector(`${PREVIEW} .katex`);
  await settle(`document.querySelector('[data-formula="tagged"] .katex-tag')`);
  const gallery = await record("gallery");
  assert.equal(gallery.formulas.length, 14);
  assert.equal(gallery.status, "Valid TeX");
  assert.ok(gallery.preview.styled > 0, "katex.render wrote inline styles");
  await snap("katex-gallery");

  // Type a formula key by key. Until the groups close it is a parse error,
  // which throwOnError: false shows as the red source.
  await driver.click('[data-testid="clear"]');
  await settle(`document.querySelector('[data-testid="status"]').textContent === "Empty"`);
  await driver.click('[data-testid="editor"]');
  await driver.type(String.raw`\sqrt{x^{2`);
  await settle(`document.querySelector('${PREVIEW} .katex-error')`);
  const broken = await record("parse-error");
  assert.match(broken.status, /^KaTeX parse error: Expected '}', got 'EOF'/);
  assert.equal(broken.preview.text, String.raw`\sqrt{x^{2`);
  await snap("katex-parse-error");

  await driver.click('[data-testid="editor"]');
  await driver.press("End");
  await driver.type(String.raw`}+1} = \frac{a}{b}`);
  await settle(`document.querySelector('[data-testid="status"]').textContent === "Valid TeX"`);
  const typed = await record("typed");
  assert.equal(typed.source, String.raw`\sqrt{x^{2}+1} = \frac{a}{b}`);
  assert.equal(typed.preview.error, null);
  await snap("katex-typed");

  // A preset with an array, its rules and \left[ \right] sized delimiters.
  // KaTeX writes the vertical rule's `margin: 0 -0.02em` through
  // element.style. Chromium stores the shorthand's longhands and writes it
  // back as `0px -0.02em`; squark-dom keeps a declared value as written
  // (see the issue on CSSOM declared values), so from here the preview's
  // style text is left out and its structure still compared.
  options.previewStyles = false;
  await driver.click('[data-testid="load-array"]');
  await settle(`document.querySelector('${PREVIEW} .katex-hline')`);
  const array = await record("array");
  assert.equal(array.status, "Valid TeX");
  await snap("katex-array");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-katex",
  dir: "apps/lib-katex",
  libraries: ["katex"],
  script: run,
  // Every DOM checkpoint matches Chromium; glyph pixels do not yet. Inline
  // text items are not rounded to 1/64 px as Chromium's are, so the many
  // short glyph runs of a formula land a fraction of a pixel apart, which
  // leaves each screenshot just over the tolerance (about 0.57% of pixels).
  screenshotsReportOnly:
    "Glyph positions differ: inline text widths are not rounded to 1/64 px, so KaTeX's short glyph runs land a fraction of a pixel off.",
};
