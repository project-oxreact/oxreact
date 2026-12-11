// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { PLATFORM_TARGETS } from "../../../scripts/npm/platforms.mjs";
import { distTag, isPublished, publishAll } from "../../../scripts/npm/publish.mjs";

function stage(version) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-npm-publish-"));
  const packages = [
    ...PLATFORM_TARGETS.map((target) => [`cli-${target.id}`, target.packageName]),
    ["vite-plugin", "@oxreact/vite-plugin"],
    ["oxreact", "@oxreact/cli"],
    ["tauri", "@oxreact/tauri"],
  ];
  for (const [id, name] of packages) {
    fs.mkdirSync(path.join(dir, id));
    fs.writeFileSync(path.join(dir, id, "package.json"), JSON.stringify({ name, version }));
  }
  return dir;
}

/**
 * A fake npm. `published` names answer `npm view`; everything else is a 404.
 * A successful `npm publish` makes the package visible after `delays[name]`
 * further `npm view` calls (default 0, so at once; Infinity means npm only
 * staged it). Names in `conflicts` fail with E409 "previously staged".
 */
function fakeNpm(published, { delays = {}, conflicts = new Set() } = {}) {
  const calls = [];
  const visibleIn = new Map([...published].map((name) => [name, 0]));
  const run = (args, options = {}) => {
    calls.push({ args, cwd: options.cwd ? path.basename(options.cwd) : null });
    if (args[0] === "view") {
      const name = args[1].slice(0, args[1].lastIndexOf("@"));
      const left = visibleIn.get(name);
      if (left === 0) return { status: 0, stdout: '"0.1.0"\n', stderr: "" };
      if (left !== undefined) visibleIn.set(name, left - 1);
      return { status: 1, stdout: "", stderr: "npm error code E404\nnpm error 404 Not Found" };
    }
    if (args[0] === "publish" && !args.includes("--dry-run")) {
      const { name } = JSON.parse(fs.readFileSync(path.join(options.cwd, "package.json"), "utf8"));
      if (conflicts.has(name)) {
        return {
          status: 1,
          stdout: "",
          stderr: `npm error code E409\nnpm error 409 Conflict - Cannot publish over previously staged version "0.1.0"`,
        };
      }
      visibleIn.set(name, delays[name] ?? 0);
      return { status: 0, stdout: `+ ${name}@0.1.0\n`, stderr: "" };
    }
    return { status: 0, stdout: "", stderr: "" };
  };
  return { run, calls };
}

/** A fake clock: `sleep` advances `now`, and records each wait. */
function fakeClock() {
  const clock = { time: 0, sleeps: [] };
  clock.now = () => clock.time;
  clock.sleep = (ms) => {
    clock.sleeps.push(ms);
    clock.time += ms;
  };
  return clock;
}

const quiet = { log: () => {}, echo: () => {} };

