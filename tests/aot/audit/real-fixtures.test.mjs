// SPDX-License-Identifier: MIT
// Optional integration checks against real fixtures in this checkout. They are
// skipped on a clean tree without built candidates/maps; when present they run
// the real Linux collector and audit the real fixture artifacts.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { parseLinkMap } from "../../../scripts/aot/audit-parse.mjs";
import { runAudit } from "../../../scripts/aot/audit.mjs";
import { makeTempDir, writeLldMap, writeMetadata, writeText } from "./fixtures.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const fixtureDir = path.join(repoRoot, "target/aot/linux/catalog");
const fullBinary = path.join(fixtureDir, "oxreact-compact");
const windowBinary = path.join(fixtureDir, "oxreact-compact-window");
const fullMap = path.join(fixtureDir, "full.map");
const windowMap = path.join(fixtureDir, "window.map");
const fixtureMetadata = path.join(fixtureDir, "metadata.json");
const loadsLinux = path.join(repoRoot, "scripts/aot/loads-linux.mjs");

function temp(t, prefix) {
  const dir = makeTempDir(prefix);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function findStrace() {
  const candidates = [];
  if (process.env.STRACE) candidates.push(process.env.STRACE);
  const bundled = path.join(repoRoot, "target/aot/tools/usr/bin/strace");
  if (fs.existsSync(bundled)) candidates.push(bundled);
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  const probe = spawnSync("strace", ["-V"], { encoding: "utf8", timeout: 5000 });
  return probe.error ? null : "strace";
}

function collectTrace(outPath, binary, strace, args = ["--third-party-notices"]) {
  const env = { ...process.env };
  if (path.isAbsolute(strace)) {
    const dir = path.dirname(strace);
    env.PATH = `${dir}${path.delimiter}${env.PATH ?? ""}`;
    env.STRACE = strace;
  }
  const result = spawnSync(process.execPath, [loadsLinux, outPath, binary, ...args], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
    timeout: 30000,
    maxBuffer: 16 * 1024 * 1024,
  });
  assert.equal(result.status, 0, `real collector failed: ${result.stderr ?? result.error?.message}`);
  assert.ok(fs.existsSync(outPath), "collector did not write trace");
}

test(
  "real fixture linker maps parse cleanly and the V8 reference map is flagged",
  {
    skip:
      !fs.existsSync(fullMap) ||
      !fs.existsSync(windowMap) ||
      !fs.existsSync(path.join(repoRoot, "target/aot/v8.map")),
  },
  () => {
    const full = parseLinkMap(fullMap);
    assert.equal(full.format, "lld");
    assert.equal(full.v8Detected, false);
    assert.ok(full.mappedInputs > 100000);
    assert.ok(full.scanComplete);

    const window = parseLinkMap(windowMap);
    assert.equal(window.format, "lld");
    assert.equal(window.v8Detected, false);
    assert.ok(window.mappedInputs > 100000);
    assert.ok(window.scanComplete);

    const reference = parseLinkMap(path.join(repoRoot, "target/aot/v8.map"));
    assert.equal(reference.format, "lld");
    assert.equal(reference.v8Detected, true);
    assert.ok(reference.findings.length > 0);
  },
);

test(
  "real Linux compact fixture is collected and audited as V8-free",
  {
    skip:
      process.platform !== "linux" ||
      !fs.existsSync(fullBinary) ||
      !fs.existsSync(fullMap) ||
      !fs.existsSync(fixtureMetadata) ||
      !findStrace(),
  },
  (t) => {
    const dir = temp(t, "oxreact-real-audit-");
    const strace = findStrace();
    const trace = path.join(dir, "real-full.json");
    collectTrace(trace, fullBinary, strace);
    const report = runAudit({
      milestone: "M8",
      packageName: "oxreact-compact",
      binary: fullBinary,
      metadata: fixtureMetadata,
      map: fullMap,
      trace,
    });
    assert.equal(report.verdict, "pass", JSON.stringify({ violations: report.violations, errors: report.errors }));
    assert.equal(report.evidence.runtimeTrace.platform, "linux");
    assert.equal(report.evidence.runtimeTrace.collector.name, "loads-linux");
    assert.equal(report.evidence.runtimeTrace.complete, true);
    assert.equal(report.evidence.runtimeTrace.mainExeMatched, true);
    assert.equal(report.evidence.rustGraph.featureClosure.verified, true);
    assert.ok(report.evidence.runtimeTrace.modules.length > 0);
    assert.equal(report.summary.v8Findings, 0);
  },
);

