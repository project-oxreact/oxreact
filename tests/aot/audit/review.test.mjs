// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { runAudit } from "../../../scripts/aot/audit.mjs";
import { reviewRoot } from "../../../scripts/aot/audit-review.mjs";
import { makeCleanCandidate, makeTempDir, writeTrace } from "./fixtures.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const reviewScript = path.join(repoRoot, "scripts/aot/audit-review.mjs");

function temp(t, prefix = "oxreact-review-") {
  const dir = makeTempDir(prefix);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function writeReviewFixture(root) {
  const specs = [
    ["linux-x64", "elf", "x86_64"],
    ["darwin-arm64", "macho", "aarch64"],
    ["win32-x64", "pe", "x86_64"],
  ];
  for (const [platformId, format, hostArch] of specs) {
    const dir = path.join(root, platformId);
    const candidate = makeCleanCandidate(dir, { format, hostArch });
    const report = runAudit({
      milestone: "M8",
      packageName: "oxreact-compact",
      binary: candidate.binary,
      metadata: candidate.metadata,
      map: candidate.map,
      trace: candidate.trace,
    });
    assert.equal(report.verdict, "pass", `${platformId}: ${JSON.stringify(report.violations)}`);
    fs.writeFileSync(path.join(dir, "audit.json"), `${JSON.stringify(report, null, 2)}\n`);
    fs.copyFileSync(candidate.trace, path.join(dir, "runtime-load-trace.json"));
  }
}

function mutateJson(filePath, mutate) {
  const data = JSON.parse(fs.readFileSync(filePath, "utf8"));
  mutate(data);
  fs.writeFileSync(filePath, `${JSON.stringify(data, null, 2)}\n`);
}

test("review validates all three platform reports/traces and emits a sanitized summary", (t) => {
  const root = temp(t);
  writeReviewFixture(root);
  const review = reviewRoot(root);
  assert.equal(review.schema, "oxreact-v8-exclusion-review/1");
  assert.equal(review.summary.platforms, 3);
  assert.equal(review.summary.allPassing, true);
  assert.equal(review.summary.reportsPassing, 3);
  assert.equal(review.summary.totalProcesses, 6);
  assert.equal(review.summary.totalHelpers, 3);
  assert.deepEqual(review.issues, []);
  for (const platform of review.platforms) {
    assert.equal(platform.checks.reportConsistent, true);
    assert.equal(platform.checks.binaryBinding, true);
    assert.equal(platform.checks.allModulesInspected, true);
    assert.equal(platform.runtime.processDigestsVerified, true);
    assert.equal(platform.runtime.moduleDigestsVerified, true);
    assert.equal(platform.runtime.markerScansComplete, true);
  }
  const serialized = JSON.stringify(review);
  assert.equal(serialized.includes(root), false, "summary must not contain the input directory path");
  assert.equal(serialized.includes(os.tmpdir()), false);

  const out = path.join(root, "out", "verification-summary.json");
  const md = path.join(root, "out", "verification-summary.md");
  const cli = spawnSync(process.execPath, [reviewScript, "--root", root, "--out", out, "--md", md, "--json"], {
    encoding: "utf8",
    timeout: 20000,
  });
  assert.equal(cli.status, 0, cli.stderr);
  assert.equal(fs.existsSync(out), true);
  assert.equal(fs.existsSync(md), true);
  const written = fs.readFileSync(out, "utf8");
  assert.equal(written.includes(root), false);
  assert.match(fs.readFileSync(md, "utf8"), /Three-platform V8-exclusion audit review/);
});

test("review fails closed on report, module, digest and helper count corruption", (t) => {
  const root = temp(t);
  writeReviewFixture(root);
  const copyRoot = (prefix) => {
    const parent = temp(t, prefix);
    const copy = path.join(parent, "root");
    fs.cpSync(root, copy, { recursive: true });
    return copy;
  };

  const summaryMutated = copyRoot("oxreact-review-summary-");
  mutateJson(path.join(summaryMutated, "linux-x64", "audit.json"), (data) => {
    data.summary.checkedModules += 1;
  });
  const summaryReview = reviewRoot(summaryMutated);
  assert.equal(summaryReview.summary.allPassing, false);
  assert.ok(summaryReview.issues.some((issue) => issue.includes("summary module count mismatch")));

  const moduleMutated = copyRoot("oxreact-review-module-");
  mutateJson(path.join(moduleMutated, "win32-x64", "audit.json"), (data) => {
    data.evidence.runtimeTrace.modules[0].status = "fail";
  });
  const moduleReview = reviewRoot(moduleMutated);
  assert.equal(moduleReview.summary.allPassing, false);
  assert.ok(moduleReview.issues.some((issue) => issue.includes("module inspection has failures")));

  const digestMutated = copyRoot("oxreact-review-digest-");
  mutateJson(path.join(digestMutated, "darwin-arm64", "runtime-load-trace.json"), (data) => {
    data.processes[0].loaded[0].sha256 = "0".repeat(64);
  });
  const digestReview = reviewRoot(digestMutated);
  assert.equal(digestReview.summary.allPassing, false);
  assert.ok(digestReview.issues.some((issue) => issue.includes("trace loaded module digest mismatch")));
  assert.ok(digestReview.issues.some((issue) => issue.includes("traceSha256")));

  const helperMutated = copyRoot("oxreact-review-helper-");
  mutateJson(path.join(helperMutated, "linux-x64", "audit.json"), (data) => {
    data.evidence.runtimeTrace.helperCount += 1;
  });
  const helperReview = reviewRoot(helperMutated);
  assert.equal(helperReview.summary.allPassing, false);
  assert.ok(helperReview.issues.some((issue) => issue.includes("helper count mismatch")));
});

test("review verifies a version 2 bound raw capture and rejects sidecar tampering", (t) => {
  const root = temp(t);
  const dir = path.join(root, "linux-x64");
  const candidate = makeCleanCandidate(dir);
  const rawPath = path.join(dir, "runtime-load-trace.json.strace");
  fs.writeFileSync(rawPath, `100 execve("${candidate.binary}", ["app"], 0x0) = 0\n100 +++ exited with 0 +++\n`);
  const tracePath = path.join(dir, "runtime-load-trace.json");
  const digest = crypto.createHash("sha256").update(fs.readFileSync(rawPath)).digest("hex");
  writeTrace(tracePath, {
    platform: "linux",
    processes: [{
      pid: 100,
      ppid: 0,
      exe: candidate.binary,
      state: "exited",
      loadedComplete: true,
      loaded: [{ path: candidate.lib, kind: "library" }],
    }],
    collector: {
      name: "loads-linux",
      version: "2",
      mechanism: "strace",
      helperAccounting: "strace-follow-forks",
      hostPlatform: "linux",
      hostArch: "x86_64",
      capturedAt: "2026-01-01T00:00:00.000Z",
      command: [candidate.binary],
      exitCode: 0,
      timedOut: false,
      accounting: {
        processes: 1,
        helpers: 0,
        modules: 1,
        syscalls: 2,
        threads: 0,
        straceFollowForks: true,
      },
      rawCapture: {
        format: "strace",
        file: path.basename(rawPath),
        sha256: digest,
        bytes: fs.statSync(rawPath).size,
      },
    },
  });
  const report = runAudit({
    milestone: "M8",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: tracePath,
  });
  assert.equal(report.verdict, "pass");
  fs.writeFileSync(path.join(dir, "audit.json"), `${JSON.stringify(report, null, 2)}\n`);
  const review = reviewRoot(root, { platformIds: ["linux-x64"] });
  assert.equal(review.summary.allPassing, true, JSON.stringify(review.issues));
  assert.equal(review.summary.rawCaptureBoundPlatforms, 1);
  assert.equal(review.platforms[0].runtime.rawCapture.mode, "bound");
  assert.equal(review.platforms[0].runtime.rawCapture.verified, true);
  assert.equal(review.platforms[0].runtime.traceDigestBound, true);
  assert.equal(JSON.stringify(review).includes("rootExe"), false);

  fs.appendFileSync(rawPath, "100 mprotect(0x1, 4, PROT_READ) = 0\n");
  const tampered = reviewRoot(root, { platformIds: ["linux-x64"] });
  assert.equal(tampered.summary.allPassing, false);
  assert.ok(tampered.issues.some((issue) => issue.includes("raw capture")));
});

test(
  "review passes the downloaded three-platform gate reports without paths leaking into the summary",
  {
    skip:
      !fs.existsSync(path.join(repoRoot, "target/aot/gates/linux-x64/audit.json")) ||
      !fs.existsSync(path.join(repoRoot, "target/aot/gates/darwin-arm64/audit.json")) ||
      !fs.existsSync(path.join(repoRoot, "target/aot/gates/win32-x64/audit.json")),
  },
  () => {
    const review = reviewRoot(path.join(repoRoot, "target/aot/gates"));
    assert.equal(review.summary.allPassing, true, JSON.stringify(review.issues));
    assert.equal(review.summary.platforms, 3);
    assert.equal(review.summary.reportsPassing, 3);
    assert.ok(review.summary.totalProcesses >= 3);
    assert.equal(review.summary.legacyRawUnboundPlatforms.length <= 3, true);
    const serialized = JSON.stringify(review);
    assert.equal(serialized.includes(repoRoot), false);
    assert.equal(serialized.includes("/home/runner"), false);
    assert.equal(serialized.includes("C:\\\\runner"), false);
    for (const platform of review.platforms) {
      assert.equal(platform.runtime.rawCapture.mode === "legacy-mismatch" || platform.runtime.rawCapture.mode === "bound" && !platform.runtime.rawCapture.verified, false);
    }
  },
);
