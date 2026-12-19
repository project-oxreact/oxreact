// SPDX-License-Identifier: MIT
// Headless diagnostic for system-ui selection, advances and glyph coverage.
// Run with scripts/with-timeout.mjs. See docs/aot-fonts.md.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { PNG } from "pngjs";

import { ChromiumDriver } from "../../compat/src/chromium-driver.mjs";
import { comparePngBuffers } from "../../reftests/src/compare.mjs";
import { DEFAULT_PIXEL_TOLERANCE } from "../traces/src/assertions.mjs";
import {
  REPO_ROOT, collectEnvironment, defaultCompactBin, defaultOxreactBin,
  defaultV8RuntimeBin, inspectBinary, runCompactControlTrace, runV8Trace, sha256File,
} from "../traces/src/runners.mjs";

const timeoutMs = 30_000;
const output = path.resolve(process.argv[2] ?? path.join(REPO_ROOT, "target/aot/font-probe"));
fs.mkdirSync(output, { recursive: true });
const out = fs.mkdtempSync(path.join(output, `${process.platform}-${process.arch}-`));
console.log(`Font diagnostic in ${out}`);

// These sizes and weights match the virtual list. Use the same strings in
// crates/oxreact-text/tests/system_ui.rs to identify the native face.
const styles = [
  [11, 600, "DEBUG INFO WARN"],
  [12, 400, "14:22:00"],
  [12, 600, "scheduler"],
  [13, 400, "Compacted segment #9951"],
  [18, 700, "System Logs"],
];
const rows = [
  ["system-ui", false],
  ["system-ui, -apple-system, sans-serif", false],
  ["sans-serif", false],
  ["ProbeSans", false],
  ["ProbeSans", true],
].flatMap(([family, inverse]) => styles.map(([size, weight, text]) => ({
  family, size, weight, text, inverse, font: `${weight} ${size}px ${family}`,
})));
const rowHeight = 32;
const viewport = { width: 256, height: rows.length * rowHeight, dpr: 1 };
const distDir = path.join(out, "dist");
const packPath = path.join(out, "diagnostic.oxpak");
const assets = path.join(REPO_ROOT, "tests/reftests/cases/r1/_assets/fonts");
fs.mkdirSync(distDir);
const fonts = {};
for (const file of ["LiberationSans-Regular.woff2", "LiberationSans-Bold.woff2", "OFL-Liberation.txt"]) {
  const target = path.join(distDir, file);
  fs.copyFileSync(path.join(assets, file), target);
  fonts[file] = sha256File(target);
}
const html = path.join(distDir, "index.html");
fs.writeFileSync(html, `<!-- SPDX-License-Identifier: MIT -->
<!doctype html><html lang="en"><head><meta charset="utf-8"><style>
@font-face {font-family:ProbeSans; font-weight:400; src:url(LiberationSans-Regular.woff2)}
@font-face {font-family:ProbeSans; font-weight:700; src:url(LiberationSans-Bold.woff2)}
body {margin:0}
div.sample {height:${rowHeight}px; padding-left:8px; white-space:nowrap}
span {display:inline-block}
</style></head><body><div id="root">
${rows.map(({ text, font, inverse }, i) =>
    `<div class="sample" style="font:${font};background:${inverse ? "black;color:white" : "white;color:black"}"><span id="sample${i}">${text}</span></div>`
  ).join("\n")}
</div></body></html>`);
const cli = inspectBinary(defaultOxreactBin());
const v8 = inspectBinary(defaultV8RuntimeBin());
const compact = inspectBinary(defaultCompactBin());
execFileSync(cli.path, ["pack", distDir, "--html", html, "--out", packPath], { timeout: timeoutMs });

const measure = `(() => {
  const ctx = document.createElement("canvas").getContext("2d");
  return ${JSON.stringify(rows)}.map(({ font }, i) => {
    const el = document.getElementById("sample" + i);
    const { x, y, width, height } = el.getBoundingClientRect();
    ctx.font = font;
    return { x, y, width, height, advance: ctx.measureText(el.textContent).width };
  });
})()`;
const imagePath = (engine) => path.join(out, `${engine}.png`);

async function browser() {
  const driver = await ChromiumDriver.launch({ distDir, ...viewport, timeoutMs });
  try {
    const cdp = await driver._context.newCDPSession(driver._page);
    await cdp.send("DOM.enable");
    await cdp.send("CSS.enable");
    const { root } = await cdp.send("DOM.getDocument");
    const samples = await driver.eval(measure);
    for (const [i, sample] of samples.entries()) {
      const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector: `#sample${i}` });
      sample.faces = (await cdp.send("CSS.getPlatformFontsForNode", { nodeId })).fonts;
      assert.ok(sample.faces.length > 0, `missing Chromium glyphs in row ${i}`);
      if (rows[i].family === "ProbeSans") {
        assert.ok(sample.faces.every((f) => f.isCustomFont), `unexpected fallback in row ${i}`);
      }
    }
    await driver.screenshot(imagePath("chromium"));
    assert.deepEqual([...driver.consoleErrors, ...driver.pageErrors], []);
    return samples;
  } finally {
    await driver.close();
  }
}

