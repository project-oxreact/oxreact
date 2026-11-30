#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Builds the documentation site from the repository's markdown.
//
//   node site/build.mjs                      build into target/site/public
//   node site/build.mjs --base-url <url>     build for another host or path
//   node site/build.mjs --check-determinism  build twice, fail unless identical
//   node site/build.mjs --serve [--port N]   preview with live reload
//
// Steps: install Pagefind (site/package-lock.json), fetch the pinned Hugo
// (site/tools.json), sync the pages in site/pages.json into site/.gen, run
// Hugo, index the output with Pagefind, and check every link.

import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

import { checkSite, repoPaths } from "./lib/check-links.mjs";
import { ToolError, ensureHugo } from "./lib/hugo.mjs";
import { SyncError, headCommit, readManifest, syncSite } from "./lib/sync.mjs";

const siteDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.dirname(siteDir);
const step = (label) => console.log(`==> ${label}`);

/** A failure whose message says everything; printed without a stack. */
class BuildError extends Error {}

const { values: args } = parseArgs({
  options: {
    "base-url": { type: "string" },
    out: { type: "string", default: path.join(repoRoot, "target", "site", "public") },
    "check-determinism": { type: "boolean", default: false },
    serve: { type: "boolean", default: false },
    port: { type: "string", default: "1313" },
  },
});

// Hugo reads HUGO_* variables as configuration. Drop the caller's, so the
// output depends only on the tree and the flags given here.
function hugoEnv() {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith("HUGO_")));
  env.HUGO_CACHEDIR = path.join(repoRoot, "target", "site-tools", "cache");
  return env;
}

function hugoArgs(extra) {
  const out = ["--source", siteDir, "--panicOnWarning", ...extra];
  if (args["base-url"]) out.push("--baseURL", args["base-url"]);
  return out;
}

function ensurePagefind() {
  if (fs.existsSync(path.join(siteDir, "node_modules", "pagefind", "package.json"))) return;
  step("Installing Pagefind (site/package-lock.json)");
  const npm = process.platform === "win32" ? "npm.cmd" : "npm";
  const result = spawnSync(npm, ["ci", "--prefix", siteDir, "--no-audit", "--no-fund"], {
    stdio: "inherit",
    shell: process.platform === "win32",
    timeout: 300_000,
  });
  if (result.status !== 0) throw new BuildError("npm ci in site/ failed");
}

function sync(commit) {
  const { files, written } = syncSite({ repoRoot, siteDir, commit });
  console.log(`    ${files} files in site/.gen, ${written} rewritten`);
}

/** The path part of the baseURL Hugo used, read back from the home page. */
function basePathOf(publicDir) {
  const html = fs.readFileSync(path.join(publicDir, "index.html"), "utf8");
  const m = /<html [^>]*data-base="([^"]*)"/.exec(html);
  if (!m) throw new BuildError("index.html has no data-base attribute to read the base path from");
  return m[1];
}

async function build(hugo, commit, publicDir) {
  step(`Running Hugo into ${path.relative(repoRoot, publicDir) || publicDir}`);
  const hugoRun = spawnSync(hugo, hugoArgs(["--destination", publicDir, "--cleanDestinationDir"]), {
    stdio: "inherit",
    env: hugoEnv(),
    timeout: 300_000,
  });
  if (hugoRun.status !== 0) throw new BuildError(`hugo exited with ${hugoRun.status ?? hugoRun.signal}`);

  step("Indexing with Pagefind");
  const pagefind = await import("pagefind");
  const { index, errors } = await pagefind.createIndex({});
  if (errors.length) throw new BuildError(`pagefind: ${errors.join("; ")}`);
  // Pages go in one at a time, in path order: addDirectory reads them in
  // parallel, and the index then depends on which file finished first.
  let pages = 0;
  for (const rel of listTree(publicDir).filter((f) => f.endsWith(".html"))) {
    const url = `/${rel.replace(/(^|\/)index\.html$/, "$1")}`;
    const added = await index.addHTMLFile({ url, content: fs.readFileSync(path.join(publicDir, rel), "utf8") });
    if (added.errors.length) throw new BuildError(`pagefind: ${rel}: ${added.errors.join("; ")}`);
    if (added.file) pages++;
  }
  const written = await index.writeFiles({ outputPath: path.join(publicDir, "pagefind") });
  if (written.errors.length) throw new BuildError(`pagefind: ${written.errors.join("; ")}`);
  await pagefind.close();
  console.log(`    ${pages} HTML files read`);

  step("Checking links");
  const { repo } = readManifest(JSON.parse(fs.readFileSync(path.join(siteDir, "pages.json"), "utf8")));
  const problems = checkSite({ publicDir, basePath: basePathOf(publicDir), repo, commit, paths: repoPaths(repoRoot) });
  if (problems.length) {
    for (const p of problems) console.error(`    ${p}`);
    throw new BuildError(`${problems.length} broken link${problems.length === 1 ? "" : "s"}`);
  }
  console.log("    all links resolve");
}

