// SPDX-License-Identifier: MIT
// Turns the repository's markdown into Hugo content. The transform is fixed
// and has no inputs besides the files it reads and the commit it is given:
// the same tree always produces the same bytes. site/pages.json names every
// page; nothing else reaches the site.
//
// Per page it drops the leading "# Title" line (the title goes into front
// matter, and the layout prints it), drops a block of badge-only lines right
// after it, and keeps the rest of the file byte for byte. A page may instead
// open with a centred HTML header for GitHub (logo, <h1>, tagline, badges):
// the title comes from its <h1>, and the header is dropped. Links are not
// touched here: Hugo's render hooks rewrite them after Goldmark has parsed
// the markdown, so text inside code is never mistaken for a link.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

export class SyncError extends Error {}

// An ATX heading; a closing run of "#" is not part of the text, as in GFM.
const H1 = /^# +(.*?\S)(?: +#+)? *$/;
// A line that is nothing but linked images, as shields.io badges are.
const BADGE_LINE = /^(\[!\[[^\]]*\]\([^)\s]+\)\]\([^)\s]+\)\s*)+$/;
// The title of an HTML header: plain text in one <h1> element.
const HTML_H1 = /<h1(?:\s[^>]*)?>([^<]*)<\/h1>/g;
const SLUG = /^([a-z0-9]+(-[a-z0-9]+)*)?$/;

/** Checks site/pages.json and returns it with each page's Hugo path. */
export function readManifest(manifest) {
  if (typeof manifest.repo !== "string" || !/^https:\/\/github\.com\/[^/]+\/[^/]+$/.test(manifest.repo)) {
    throw new SyncError('pages.json: "repo" must be a https://github.com/<owner>/<name> URL');
  }
  if (!Array.isArray(manifest.pages) || manifest.pages.length === 0) {
    throw new SyncError('pages.json: "pages" must be a non-empty list');
  }
  const sources = new Set();
  const slugs = new Set();
  const pages = manifest.pages.map((page, i) => {
    const where = `pages.json: pages[${i}]`;
    for (const key of ["source", "slug", "nav"]) {
      if (typeof page[key] !== "string") throw new SyncError(`${where}: "${key}" must be a string`);
    }
    if (!page.source.endsWith(".md") || page.source.startsWith("/") || page.source.split("/").includes("..")) {
      throw new SyncError(`${where}: "source" must be a repository-relative .md path`);
    }
    if (!SLUG.test(page.slug)) throw new SyncError(`${where}: "slug" must be lowercase words joined by "-", or "" for the home page`);
    if (page.nav.trim() === "") throw new SyncError(`${where}: "nav" must not be empty`);
    if (sources.has(page.source)) throw new SyncError(`${where}: ${page.source} is listed twice`);
    if (slugs.has(page.slug)) throw new SyncError(`${where}: slug "${page.slug}" is used twice`);
    sources.add(page.source);
    slugs.add(page.slug);
    return { ...page, path: `/${page.slug}` };
  });
  if (!slugs.has("")) throw new SyncError('pages.json: one page needs slug "" to be the home page');
  if (manifest.media !== undefined && typeof manifest.media !== "string") {
    throw new SyncError('pages.json: "media" must be a repository-relative directory');
  }
  return { repo: manifest.repo, pages, media: manifest.media };
}