async function native(engine) {
  const annotatedSteps = [
    { id: "metrics", kind: "state", step: { eval: measure } },
    { id: "sheet", kind: "screenshot", screenshotName: "sheet", step: { screenshot: imagePath(engine) } },
  ];
  const options = { viewport, packPath, annotatedSteps, timeoutMs };
  const run = engine === "compact"
    ? await runCompactControlTrace({ ...options, compactBin: compact.path })
    : await runV8Trace({ ...options, runtimeBin: v8.path });
  assert.ok(run.shutdown && !run.error, run.error ?? "unclean shutdown");
  if (process.env.OXREACT_WIN_TEXT?.startsWith("dwrite")) {
    console.log(engine, run.stderrTail);
    assert.match(run.stderrTail ?? "", /win-text .* DirectWrite/, "did not load a DirectWrite face");
  }
  return run.results[0];
}

const samples = { chromium: await browser(), v8: await native("v8"), compact: await native("compact") };
const images = {};
for (const [engine, metrics] of Object.entries(samples)) {
  const data = fs.readFileSync(imagePath(engine));
  const image = PNG.sync.read(data);
  assert.equal(image.width, viewport.width);
  assert.equal(image.height, viewport.height);
  assert.equal(metrics.length, rows.length);
  images[engine] = { data, image };
  for (const [i, sample] of metrics.entries()) {
    assert.ok(sample.width > 0 && sample.height > 0 && sample.advance > 0, `empty ${engine} row ${i}`);
    const background = rows[i].inverse ? 0 : 255;
    const start = i * rowHeight * viewport.width;
    let ink = 0;
    let left = viewport.width, top = rowHeight, right = -1, bottom = -1;
    for (let pixel = start; pixel < start + rowHeight * viewport.width; pixel++) {
      const channel = 4 * pixel;
      const coverage = Math.abs(image.data[channel] - background);
      if (!coverage) continue;
      ink += coverage;
      const x = pixel % viewport.width;
      const y = Math.floor((pixel - start) / viewport.width);
      left = Math.min(left, x);
      top = Math.min(top, y);
      right = Math.max(right, x);
      bottom = Math.max(bottom, y);
    }
    sample.inkPixels = ink / 255;
    sample.inkBounds = ink ? { left, top, right, bottom } : null;
    assert.ok(ink && right < viewport.width - 1 && bottom < rowHeight - 1, `empty or clipped ${engine} row ${i}`);
  }
}

// Bin differences into disjoint rows for diagnosis. Keep the original
// comparator on the entire unmodified image and check the totals agree.
const comparisons = {};
for (const [ref, actual] of [["chromium", "v8"], ["chromium", "compact"], ["v8", "compact"]]) {
  const key = `${actual}_vs_${ref}`;
  const { diffPng, ...result } = comparePngBuffers(images[ref].data, images[actual].data, DEFAULT_PIXEL_TOLERANCE);
  if (diffPng) fs.writeFileSync(path.join(out, `${key}.diff.png`), diffPng);
  const counts = rows.map(() => 0);
  const a = images[ref].image.data;
  const b = images[actual].image.data;
  for (let i = 0; i < a.length; i += 4) {
    for (let channel = 0; channel < 4; channel++) {
      if (Math.abs(a[i + channel] - b[i + channel]) > DEFAULT_PIXEL_TOLERANCE.maxChannelDelta) {
        counts[Math.floor(i / (4 * viewport.width * rowHeight))]++;
        break;
      }
    }
  }
  assert.equal(counts.reduce((sum, count) => sum + count, 0), result.diffPixels);
  comparisons[key] = { ...result, diffPixelsByRow: counts };
  console.log(`${key} ${result.diffPixels} different pixels, ${(100 * result.diffRatio).toFixed(3)}%`);
}
const report = {
  schema: "oxreact.font-probe.v1", environment: collectEnvironment(),
  requestedAdapter: process.env.OXREACT_GPU_ADAPTER || "auto",
  binaries: { cli, v8, compact }, fonts, packSha256: sha256File(packPath),
  viewport, rowHeight, rows, samples, comparisons, pixelTolerance: DEFAULT_PIXEL_TOLERANCE,
};
fs.writeFileSync(path.join(out, "font-probe.json"), JSON.stringify(report, null, 2) + "\n");
if (!Object.values(comparisons).every((comparison) => comparison.pass)) process.exitCode = 1;
