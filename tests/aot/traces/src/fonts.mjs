// SPDX-License-Identifier: MIT
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const source = fileURLToPath(new URL("../../../reftests/cases/r1/_assets/fonts/", import.meta.url));

function digest(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

// Only the two test-owned fixtures import fixtures/fonts.css. Never modify a
// built upstream app to make its system-ui declaration resolve differently.
export function prepareFixtureFonts(spec, distDir) {
  if (spec.unmodifiedUpstream) return { policy: "app", assets: [] };
  const dir = path.join(distDir, "assets");
  const files = fs.readdirSync(dir).filter((file) => file.endsWith(".woff2"));
  const assets = ["Regular", "Bold"].map((style) => {
    const name = `LiberationSans-${style}.woff2`;
    const sha256 = digest(path.join(source, name));
    const file = files.find((file) => digest(path.join(dir, file)) === sha256);
    if (!file) throw new Error(`Missing or changed fixture font ${name}`);
    return { path: `/assets/${file}`, sha256 };
  });
  const license = "OFL-Liberation.txt";
  fs.copyFileSync(path.join(source, license), path.join(dir, license));
  return { policy: "fixture", family: "OxreactTraceSans", assets, license: `/assets/${license}` };
}

// A computed family such as system-ui doesn't identify the actual font used
// for a glyph. Keep CDP's resolved names, including local fallback, in evidence.
export async function chromiumFonts(cdp) {
  await cdp.send("DOM.enable");
  await cdp.send("CSS.enable");
  try {
    const { root } = await cdp.send("DOM.getDocument");
    const samples = {};
    for (const selector of [".title", "button", ".row-label", ".hint", ".lifecycle-title"]) {
      const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector });
      if (!nodeId) continue;
      const { fonts } = await cdp.send("CSS.getPlatformFontsForNode", { nodeId });
      samples[selector] = fonts;
    }
    return samples;
  } finally {
    await cdp.send("CSS.disable");
    await cdp.send("DOM.disable");
  }
}

// Verify both packs independently. A machine with system Liberation Sans can
// otherwise hide a missing font in the bytecode artifact.
export function verifyFixtureFonts(fonts, pack, renderedFonts) {
  if (fonts.policy === "app") return;
  for (const asset of [...fonts.assets.map((file) => file.path), fonts.license]) {
    if (!pack.fontAssets.includes(asset)) throw new Error(`Missing fixture asset in pack: ${asset}`);
  }
  if (!renderedFonts) return;
  const samples = Object.values(renderedFonts).flat();
  for (const name of ["LiberationSans", "LiberationSans-Bold"]) {
    if (!samples.some((font) => font.isCustomFont && font.postScriptName === name && font.glyphCount > 0)) {
      throw new Error(`Chromium did not render the fixture face ${name}`);
    }
  }
}
