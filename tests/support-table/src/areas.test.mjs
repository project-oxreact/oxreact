// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { AREAS, OTHER, PAGE_ORDER, areaOf, familyOf } from "./areas.mjs";

const chromium = JSON.parse(readFileSync(new URL("../data/chromium.json", import.meta.url), "utf8"));

test("names land in the areas of architecture §11", () => {
  const expected = {
    Node: "DOM",
    HTMLDivElement: "DOM",
    HTMLDialogElement: "DOM",
    MutationObserver: "DOM",
    MouseEvent: "Events",
    ClipboardEvent: "Events",
    addEventListener: "Events",
    CSSStyleSheet: "CSSOM",
    matchMedia: "CSSOM",
    DOMRect: "Geometry",
    ResizeObserver: "Geometry",
    setTimeout: "Timing",
    Worker: "Timing",
    AnimationEvent: "Events",
    fetch: "Network, storage",
    indexedDB: "Network, storage",
    NavigationPreloadManager: "Network, storage",
    SVGPathElement: "Graphics, media",
    GainNode: "Graphics, media",
    HTMLVideoElement: "Graphics, media",
    HTMLInputElement: "Forms, editing",
    Selection: "Forms, editing",
    History: "Window and navigation",
    alert: "Window and navigation",
    XRSession: "Device and platform",
    XRSessionEvent: "Device and platform",
    navigator: "Device and platform",
    SomethingNew: OTHER,
  };
  for (const [name, area] of Object.entries(expected)) assert.equal(areaOf(name), area, name);
});

test("every area is on the page, in §11's order", () => {
  for (const area of AREAS) assert.ok(PAGE_ORDER.includes(area.name), area.name);
  assert.deepEqual(PAGE_ORDER.slice(0, 2), ["DOM", "Events"]);
  assert.equal(PAGE_ORDER.at(-1), OTHER);
});

test("the reference Chromium's names nearly all have an area", () => {
  const names = [...chromium.interfaces, ...chromium.functions, ...chromium.objects];
  const other = names.filter((name) => areaOf(name) === OTHER);
  // A new Chromium can add names no pattern knows; they are listed under
  // Other until a pattern places them.
  assert.ok(other.length < 20, `Add patterns to areas.mjs for: ${other.join(", ")}`);
});

test("families group names by a known prefix, a known suffix or the first word", () => {
  assert.equal(familyOf("SVGFEBlendElement"), "SVG…");
  assert.equal(familyOf("WebGL2RenderingContext"), "WebGL2…");
  assert.equal(familyOf("GainNode"), "…Node");
  assert.equal(familyOf("Node"), "Node…");
  assert.equal(familyOf("PerformanceMark"), "Performance…");
  assert.equal(familyOf("fetch"), "fetch…");
});