test("publishAll publishes platform packages first and skips versions npm already has", () => {
  const stageDir = stage("0.1.0");
  try {
    const npm = fakeNpm(new Set(["@oxreact/cli-darwin-arm64"]));
    const results = publishAll({ stageDir, run: npm.run, ...quiet, sleep: fakeClock().sleep });

    const publishes = npm.calls.filter((call) => call.args[0] === "publish");
    assert.deepEqual(
      publishes.map((call) => call.cwd),
      [
        ...PLATFORM_TARGETS.filter((t) => t.id !== "darwin-arm64").map((t) => `cli-${t.id}`),
        "vite-plugin",
        "oxreact",
        "tauri",
      ],
    );
    for (const call of publishes) {
      assert.deepEqual(call.args, ["publish", "--access", "public", "--tag", "latest", "--provenance"]);
    }
    assert.deepEqual(results[0], {
      name: "@oxreact/cli-darwin-arm64",
      version: "0.1.0",
      action: "skipped",
    });
    assert.equal(results.filter((r) => r.action === "published").length, 8);
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

test("a prerelease goes to the next dist-tag, and a dry run passes --dry-run", () => {
  assert.equal(distTag("0.2.0-rc.1"), "next");
  assert.equal(distTag("0.2.0"), "latest");
  const stageDir = stage("0.2.0-rc.1");
  try {
    const npm = fakeNpm(new Set());
    publishAll({ stageDir, run: npm.run, ...quiet, sleep: fakeClock().sleep, dryRun: true, provenance: false });
    const publish = npm.calls.find((call) => call.args[0] === "publish");
    assert.deepEqual(publish.args, ["publish", "--access", "public", "--tag", "next", "--dry-run"]);
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

test("an npm view failure other than a 404 stops the release", () => {
  const run = () => ({ status: 1, stdout: "", stderr: "npm error code E401\nnpm error 401 Unauthorized" });
  assert.throws(() => isPublished("oxreact", "0.1.0", run), /npm view oxreact@0\.1\.0 failed/);
});

test("a missing staged package stops the release before anything is published", () => {
  const stageDir = stage("0.1.0");
  try {
    fs.rmSync(path.join(stageDir, "vite-plugin"), { recursive: true });
    const npm = fakeNpm(new Set());
    assert.throws(() => publishAll({ stageDir, run: npm.run, ...quiet, sleep: fakeClock().sleep }), /missing staged package/);
    assert.deepEqual(npm.calls, []);
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

const staged = (id) => PLATFORM_TARGETS.find((t) => t.id === id).packageName;
const publishedNames = (npm) =>
  npm.calls.filter((call) => call.args[0] === "publish").map((call) => call.cwd);

test("a published version the registry serves is accepted at once, without waiting", () => {
  const stageDir = stage("0.1.0");
  try {
    const clock = fakeClock();
    const npm = fakeNpm(new Set());
    const results = publishAll({ stageDir, run: npm.run, ...quiet, ...clock });
    assert.equal(results.filter((r) => r.action === "published").length, 9);
    assert.deepEqual(clock.sleeps, []);
    // Every publish is followed by a view that asks the registry, not the cache.
    const views = npm.calls.filter((call) => call.args[0] === "view");
    assert.ok(views.every((call) => call.args.includes("--prefer-online")));
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

test("a version that becomes visible after a delay is waited for, then the release goes on", () => {
  const stageDir = stage("0.1.0");
  try {
    const first = PLATFORM_TARGETS[0];
    const clock = fakeClock();
    const npm = fakeNpm(new Set(), { delays: { [first.packageName]: 3 } });
    const results = publishAll({
      stageDir,
      run: npm.run,
      ...quiet,
      ...clock,
      pollMs: 15_000,
      timeoutMs: 600_000,
    });
    assert.deepEqual(clock.sleeps, [15_000, 15_000, 15_000]);
    assert.equal(results.filter((r) => r.action === "published").length, 9);
    assert.equal(publishedNames(npm).length, 9);
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

test("a version npm only staged stops the release before anything else is published", () => {
  const stageDir = stage("0.1.0");
  try {
    const second = PLATFORM_TARGETS[1];
    const clock = fakeClock();
    const npm = fakeNpm(new Set(), { delays: { [second.packageName]: Infinity } });
    assert.throws(
      () =>
        publishAll({ stageDir, run: npm.run, ...quiet, ...clock, pollMs: 15_000, timeoutMs: 600_000 }),
      (error) => {
        assert.ok(error.message.includes(`${second.packageName}@0.1.0`), error.message);
        assert.match(error.message, /may have staged it/);
        assert.ok(error.message.includes(`npm stage list ${second.packageName}`), error.message);
        assert.match(error.message, /npm stage approve <id>/);
        assert.match(error.message, /npmjs\.com/);
        return true;
      },
    );
    // It gave the registry the full ten minutes, then published nothing more:
    // in particular not @oxreact/cli, which pins the missing package.
    assert.equal(clock.time, 600_000);
    assert.deepEqual(publishedNames(npm), PLATFORM_TARGETS.slice(0, 2).map((t) => `cli-${t.id}`));
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

test("an E409 'previously staged' from npm publish fails with the same clear message", () => {
  const stageDir = stage("0.1.0");
  try {
    const target = PLATFORM_TARGETS[2];
    const npm = fakeNpm(new Set(), { conflicts: new Set([target.packageName]) });
    assert.throws(
      () => publishAll({ stageDir, run: npm.run, ...quiet, sleep: fakeClock().sleep }),
      (error) => {
        assert.ok(error.message.includes(`${target.packageName}@0.1.0`), error.message);
        assert.match(error.message, /already staged/);
        assert.ok(error.message.includes(`npm stage list ${target.packageName}`), error.message);
        assert.match(error.message, /npm stage approve <id>/);
        assert.doesNotMatch(error.message, /npm error/);
        return true;
      },
    );
    assert.deepEqual(publishedNames(npm), PLATFORM_TARGETS.slice(0, 3).map((t) => `cli-${t.id}`));
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

test("a failed npm view while waiting is retried, and named if the version never shows up", () => {
  const stageDir = stage("0.1.0");
  try {
    const clock = fakeClock();
    const name = staged(PLATFORM_TARGETS[0].id);
    let published = false;
    const run = (args, options = {}) => {
      if (args[0] === "publish") {
        published = true;
        return { status: 0, stdout: `+ ${name}@0.1.0\n`, stderr: "" };
      }
      return published
        ? { status: 1, stdout: "", stderr: "npm error code E503\nnpm error 503 Service Unavailable" }
        : { status: 1, stdout: "", stderr: "npm error code E404\nnpm error 404 Not Found" };
    };
    assert.throws(
      () => publishAll({ stageDir, run, ...quiet, ...clock, pollMs: 60_000, timeoutMs: 120_000 }),
      /Last npm view error:[\s\S]*E503/,
    );
    assert.equal(clock.time, 120_000);
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});

test("a dry run neither waits for the registry nor checks it after publishing", () => {
  const stageDir = stage("0.1.0");
  try {
    const clock = fakeClock();
    const npm = fakeNpm(new Set());
    publishAll({ stageDir, run: npm.run, ...quiet, ...clock, dryRun: true });
    assert.deepEqual(clock.sleeps, []);
    const kinds = npm.calls.map((call) => call.args[0]);
    // Each package: one view before its dry-run publish, none after.
    assert.deepEqual(kinds, Array(9).fill(["view", "publish"]).flat());
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});
