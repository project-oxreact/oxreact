// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, test } from "node:test";

import { SyncError, buildData, planSync, readManifest, syncSite, transformPage } from "../lib/sync.mjs";

const page = { source: "docs/guide.md", slug: "guide", nav: "Guide" };
const front = (text) => JSON.parse(text.slice(0, text.indexOf("\n}\n") + 2));
const body = (text) => text.slice(text.indexOf("\n}\n") + 4);

test("the first heading becomes the title and leaves the body", () => {
  const { file, text } = transformPage("# The guide\n\nFirst paragraph.\n\n## Part\n", page, 3);
  assert.equal(file, "guide.md");
  assert.deepEqual(front(text), { title: "The guide", linkTitle: "Guide", weight: 3, params: { source: "docs/guide.md" } });
  assert.equal(body(text), "First paragraph.\n\n## Part\n");
});

test("the home page is _index.md", () => {
  assert.equal(transformPage("# Home\n\nHi.\n", { ...page, slug: "" }, 1).file, "_index.md");
});

test("the body is kept byte for byte, links and code included", () => {
  const source = "# T\n\nSee [x](../README.md#a) and `[y](z)`.\n\n```md\n# not a title\n[k](l)\n```\n";
  assert.equal(body(transformPage(source, page, 1).text), "See [x](../README.md#a) and `[y](z)`.\n\n```md\n# not a title\n[k](l)\n```\n");
});

test("CRLF line endings are normalized and a final newline added", () => {
  assert.equal(body(transformPage("# T\r\n\r\nA\r\nB", page, 1).text), "A\nB\n");
});

test("a badge block right after the title is dropped", () => {
  const source = [
    "# Project",
    "",
    "[![npm](https://img.shields.io/npm/v/x)](https://www.npmjs.com/package/x)",
    "[![CI](https://example.com/badge.svg)](https://example.com/ci) [![L](https://b/l)](LICENSE)",
    "",
    "**Tagline.**",
    "",
    "[![later](https://b/x)](https://b/y)",
    "",
  ].join("\n");
  assert.equal(body(transformPage(source, page, 1).text), "**Tagline.**\n\n[![later](https://b/x)](https://b/y)\n");
});

test("a centred HTML header gives the title and is dropped", () => {
  const source = [
    '<p align="center">',
    '  <a href="https://example.com/"><img src="docs/media/logo.svg" width="96" alt="Logo"></a>',
    "</p>",
    "",
    '<h1 align="center"> Project </h1>',
    "",
    '<p align="center"><b>Tagline.</b></p>',
    "",
    '<p align="center">',
    '<a href="https://n"><img src="https://img.shields.io/npm/v/x" alt="npm"></a>',
    "</p>",
    "",
    "> Summary.",
    "",
    '<p align="center">kept</p>',
    "",
  ].join("\n");
  const { text } = transformPage(source, page, 1);
  assert.equal(front(text).title, "Project");
  assert.equal(body(text), '> Summary.\n\n<p align="center">kept</p>\n');
});

test("an HTML header without exactly one plain <h1> is refused", () => {
  assert.throws(() => transformPage('<p align="center">x</p>\n\nText.\n', page, 1), /exactly one <h1>/);
  assert.throws(() => transformPage("<h1>A</h1>\n<h1>B</h1>\n\nText.\n", page, 1), /exactly one <h1>/);
  assert.throws(() => transformPage("<h1><img src=x></h1>\n\nText.\n", page, 1), /exactly one <h1>/);
});

test("an image that is not a linked badge is kept", () => {
  const source = "# T\n\n![Demo](media/demo.gif)\n";
  assert.equal(body(transformPage(source, page, 1).text), "![Demo](media/demo.gif)\n");
});

test("titles with quotes and backslashes survive the front matter", () => {
  const { text } = transformPage('# "Quoted" \\ title #\n\nx\n', page, 1);
  assert.equal(front(text).title, '"Quoted" \\ title');
});

test("a file without a leading heading is refused", () => {
  assert.throws(() => transformPage("Intro.\n\n# Late title\n", page, 1), SyncError);
  assert.throws(() => transformPage("## Second level\n", page, 1), SyncError);
});

test("a file with front matter is refused", () => {
  assert.throws(() => transformPage("---\ntitle: x\n---\n# T\n", page, 1), /front matter/);
});

test("Hugo shortcode syntax is refused with its line", () => {
  assert.throws(() => transformPage("# T\n\nok\n\nuse {{< x >}} here\n", page, 1), /docs\/guide\.md:5:/);
});