test(
  "real Linux window fixture proves --no-default-features against fresh metadata",
  {
    skip:
      process.platform !== "linux" ||
      !fs.existsSync(windowBinary) ||
      !fs.existsSync(windowMap) ||
      !fs.existsSync(fullBinary) ||
      !fs.existsSync(fixtureMetadata) ||
      !findStrace(),
  },
  (t) => {
    const dir = temp(t, "oxreact-real-window-audit-");
    const strace = findStrace();
    const trace = path.join(dir, "real-window.json");
    collectTrace(trace, windowBinary, strace);

    const claimedBad = runAudit({
      milestone: "M8",
      packageName: "oxreact-compact",
      binary: windowBinary,
      metadata: fixtureMetadata,
      map: windowMap,
      trace,
      noDefaultFeatures: true,
    });
    assert.equal(claimedBad.verdict, "fail");
    assert.ok(claimedBad.violations.some((item) => item.kind === "feature-closure"));

    const cargo = spawnSync("cargo", ["metadata", "--format-version", "1", "--locked", "--no-default-features"], {
      cwd: repoRoot,
      encoding: "utf8",
      timeout: 90000,
      maxBuffer: 64 * 1024 * 1024,
    });
    if (cargo.error || cargo.status !== 0) return;
    const metadata = writeText(path.join(dir, "metadata-nodefault.json"), cargo.stdout);
    const good = runAudit({
      milestone: "M8",
      packageName: "oxreact-compact",
      binary: windowBinary,
      metadata,
      map: windowMap,
      trace,
      noDefaultFeatures: true,
    });
    assert.equal(good.verdict, "pass", JSON.stringify({ violations: good.violations, errors: good.errors }));
    assert.deepEqual(good.evidence.rustGraph.featureClosure.activeFeatures, []);
    assert.equal(good.summary.helperProcesses, 0);
  },
);

test(
  "real Linux collector accounts for actual helper processes instead of dropping them",
  {
    skip:
      process.platform !== "linux" ||
      !fs.existsSync("/bin/sh") ||
      !fs.existsSync("/bin/true") ||
      !findStrace(),
  },
  (t) => {
    const dir = temp(t, "oxreact-real-helper-");
    const strace = findStrace();
    const tracePath = path.join(dir, "helper-loads.json");
    collectTrace(tracePath, "/bin/sh", strace, ["-c", "/bin/true & /bin/true; wait"]);
    const trace = JSON.parse(fs.readFileSync(tracePath, "utf8"));
    assert.equal(trace.complete, true);
    assert.equal(trace.platform, "linux");
    assert.equal(trace.collector.name, "loads-linux");
    assert.equal(trace.collector.helperAccounting, "strace-follow-forks");
    assert.ok(trace.processes.length >= 3, `expected root and two helpers, saw ${trace.processes.length}`);
    assert.ok(trace.processes.slice(1).every((proc) => proc.ppid === trace.processes[0].pid));
    assert.ok(trace.processes.slice(1).some((proc) => proc.exe.endsWith("/true")));
    const metadata = path.join(dir, "metadata.json");
    writeMetadata(metadata, {
      root: "oxreact-compact",
      rootDeps: [{ name: "rquickjs" }],
      packages: [{ name: "rquickjs", version: "0.15.0", deps: [] }],
    });
    const map = writeLldMap(path.join(dir, "link.map"));
    const report = runAudit({
      milestone: "M2",
      packageName: "oxreact-compact",
      binary: fs.realpathSync("/bin/sh"),
      metadata,
      map,
      trace: tracePath,
    });
    assert.equal(report.verdict, "pass", JSON.stringify({ violations: report.violations, errors: report.errors }));
    assert.equal(report.summary.helperProcesses, trace.processes.length - 1);
    assert.equal(report.evidence.runtimeTrace.rawCapture.verified, true);
    assert.equal(report.evidence.runtimeTrace.processAccounting.helperCount, trace.processes.length - 1);
    assert.ok(report.evidence.runtimeTrace.modules.length >= trace.processes.length);
  },
);
