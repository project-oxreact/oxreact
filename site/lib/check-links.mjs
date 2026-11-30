// SPDX-License-Identifier: MIT
// Checks every link in the built site. An internal link must reach a file
// that Hugo wrote, and its #fragment an id on that page. A link to a
// repository file (rewritten by render-link.html to a GitHub URL at the
// built commit) must name a path that git knows. External links are not
// fetched.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', "#39": "'", "#x27": "'" };
const decodeEntities = (s) => s.replace(/&(amp|lt|gt|quot|#39|#x27);/g, (_, e) => ENTITIES[e]);

function htmlFiles(dir, prefix = "") {
  const out = [];
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${ent.name}` : ent.name;
    if (ent.isDirectory()) out.push(...htmlFiles(path.join(dir, ent.name), rel));
    else if (ent.name.endsWith(".html")) out.push(rel);
  }
  return out.sort();
}

/**
 * Ids and outgoing links of one HTML document. Hugo escapes quotes in code
 * text, so only real attributes match.
 */
export function scanHtml(html) {
  const ids = new Set();
  for (const m of html.matchAll(/\sid="([^"]*)"/g)) ids.add(decodeEntities(m[1]));
  const links = [];
  for (const m of html.matchAll(/\s(href|src)="([^"]*)"/g)) links.push(decodeEntities(m[2]));
  return { ids, links };
}

/**
 * The paths git would show on GitHub: tracked files, untracked files that
 * are not ignored (so a new doc can be built before it is committed), the
 * directories that hold them, and submodule roots.
 */
export function repoPaths(repoRoot) {
  const git = (...args) => execFileSync("git", ["-C", repoRoot, ...args], { encoding: "utf8", maxBuffer: 64 << 20 });
  const files = new Set();
  const submodules = [];
  for (const entry of git("ls-files", "-z", "--stage").split("\0")) {
    if (!entry) continue;
    const [meta, file] = entry.split("\t");
    if (meta.startsWith("160000")) submodules.push(file);
    files.add(file);
  }
  for (const file of git("ls-files", "-z", "--others", "--exclude-standard").split("\0")) {
    if (file) files.add(file);
  }
  const dirs = new Set();
  for (const file of files) {
    for (let i = file.indexOf("/"); i !== -1; i = file.indexOf("/", i + 1)) dirs.add(file.slice(0, i));
  }
  return {
    has(p) {
      const clean = p.replace(/\/+$/, "");
      return files.has(clean) || dirs.has(clean) || submodules.some((s) => clean === s || clean.startsWith(`${s}/`));
    },
  };
}

/**
 * Returns a list of problems, each "page.html: link: reason". `basePath` is
 * the path part of the site's baseURL, such as "/strange-quark/".
 */
export function checkSite({ publicDir, basePath, repo, commit, paths }) {
  const pages = new Map();
  for (const rel of htmlFiles(publicDir)) {
    pages.set(rel, scanHtml(fs.readFileSync(path.join(publicDir, rel), "utf8")));
  }
  const blobPrefix = `${repo}/blob/${commit}/`;
  const problems = [];

  const resolveInternal = (from, target) => {
    let p;
    if (target.startsWith("/")) {
      if (!target.startsWith(basePath)) return { error: `outside the site's base path ${basePath}` };
      p = target.slice(basePath.length);
    } else {
      p = path.posix.join(path.posix.dirname(from), target);
    }
    p = decodeURIComponent(p).replace(/^\/+/, "");
    const candidates = p === "" || p.endsWith("/") ? [`${p}index.html`] : [p, `${p}/index.html`];
    const hit = candidates.find((c) => fs.existsSync(path.join(publicDir, c)) && fs.statSync(path.join(publicDir, c)).isFile());
    return hit ? { file: hit } : { error: "no such file in the built site" };
  };

  for (const [from, { links }] of pages) {
    for (const link of links) {
      const report = (reason) => problems.push(`${from}: ${link}: ${reason}`);
      if (link === "") {
        report("empty link");
        continue;
      }
      const hashAt = link.indexOf("#");
      const target = hashAt === -1 ? link : link.slice(0, hashAt);
      const fragment = hashAt === -1 ? null : decodeURIComponent(link.slice(hashAt + 1));
      if (link.startsWith(blobPrefix)) {
        const file = decodeURIComponent(target.slice(blobPrefix.length).split("?")[0]);
        if (!paths.has(file)) report(`${file} is not in the repository at ${commit.slice(0, 12)}`);
        continue;
      }
      if (/^[a-z][a-z0-9+.-]*:/i.test(link) || link.startsWith("//")) {
        if (link.startsWith(`${repo}/blob/`) && !link.startsWith(blobPrefix)) report(`points at a commit other than the one built (${commit.slice(0, 12)})`);
        continue;
      }
      const query = target.indexOf("?");
      const bare = query === -1 ? target : target.slice(0, query);
      let file = from;
      if (bare !== "") {
        const hit = resolveInternal(from, bare);
        if (hit.error) {
          report(hit.error);
          continue;
        }
        file = hit.file;
      }
      if (fragment !== null && fragment !== "" && file.endsWith(".html") && !pages.get(file)?.ids.has(fragment)) {
        report(`no id="${fragment}" in ${file}`);
      }
    }
  }
  return problems;
}