const manifest = {
  repo: "https://github.com/o/r",
  pages: [
    { source: "README.md", slug: "", nav: "Overview" },
    { source: "docs/guide.md", slug: "guide", nav: "Guide" },
  ],
};

test("the manifest gives each page its Hugo path", () => {
  const { pages } = readManifest(manifest);
  assert.deepEqual(pages.map((p) => p.path), ["/", "/guide"]);
  const data = buildData({ ...readManifest(manifest), media: "docs/media", commit: "abc", version: "1.2.3" });
  assert.deepEqual(data.pages, { "README.md": "/", "docs/guide.md": "/guide" });
  assert.deepEqual(data.nav.map((n) => n.nav), ["Overview", "Guide"]);
  assert.equal(data.media, "docs/media");
});

test("a bad manifest is refused", () => {
  const bad = (change) => () => readManifest({ ...manifest, ...change });
  assert.throws(bad({ repo: "https://gitlab.com/o/r" }), SyncError);
  assert.throws(bad({ pages: [] }), SyncError);
  assert.throws(bad({ pages: [manifest.pages[1]] }), /home page/);
  assert.throws(bad({ pages: [...manifest.pages, { ...manifest.pages[1], slug: "other" }] }), /twice/);
  assert.throws(bad({ pages: [...manifest.pages, { source: "x.md", slug: "guide", nav: "X" }] }), /twice/);
  assert.throws(bad({ pages: [...manifest.pages, { source: "../x.md", slug: "x", nav: "X" }] }), SyncError);
  assert.throws(bad({ pages: [...manifest.pages, { source: "x.md", slug: "Bad Slug", nav: "X" }] }), SyncError);
});

const temps = [];
after(() => temps.forEach((dir) => fs.rmSync(dir, { recursive: true, force: true })));

function fixture() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-site-"));
  temps.push(root);
  const write = (rel, text) => {
    fs.mkdirSync(path.dirname(path.join(root, rel)), { recursive: true });
    fs.writeFileSync(path.join(root, rel), text);
  };
  write("README.md", "# Project\n\nHello.\n");
  write("docs/guide.md", "# Guide\n\nSteps.\n");
  write("docs/media/a.gif", "GIF89a");
  write("packages/oxreact/package.json", '{ "version": "9.9.9" }');
  write("site/pages.json", JSON.stringify({ ...manifest, media: "docs/media" }));
  return root;
}

test("the same tree always plans the same bytes", () => {
  const root = fixture();
  const a = planSync({ repoRoot: root, manifest: { ...manifest, media: "docs/media" }, commit: "c0ffee" });
  const b = planSync({ repoRoot: root, manifest: { ...manifest, media: "docs/media" }, commit: "c0ffee" });
  assert.deepEqual([...a.keys()], ["content/_index.md", "content/guide.md", "data/build.json", "static/media/a.gif"]);
  for (const [k, v] of a) assert.ok(v.equals(b.get(k)), k);
  assert.equal(JSON.parse(a.get("data/build.json")).version, "9.9.9");
});

test("syncing writes what changed and removes what is no longer listed", () => {
  const root = fixture();
  const siteDir = path.join(root, "site");
  assert.deepEqual(syncSite({ repoRoot: root, siteDir, commit: "c0ffee" }), { files: 4, written: 4 });
  assert.deepEqual(syncSite({ repoRoot: root, siteDir, commit: "c0ffee" }), { files: 4, written: 0 });
  fs.writeFileSync(path.join(root, "docs/guide.md"), "# Guide\n\nNew steps.\n");
  assert.deepEqual(syncSite({ repoRoot: root, siteDir, commit: "c0ffee" }), { files: 4, written: 1 });
  assert.match(fs.readFileSync(path.join(siteDir, ".gen/content/guide.md"), "utf8"), /New steps\./);
  fs.writeFileSync(path.join(siteDir, "pages.json"), JSON.stringify({ ...manifest, pages: [manifest.pages[0]] }));
  syncSite({ repoRoot: root, siteDir, commit: "c0ffee" });
  assert.equal(fs.existsSync(path.join(siteDir, ".gen/content/guide.md")), false);
  assert.equal(fs.existsSync(path.join(siteDir, ".gen/static/media/a.gif")), false);
});

test("a listed page that does not exist is refused", () => {
  const root = fixture();
  fs.rmSync(path.join(root, "docs/guide.md"));
  assert.throws(() => planSync({ repoRoot: root, manifest, commit: "c" }), /does not exist/);
});