/** Returns the Hugo content file for one page: its name and its text. */
export function transformPage(text, page, weight) {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  let i = 0;
  while (i < lines.length && lines[i].trim() === "") i++;
  if (lines[i] === "---" || lines[i] === "+++" || lines[i]?.startsWith("{")) {
    throw new SyncError(`${page.source}: front matter is not supported; the site takes the title from the first "# " heading`);
  }
  let title;
  const h1 = H1.exec(lines[i] ?? "");
  if (h1) {
    title = h1[1];
    i++;
    let j = i;
    while (j < lines.length && lines[j].trim() === "") j++;
    if (j < lines.length && BADGE_LINE.test(lines[j].trim())) {
      while (j < lines.length && BADGE_LINE.test(lines[j].trim())) j++;
      i = j;
    }
  } else if (lines[i]?.trimStart().startsWith("<")) {
    // The header is every line up to the first one that is neither blank
    // nor starts with a tag.
    let j = i;
    while (j < lines.length && (lines[j].trim() === "" || lines[j].trimStart().startsWith("<"))) j++;
    const titles = [...lines.slice(i, j).join("\n").matchAll(HTML_H1)].map((m) => m[1].trim());
    if (titles.length !== 1 || titles[0] === "") {
      throw new SyncError(`${page.source}: an HTML header needs exactly one <h1> with plain text; it becomes the page title`);
    }
    title = titles[0];
    i = j;
  } else {
    throw new SyncError(`${page.source}: the first line must be a "# " heading or an HTML header with an <h1>; it becomes the page title`);
  }
  while (i < lines.length && lines[i].trim() === "") i++;
  let body = lines.slice(i).join("\n").replace(/\n*$/, "\n");
  const shortcode = /\{\{[<%]/.exec(body);
  if (shortcode) {
    const line = body.slice(0, shortcode.index).split("\n").length + i;
    throw new SyncError(`${page.source}:${line}: "${shortcode[0]}" would start a Hugo shortcode; write it another way`);
  }
  const front = {
    title,
    linkTitle: page.nav,
    weight,
    params: { source: page.source },
  };
  return {
    file: page.slug === "" ? "_index.md" : `${page.slug}.md`,
    text: `${JSON.stringify(front, null, 2)}\n\n${body}`,
  };
}

/** The data every template reads: where each source lives on the site. */
export function buildData({ repo, pages, media, commit, version }) {
  return {
    repo,
    commit,
    version,
    media: media ?? "",
    nav: pages.map((p) => ({ path: p.path, source: p.source, nav: p.nav })),
    pages: Object.fromEntries(pages.map((p) => [p.source, p.path])),
  };
}

function listFiles(dir, prefix = "") {
  if (!fs.existsSync(dir)) return [];
  const out = [];
  const entries = fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  for (const ent of entries) {
    const rel = prefix ? `${prefix}/${ent.name}` : ent.name;
    if (ent.isDirectory()) out.push(...listFiles(path.join(dir, ent.name), rel));
    else if (ent.isFile()) out.push(rel);
  }
  return out;
}

/** The files the sync would write under site/.gen, as a sorted map. */
export function planSync({ repoRoot, manifest, commit }) {
  const { repo, pages, media } = readManifest(manifest);
  const files = new Map();
  pages.forEach((page, i) => {
    const src = path.join(repoRoot, page.source);
    if (!fs.existsSync(src)) throw new SyncError(`pages.json: ${page.source} does not exist`);
    const { file, text } = transformPage(fs.readFileSync(src, "utf8"), page, i + 1);
    files.set(`content/${file}`, Buffer.from(text));
  });
  if (media) {
    for (const rel of listFiles(path.join(repoRoot, media))) {
      files.set(`static/media/${rel}`, fs.readFileSync(path.join(repoRoot, media, rel)));
    }
  }
  const version = JSON.parse(fs.readFileSync(path.join(repoRoot, "packages/oxreact/package.json"), "utf8")).version;
  const data = buildData({ repo, pages, media, commit, version });
  files.set("data/build.json", Buffer.from(`${JSON.stringify(data, null, 2)}\n`));
  return new Map([...files].sort(([a], [b]) => (a < b ? -1 : 1)));
}

/**
 * Brings site/.gen in line with the plan: writes what changed and deletes
 * what is no longer planned, so a running `hugo server` sees only real edits.
 */
export function syncSite({ repoRoot, siteDir, commit }) {
  const manifest = JSON.parse(fs.readFileSync(path.join(siteDir, "pages.json"), "utf8"));
  const planned = planSync({ repoRoot, manifest, commit });
  const genDir = path.join(siteDir, ".gen");
  for (const rel of listFiles(genDir)) {
    if (!planned.has(rel)) fs.rmSync(path.join(genDir, rel));
  }
  let written = 0;
  for (const [rel, bytes] of planned) {
    const dest = path.join(genDir, rel);
    if (fs.existsSync(dest) && fs.readFileSync(dest).equals(bytes)) continue;
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.writeFileSync(dest, bytes);
    written++;
  }
  for (const sub of ["content", "static", "data"]) fs.mkdirSync(path.join(genDir, sub), { recursive: true });
  return { files: planned.size, written };
}

/** The commit that GitHub links point at. */
export function headCommit(repoRoot) {
  return execFileSync("git", ["-C", repoRoot, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
}
