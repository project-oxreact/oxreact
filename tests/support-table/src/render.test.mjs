// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { test } from "node:test";

import { groupProperties, renderPage, slug, summarize } from "./render.mjs";

const css = {
  properties: [
    { name: "-webkit-background-clip", kind: "alias", of: "background-clip", support: "exceptions",
      gaps: [{ consumer: "paint", values: "keywords", list: ["text"] }], cssSupports: true },
    { name: "background-clip", kind: "longhand", support: "exceptions",
      gaps: [{ consumer: "paint", values: "keywords", list: ["text"] }], cssSupports: true },
    { name: "color", kind: "longhand", support: "supported", cssSupports: true },
    { name: "display", kind: "longhand", support: "exceptions", gaps: [
      { consumer: "layout", values: "keywords", list: ["table-caption", "table-column"] },
      { consumer: "layout", values: "containing", list: ["ruby"] },
    ], cssSupports: true },
    { name: "float", kind: "longhand", support: "ignored", by: "layout", noOps: ["none", "normal"], cssSupports: false },
    { name: "mask-image", kind: "longhand", support: "dropped", noOps: ["none", "auto", "normal"], cssSupports: false },
    { name: "zoom", kind: "longhand", support: "dropped", noOps: ["1", "none", "auto", "normal"], cssSupports: false },
  ],
  atRules: [
    { name: "@media", kept: true, example: "@media (min-width: 1px) { a { color: red } }" },
    { name: "@container", kept: false, example: "@container (min-width: 1px) { a { color: red } }" },
  ],
  droppedSelectors: ["::-webkit-scrollbar"],
  unknownGapProperties: ["-webkit-line-clamp"],
};

const chromium = {
  chromium: "1.0",
  version: "Chromium 1.0",
  javascriptBuiltins: ["Object"],
  interfaces: ["Node", "XMLHttpRequest", "SVGAElement", "SVGBElement", "SVGCElement", "SVGDElement", "SVGEElement",
    "SVGFElement"],
  functions: ["fetch"],
  objects: ["document"],
  cssProperties: ["color", "float", "accent-color"],
};

const oxreact = { Node: "interface", fetch: "function", document: "object", NodeRange: "interface" };

function section(page, heading) {
  const start = page.indexOf(`\n${heading}\n`);
  assert.notEqual(start, -1, heading);
  const end = page.indexOf("\n### ", start + heading.length + 2);
  return page.slice(start, end === -1 ? undefined : end);
}

test("each property lands in the class the code gave it", () => {
  const page = renderPage({ css, chromium, oxreact });
  assert.match(section(page, "### Ignored by layout"), /\| `float` \| `none`, `normal` \|/);
  assert.match(section(page, "### Dropped by style"), /`mask-image`/);
  assert.match(section(page, "### Dropped by style"), /`zoom` \[`1`\]/);
  assert.match(section(page, "### Supported"), /`color`/);
  const exceptions = section(page, "### Supported with exceptions");
  assert.match(exceptions, /\| `display` \| `table-caption`, `table-column` \| layout \|/);
  assert.match(exceptions, /\| `display` \| any value containing `ruby` \| layout \|/);
  // The alias shares its property's row.
  assert.match(exceptions, /\| `background-clip` \(`-webkit-background-clip`\) \| `text` \| paint \|/);
  assert.doesNotMatch(section(page, "### Supported"), /`background-clip`/);
});

test("the summary counts classes, and CSS.supports says no to what is ignored", () => {
  const page = renderPage({ css, chromium, oxreact });
  assert.match(page, /\| \[Supported\]\(#supported\) \| 1 \| true \|/);
  assert.match(page, /\| \[Supported with exceptions\]\(#supported-with-exceptions\) \| 2 \| true \|/);
  assert.match(page, /\| \[Ignored by layout\]\(#ignored-by-layout\) \| 1 \| false \|/);
  assert.match(page, /\| \[Dropped by style\]\(#dropped-by-style\) \| 2 \| false \|/);
  assert.match(page, /\| \[Ignored by paint\]\(#ignored-by-paint\) \| 0 \| – \|/);
  assert.match(section(page, "### Ignored by paint"), /\nNone\.\n/);
  assert.match(page, /knows 6 longhands and 0 shorthands, and 1 alias for them/);
  assert.match(page, /`CSS.supports\(\)` and `@supports` answer `false` for a declaration layout or paint ignores/);
  assert.match(page, /\| \[Not known to Stylo\]\(#not-known-to-stylo\) \| 1 in Chromium \| false \|/);
  assert.match(section(page, "### Not known to Stylo"), /`accent-color`/);
  assert.match(section(page, "### Not known to Stylo"), /still names `-webkit-line-clamp`/);
  assert.match(section(page, "### At-rules"), /\| `@container` \| dropped \|/);
  assert.match(section(page, "### Selectors"), /`::-webkit-scrollbar` is dropped whole/);
});

test("web APIs are compared with Chromium per area", () => {
  const page = renderPage({ css, chromium, oxreact });
  assert.match(page, /oxreact-dom defines 3 of the 10 interfaces/);
  assert.match(page, /\| \[DOM\]\(#dom\) \| 2 \| 2 \| 0 \|/);
  assert.match(page, /\| \[Network, storage\]\(#network-storage\) \| 2 \| 1 \| 1 \|/);
  assert.match(page, /\| \*\*All\*\* \| \*\*10\*\* \| \*\*3\*\* \| \*\*7\*\* \|/);
  assert.match(page, /oxreact-dom also defines `NodeRange`, which Chromium does not\./);
  assert.match(section(page, "### DOM"), /\*\*Also defined, though Chromium does not:\*\* `NodeRange`\./);
  assert.match(section(page, "### Network, storage"), /\*\*Defined \(1\):\*\* `fetch\(\)`\./);
  assert.match(section(page, "### Network, storage"), /\*\*Not defined \(1\):\*\* `XMLHttpRequest`\./);
  // Six SVG interfaces make a family, summed up with the full list below.
  const graphics = section(page, "### Graphics, media");
  assert.match(graphics, /\*\*Not defined \(6\):\*\* `SVG…` \(6\)\./);
  assert.match(graphics, /<details><summary>Every name not defined in Graphics, media<\/summary>/);
  assert.match(graphics, /`SVGAElement`, `SVGBElement`/);
});

test("aliases join their property only when they share its support", () => {
  const grouped = groupProperties([
    { name: "a", kind: "longhand", support: "supported", cssSupports: true },
    { name: "-x-a", kind: "alias", of: "a", support: "supported", cssSupports: true },
    { name: "-y-a", kind: "alias", of: "a", support: "dropped", cssSupports: false },
  ]);
  assert.deepEqual(grouped.map((entry) => [entry.name, entry.aliases]), [["-y-a", []], ["a", ["-x-a"]]]);
});

test("summaries keep element interfaces by name", () => {
  const names = ["HTMLAElement", "HTMLBElement", "HTMLCElement", "HTMLDElement", "HTMLEElement", "HTMLFElement"];
  assert.equal(summarize(names, new Map()), names.map((name) => `\`${name}\``).join(", "));
});

test("anchors follow GitHub's rules", () => {
  assert.equal(slug("Network, storage"), "network-storage");
  assert.equal(slug("At-rules"), "at-rules");
  assert.equal(slug("§6 Style"), "6-style");
});