function listTree(dir, prefix = "") {
  const out = [];
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${ent.name}` : ent.name;
    if (ent.isDirectory()) out.push(...listTree(path.join(dir, ent.name), rel));
    else out.push(rel);
  }
  return out.sort();
}

function compareTrees(a, b) {
  const left = listTree(a);
  const right = listTree(b);
  const differences = [];
  const all = [...new Set([...left, ...right])].sort();
  for (const rel of all) {
    if (!left.includes(rel) || !right.includes(rel)) differences.push(`${rel}: only in one build`);
    else if (!fs.readFileSync(path.join(a, rel)).equals(fs.readFileSync(path.join(b, rel)))) differences.push(`${rel}: bytes differ`);
  }
  return differences;
}

function serve(hugo, commit) {
  const manifest = readManifest(JSON.parse(fs.readFileSync(path.join(siteDir, "pages.json"), "utf8")));
  const watched = manifest.pages.map((p) => path.join(repoRoot, p.source));
  if (manifest.media) watched.push(path.join(repoRoot, manifest.media));
  watched.push(path.join(siteDir, "pages.json"));
  let timer = null;
  for (const file of watched) {
    fs.watch(file, { recursive: false }, () => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        try {
          sync(commit);
        } catch (error) {
          console.error(`ERROR: ${error.message}`);
        }
      }, 100);
    });
  }
  step(`Serving on http://localhost:${args.port}/ (Ctrl-C stops)`);
  const child = spawn(hugo, hugoArgs([
      "server",
      "--port", args.port,
      "--baseURL", `http://localhost:${args.port}/`,
      "--destination", path.join(repoRoot, "target", "site", "serve"),
      "--cleanDestinationDir",
    ]), {
    stdio: "inherit",
    env: hugoEnv(),
  });
  const stop = () => child.kill("SIGTERM");
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
  child.on("exit", (code) => process.exit(code ?? 0));
}

async function main() {
  ensurePagefind();
  step("Fetching the pinned Hugo");
  const hugo = await ensureHugo({ repoRoot, siteDir, log: console.log });
  const commit = headCommit(repoRoot);
  step(`Syncing site/pages.json at ${commit.slice(0, 12)}`);
  sync(commit);
  if (args.serve) return serve(hugo, commit);

  const publicDir = path.resolve(args.out);
  await build(hugo, commit, publicDir);
  if (args["check-determinism"]) {
    const again = `${publicDir}.again`;
    await build(hugo, commit, again);
    step("Comparing the two builds");
    const differences = compareTrees(publicDir, again);
    fs.rmSync(again, { recursive: true, force: true });
    if (differences.length) {
      for (const d of differences) console.error(`    ${d}`);
      throw new BuildError("two builds of the same tree differ");
    }
    console.log("    byte-identical");
  }
  console.log(`==> Site built in ${path.relative(process.cwd(), publicDir) || publicDir}`);
}

main().catch((error) => {
  const known = error instanceof SyncError || error instanceof BuildError || error instanceof ToolError;
  console.error(`ERROR: ${known ? error.message : (error.stack ?? error)}`);
  process.exitCode = 1;
});
