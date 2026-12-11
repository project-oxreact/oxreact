#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Publishes the staged packages under target/npm/stage/ (scripts/npm/stage.mjs)
// to npm: the six platform packages first, so `@oxreact/cli`'s
// optionalDependencies resolve the moment it appears, then
// @oxreact/vite-plugin, then @oxreact/cli, then @oxreact/tauri.
// Nothing depends on the optional Tauri shim, so it goes last: a failure to
// publish it cannot hold back oxreact.
//
// A version npm already has is skipped, so a release that failed part-way can
// be run again. After each publish the script waits until the registry serves
// the version, and stops if it never does: `npm publish` can exit 0 and print
// "+ name@version" for a version npm only staged (it then waits for approval
// with 2FA), and a package that pins a missing version is broken for everyone
// who installs it. Nothing else is published after such a failure. A prerelease version (one with a "-", such as 0.2.0-rc.1) goes
// to the "next" dist-tag; a plain publish would make it "latest" for everyone.
//
// Usage:
//   node scripts/npm/publish.mjs [--stage-dir <dir>] [--dry-run] [--no-provenance]

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { npmCommand } from "./npm-command.mjs";
import { JS_PACKAGES, PLATFORM_TARGETS, REPO_ROOT } from "./platforms.mjs";

/** Runs npm and returns `{ status, stdout, stderr }`. */
function runNpm(args, options = {}) {
  const { command, args: fullArgs } = npmCommand("npm", args);
  const res = spawnSync(command, fullArgs, { encoding: "utf8", shell: false, ...options });
  if (res.error) throw new Error(`failed to run npm ${args.join(" ")}: ${res.error.message}`);
  return { status: res.status, stdout: res.stdout ?? "", stderr: res.stderr ?? "" };
}

/** The staged package directories, in publish order. */
export function publishOrder(stageDir) {
  return [
    ...PLATFORM_TARGETS.map((target) => path.join(stageDir, `cli-${target.id}`)),
    ...["vite-plugin", "oxreact", "tauri"].map((id) => {
      if (!JS_PACKAGES.some((pkg) => pkg.id === id)) throw new Error(`unknown JS package ${id}`);
      return path.join(stageDir, id);
    }),
  ];
}

export function distTag(version) {
  return version.includes("-") ? "next" : "latest";
}

/** Whether npm already has `name@version`. Any failure other than a 404 is an error. */
export function isPublished(name, version, run = runNpm) {
  const res = run(["view", `${name}@${version}`, "version", "--json", "--prefer-online"]);
  if (res.status === 0) return res.stdout.trim() !== "";
  if (/\bE404\b|404 Not Found/.test(res.stderr)) return false;
  throw new Error(`npm view ${name}@${version} failed:\n${res.stderr}`);
}

/** How long to wait for the registry to serve a version after publishing it. */
export const VISIBLE_POLL_MS = 15_000;
export const VISIBLE_TIMEOUT_MS = 10 * 60_000;

function sleepSync(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function stagedHelp(name) {
  return (
    `npm may have staged it instead of publishing it: run 'npm stage list ${name}' and ` +
    `'npm stage approve <id>' (needs 2FA), or check the package on npmjs.com. ` +
    `Nothing after it was published; run the release again once it is live.`
  );
}

/**
 * Polls until the registry serves `name@version`. A failed `npm view` counts
 * as "not yet"; the last one is reported if the version never shows up.
 */
function waitUntilVisible(name, version, { run, sleep, now, intervalMs, timeoutMs, log }) {
  const start = now();
  let lastError = "";
  for (;;) {
    try {
      if (isPublished(name, version, run)) return;
      lastError = "";
    } catch (error) {
      lastError = error instanceof Error ? error.message : String(error);
    }
    const waited = now() - start;
    if (waited >= timeoutMs) {
      throw new Error(
        `${name}@${version}: npm publish succeeded, but the registry has not served the version ` +
          `after ${Math.round(waited / 1000)} s. ${stagedHelp(name)}` +
          (lastError ? `\nLast npm view error: ${lastError}` : ""),
      );
    }
    log(`waiting for ${name}@${version} to appear on the registry (${Math.round(waited / 1000)} s)`);
    sleep(Math.min(intervalMs, timeoutMs - waited));
  }
}

export function publishAll({
  stageDir = path.join(REPO_ROOT, "target/npm/stage"),
  dryRun = false,
  provenance = true,
  run = runNpm,
  log = console.log,
  echo = (text, stream) => stream.write(text),
  sleep = sleepSync,
  now = Date.now,
  pollMs = VISIBLE_POLL_MS,
  timeoutMs = VISIBLE_TIMEOUT_MS,
} = {}) {
  // Read every manifest first, so a missing package stops the release before
  // anything is published.
  const staged = publishOrder(stageDir).map((dir) => {
    const manifest = path.join(dir, "package.json");
    if (!fs.existsSync(manifest)) {
      throw new Error(`missing staged package ${manifest}; run scripts/npm/stage.mjs --require-all first`);
    }
    const { name, version } = JSON.parse(fs.readFileSync(manifest, "utf8"));
    return { dir, name, version };
  });
  const results = [];
  for (const { dir, name, version } of staged) {
    if (isPublished(name, version, run)) {
      log(`skip ${name}@${version}: already on npm`);
      results.push({ name, version, action: "skipped" });
      continue;
    }
    const tag = distTag(version);
    const args = ["publish", "--access", "public", "--tag", tag];
    if (provenance) args.push("--provenance");
    if (dryRun) args.push("--dry-run");
    log(`${dryRun ? "would publish" : "publish"} ${name}@${version} (${tag})`);
    const res = run(args, { cwd: dir, stdio: ["ignore", "pipe", "pipe"] });
    if (res.stdout) echo(res.stdout, process.stdout);
    if (res.stderr) echo(res.stderr, process.stderr);
    if (res.status !== 0) {
      if (/\bE409\b|previously staged/i.test(res.stderr)) {
        throw new Error(`npm refused to publish ${name}@${version}: it is already staged. ${stagedHelp(name)}`);
      }
      throw new Error(`npm publish failed for ${name}@${version}`);
    }
    if (!dryRun) {
      waitUntilVisible(name, version, { run, sleep, now, intervalMs: pollMs, timeoutMs, log });
      log(`${name}@${version} is on the registry`);
    }
    results.push({ name, version, action: dryRun ? "dry-run" : "published", tag });
  }
  return results;
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const argv = process.argv.slice(2);
  const options = { dryRun: false, provenance: true };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--stage-dir") options.stageDir = path.resolve(argv[++i]);
    else if (argv[i] === "--dry-run") options.dryRun = true;
    else if (argv[i] === "--no-provenance") options.provenance = false;
    else {
      console.error(`Unknown argument: ${argv[i]}`);
      process.exit(2);
    }
  }
  try {
    publishAll(options);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  }
}
