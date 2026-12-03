// SPDX-License-Identifier: MIT
// The committed page must be what the code describes. Needs squark-dom
// built (npm run build --workspace @strange-quark/dom).
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { CSS_TABLE, PAGE, checkPage } from "./generate.mjs";

test("docs/support.md is what the generator writes", async () => {
  assert.equal(await checkPage(), null);
});

test("a page the code no longer matches fails the check", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "support-table-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const stale = join(dir, "support.md");
  writeFileSync(stale, readFileSync(PAGE, "utf8").replace("| `float` |", "| `color` |"));
  assert.match(await checkPage(stale), /support\.md is out of date with the code\. Run npm run generate/);
  assert.match(await checkPage(join(dir, "missing.md")), /out of date/);
});

test("the page shows the classes the code gives known properties", () => {
  const css = JSON.parse(readFileSync(CSS_TABLE, "utf8"));
  const support = (name) => css.properties.find((property) => property.name === name);
  for (const name of ["color", "scrollbar-width", "scrollbar-color", "scrollbar-gutter"]) {
    assert.equal(support(name).support, "supported", name);
  }
  assert.deepEqual([support("float").support, support("float").by], ["ignored", "layout"]);
  assert.equal(support("mask-image").support, "dropped");
  assert.ok(support("display").gaps.some((gap) => gap.list.includes("table-caption") && gap.consumer === "layout"));

  const page = readFileSync(PAGE, "utf8");
  const section = (heading) => {
    const start = page.indexOf(`\n${heading}\n`);
    assert.notEqual(start, -1, heading);
    return page.slice(start, page.indexOf("\n### ", start + 1));
  };
  assert.match(section("### Ignored by layout"), /\| `float` \|/);
  assert.match(section("### Dropped by style"), /`mask-image` \(`-webkit-mask-image`\)/);
  assert.match(section("### Supported"), /`color`/);
  assert.match(section("### Supported with exceptions"), /\| `display` \| `table-caption`/);
});
