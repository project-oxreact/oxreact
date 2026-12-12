#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Publishes the staged packages under target/npm/stage/ (scripts/npm/stage.mjs)
// to npm: the released platform packages first, so `@oxreact/cli`'s
// optionalDependencies resolve the moment it appears, then
// @oxreact/vite-plugin, then @oxreact/cli, then @oxreact/tauri.
// Nothing depends on the optional Tauri shim, so it goes last: a failure to
// publish it cannot hold back oxreact.
//
// A version npm already has is skipped, so a release that failed part-way can
// be run again. A prerelease version (one with a "-", such as 0.2.0-rc.1) goes
// to the "next" dist-tag; a plain publish would make it "latest" for everyone.
//
// `npm publish` can exit 0 and print "+ name@version" for a version npm only
// staged (it then waits for approval with 2FA), and `@oxreact/cli` pins its
// platform packages exactly, so publishing it while one of them is missing
// breaks installs for everyone. The registry also serves a new version some
// minutes after the publish. So the script publishes every package that comes
// before `@oxreact/cli`, waits for all of them together (one shared deadline,
// not one wait per package), and stops, naming each one the registry does not
// serve, before it publishes `@oxreact/cli`. Then it publishes the rest and
// waits for them the same way. A dry run does not wait.
//
// Usage:
//   node scripts/npm/publish.mjs [--stage-dir <dir>] [--dry-run] [--no-provenance]

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { npmCommand } from "./npm-command.mjs";
import { JS_PACKAGES, RELEASED_TARGETS, REPO_ROOT } from "./platforms.mjs";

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
    ...RELEASED_TARGETS.map((target) => path.join(stageDir, `cli-${target.id}`)),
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

/** How often to ask the registry, and how long to wait in all, after a batch of publishes. */
export const VISIBLE_POLL_MS = 15_000;
export const VISIBLE_TIMEOUT_MS = 20 * 60_000;

function sleepSync(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

const STAGED_HINT =
  "npm may have staged it instead of publishing it: run 'npm stage list <name>' and " +
  "'npm stage approve <id>' (needs 2FA), or check the package on npmjs.com.";

/**
 * Polls until the registry serves every package in `pending`, against one
 * deadline for all of them. A failed `npm view` counts as "not yet"; the last
 * one is reported if the wait runs out.
 */
function waitUntilVisible(pending, { run, sleep, now, intervalMs, timeoutMs, log }) {
  const start = now();
  let missing = pending;
  let lastError = "";
  for (;;) {
    const still = [];
    for (const item of missing) {
      try {
        if (!isPublished(item.name, item.version, run)) still.push(item);
      } catch (error) {
        still.push(item);
        lastError = error instanceof Error ? error.message : String(error);
      }
    }
    missing = still;
    if (missing.length === 0) return;
    const waited = now() - start;
    if (waited >= timeoutMs) {
      const names = missing.map((item) => `${item.name}@${item.version}`);
      throw new Error(
        `npm publish succeeded, but the registry has not served ${names.join(", ")} ` +
          `after ${Math.round(waited / 1000)} s. ${STAGED_HINT}\n` +
          missing.map((item) => `  npm stage list ${item.name}`).join("\n") +
          `\nNothing after ${missing.length === 1 ? "it" : "them"} was published; run the release again once ` +
          `${missing.length === 1 ? "it is" : "they are"} live.` +
          (lastError ? `\nLast npm view error: ${lastError}` : ""),
      );
    }
    log(
      `waiting for ${missing.map((item) => `${item.name}@${item.version}`).join(", ")} ` +
        `to appear on the registry (${Math.round(waited / 1000)} s)`,
    );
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
  // Everything before @oxreact/cli, then @oxreact/cli and what follows it.
  const cliAt = staged.findIndex((pkg) => pkg.name === "@oxreact/cli");
  const batches = cliAt < 0 ? [staged] : [staged.slice(0, cliAt), staged.slice(cliAt)];
  const results = [];
  for (const batch of batches) {
    const pending = [];
    for (const { dir, name, version } of batch) {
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
          throw new Error(
            `npm refused to publish ${name}@${version}: it is already staged. ${STAGED_HINT}\n` +
              `  npm stage list ${name}\nNothing after it was published; run the release again once it is live.`,
          );
        }
        throw new Error(`npm publish failed for ${name}@${version}`);
      }
      results.push({ name, version, action: dryRun ? "dry-run" : "published", tag });
      if (!dryRun) pending.push({ name, version });
    }
    if (pending.length > 0) {
      waitUntilVisible(pending, { run, sleep, now, intervalMs: pollMs, timeoutMs, log });
      log(`on the registry: ${pending.map((item) => `${item.name}@${item.version}`).join(", ")}`);
    }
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
