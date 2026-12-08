// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, test } from "node:test";

import { checkSite, scanHtml } from "../lib/check-links.mjs";

const repo = "https://github.com/o/r";
const commit = "0123456789abcdef0123456789abcdef01234567";
const blob = `${repo}/blob/${commit}`;
const paths = { has: (p) => ["LICENSE", "docs", "docs/a.md"].includes(p.replace(/\/$/, "")) };

const temps = [];
after(() => temps.forEach((dir) => fs.rmSync(dir, { recursive: true, force: true })));

function site(pages) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-links-"));
  temps.push(dir);
  for (const [rel, html] of Object.entries(pages)) {
    fs.mkdirSync(path.dirname(path.join(dir, rel)), { recursive: true });
    fs.writeFileSync(path.join(dir, rel), html);
  }
  return dir;
}

const check = (pages, basePath = "/base/") => checkSite({ publicDir: site(pages), basePath, repo, commit, paths });

test("ids and links are read from attributes, with entities decoded", () => {
  const { ids, links } = scanHtml('<h2 id="a-b">x</h2><a href="/x/?q=1&amp;r=2">y</a><img src="i.png"><code>href=&quot;no&quot;</code>');
  assert.deepEqual([...ids], ["a-b"]);
  assert.deepEqual(links, ["/x/?q=1&r=2", "i.png"]);
});

test("a site whose links all resolve has no problems", () => {
  const problems = check({
    "index.html": `<a href="/base/guide/#part">g</a><a href="#top">t</a><h1 id="top"></h1><img src="/base/media/a.gif">
      <a href="${blob}/LICENSE">l</a><a href="${blob}/docs/">d</a><a href="https://example.com/x#y">e</a><a href="mailto:a@b">m</a>`,
    "guide/index.html": '<h2 id="part"></h2><a href="../">home</a><a href="/base/">home</a>',
    "media/a.gif": "GIF89a",
  });
  assert.deepEqual(problems, []);
});

test("a missing page, a missing id and a missing repository path are each reported", () => {
  const problems = check({
    "index.html": `<a href="/base/nope/">a</a><a href="/base/guide/#gone">b</a><a href="#missing">c</a><a href="${blob}/docs/b.md#x">d</a>`,
    "guide/index.html": '<h2 id="part"></h2>',
  });
  assert.deepEqual(problems, [
    "index.html: /base/nope/: no such file in the built site",
    'index.html: /base/guide/#gone: no id="gone" in guide/index.html',
    'index.html: #missing: no id="missing" in index.html',
    `index.html: ${blob}/docs/b.md#x: docs/b.md is not in the repository at ${commit.slice(0, 12)}`,
  ]);
});

test("links outside the base path or to another commit are reported", () => {
  const problems = check({ "index.html": `<a href="/elsewhere/">a</a><a href="${repo}/blob/main/LICENSE">b</a>` });
  assert.equal(problems.length, 2);
  assert.match(problems[0], /outside the site's base path/);
  assert.match(problems[1], /commit other than the one built/);
});
