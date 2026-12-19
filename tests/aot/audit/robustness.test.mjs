// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { AuditInputError, parseRuntimeTrace } from "../../../scripts/aot/audit-parse.mjs";
import { runAudit } from "../../../scripts/aot/audit.mjs";
import {
  makeCleanCandidate,
  makeTempDir,
  writeElf,
  writePe,
  writeText,
  writeTrace,
} from "./fixtures.mjs";

function temp(t, prefix = "oxreact-robust-") {
  const dir = makeTempDir(prefix);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function audit(candidate, overrides = {}) {
  return runAudit({
    milestone: "M8",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: candidate.trace,
    ...overrides,
  });
}

function digestFile(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function writeRaw(filePath, content) {
  fs.writeFileSync(filePath, content);
  return {
    format: null,
    file: path.basename(filePath),
    sha256: digestFile(filePath),
    bytes: fs.statSync(filePath).size,
  };
}

function linuxV2Trace(dir, candidate, { rawContent = null, accounting = null, rawFile = "trace.json.strace" } = {}) {
  const tracePath = path.join(dir, "trace.json");
  const rawPath = path.join(dir, rawFile);
  const defaultRaw = `100 execve("${candidate.binary}", ["app"], 0x0) = 0\n100 +++ exited with 0 +++\n`;
  const raw = rawContent ?? defaultRaw;
  fs.writeFileSync(rawPath, raw);
  const rawCapture = {
    format: "strace",
    file: path.basename(rawPath),
    sha256: digestFile(rawPath),
    bytes: fs.statSync(rawPath).size,
  };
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
      accounting: accounting ?? {
        processes: 1,
        helpers: 0,
        modules: 1,
        syscalls: 2,
        threads: 0,
        straceFollowForks: true,
      },
      rawCapture,
    },
  });
  return { tracePath, rawPath };
}

test("version 2 Linux raw capture binding is verified and tampering fails closed", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);
  const { tracePath, rawPath } = linuxV2Trace(dir, candidate);
  const report = audit(candidate, { trace: tracePath });
  assert.equal(report.verdict, "pass", JSON.stringify({ violations: report.violations, errors: report.errors }));
  assert.equal(report.evidence.runtimeTrace.collectorVersion, "2");
  assert.equal(report.evidence.runtimeTrace.rawCapture.verified, true);
  assert.equal(report.evidence.runtimeTrace.rawCapture.format, "strace");
  assert.match(report.evidence.runtimeTrace.traceSha256, /^[0-9a-f]{64}$/);
  assert.equal(report.evidence.runtimeTrace.moduleAccounting.processDigestsVerified, true);
  assert.equal(report.evidence.runtimeTrace.moduleAccounting.moduleDigestsVerified, true);
  assert.equal(report.evidence.runtimeTrace.moduleAccounting.markerScansComplete, true);
  assert.equal(report.evidence.runtimeTrace.moduleAccounting.loadedEntries, 1);
  assert.equal(report.evidence.runtimeTrace.processAccounting.helperCount, 0);
  assert.equal(report.summary.checkedModules, 2);

  fs.appendFileSync(rawPath, "100 mprotect(0x1, 4, PROT_READ) = 0\n");
  const tampered = audit(candidate, { trace: tracePath });
  assert.equal(tampered.verdict, "fail");
  assert.ok(tampered.errors.some((item) => item.layer === "runtimeTrace" && item.code === "raw-capture-invalid"));

  fs.rmSync(rawPath);
  const missing = audit(candidate, { trace: tracePath });
  assert.equal(missing.verdict, "fail");
  assert.ok(missing.missingEvidence.some((item) => item.layer === "runtimeTrace"));

  const other = temp(t, "oxreact-robust-accounting-");
  const candidate2 = makeCleanCandidate(other);
  const badAccounting = linuxV2Trace(other, candidate2, {
    accounting: { processes: 1, helpers: 1, modules: 1, syscalls: 2, threads: 0, straceFollowForks: true },
  });
  assert.throws(() => parseRuntimeTrace(badAccounting.tracePath), (error) =>
    error instanceof AuditInputError && error.code === "unverifiable-trace");
  const badReport = audit(candidate2, { trace: badAccounting.tracePath });
  assert.equal(badReport.verdict, "fail");

  const badRaw = temp(t, "oxreact-robust-raw-path-");
  const candidate3 = makeCleanCandidate(badRaw);
  const traversal = linuxV2Trace(badRaw, candidate3);
  const traceJson = JSON.parse(fs.readFileSync(traversal.tracePath, "utf8"));
  traceJson.collector.rawCapture.file = "../escape.strace";
  fs.writeFileSync(traversal.tracePath, JSON.stringify(traceJson));
  assert.throws(() => parseRuntimeTrace(traversal.tracePath), (error) =>
    error instanceof AuditInputError && error.code === "unverifiable-trace");
});

test("version 2 Windows and macOS raw capture accounts for helpers and module lists", (t) => {
  const winDir = temp(t, "oxreact-robust-win-");
  const win = makeCleanCandidate(winDir, { format: "pe" });
  const winTracePath = path.join(winDir, "trace.json");
  const winRawPath = path.join(winDir, "capture.json");
  const winCapture = {
    rootPid: 100,
    rootExe: win.binary,
    rootExitCode: 0,
    timedOut: false,
    error: null,
    snapshots: 3,
    processes: [
      { pid: 100, ppid: 0, exe: win.binary, exitCode: 0 },
      { pid: 101, ppid: 100, exe: win.helper, exitCode: null },
    ],
    modules: {
      100: [win.binary, win.lib],
      101: [win.helper, win.lib],
    },
  };
  fs.writeFileSync(winRawPath, JSON.stringify(winCapture));
  writeTrace(winTracePath, {
    platform: "windows",
    processes: [
      { pid: 100, ppid: 0, exe: win.binary, state: "exited", loadedComplete: true, loaded: [{ path: win.lib, kind: "library" }] },
      { pid: 101, ppid: 100, exe: win.helper, state: "exited", loadedComplete: true, loaded: [{ path: win.lib, kind: "library" }] },
    ],
    collector: {
      name: "loads-windows",
      version: "2",
      mechanism: "powershell-cim-module-poll",
      helperAccounting: "process-tree-poll",
      hostPlatform: "windows",
      hostArch: "x86_64",
      capturedAt: "2026-01-01T00:00:00.000Z",
      command: [win.binary],
      exitCode: 0,
      timedOut: false,
      accounting: {
        processes: 2,
        helpers: 1,
        modules: 2,
        pollIntervalMs: 15,
        moduleListsComplete: true,
        snapshots: 3,
      },
      rawCapture: {
        format: "windows-capture",
        file: path.basename(winRawPath),
        sha256: digestFile(winRawPath),
        bytes: fs.statSync(winRawPath).size,
      },
    },
  });
  const winReport = audit(win, { trace: winTracePath });
  assert.equal(winReport.verdict, "pass", JSON.stringify({ violations: winReport.violations, errors: winReport.errors }));
  assert.equal(winReport.evidence.runtimeTrace.rawCapture.verified, true);
  assert.equal(winReport.evidence.runtimeTrace.processAccounting.helperCount, 1);
  assert.equal(winReport.evidence.runtimeTrace.moduleAccounting.loadedEntries, 2);
  fs.writeFileSync(winRawPath, JSON.stringify({ ...winCapture, modules: { 100: [win.binary, win.lib], 101: [win.helper] } }));
  // Rebind the digest so the raw content mismatch itself is what fails.
  const winJson = JSON.parse(fs.readFileSync(winTracePath, "utf8"));
  winJson.collector.rawCapture.sha256 = digestFile(winRawPath);
  winJson.collector.rawCapture.bytes = fs.statSync(winRawPath).size;
  fs.writeFileSync(winTracePath, JSON.stringify(winJson));
  const winMismatch = audit(win, { trace: winTracePath });
  assert.equal(winMismatch.verdict, "fail");
  assert.ok(winMismatch.errors.some((item) => item.code === "raw-capture-invalid"));

  const macDir = temp(t, "oxreact-robust-mac-");
  const mac = makeCleanCandidate(macDir, { format: "macho" });
  const macTracePath = path.join(macDir, "trace.json");
  const macRawPath = path.join(macDir, "trace.json.dyld.log");
  const macRaw = `dyld[100]: <0x1> ${mac.lib}\ndyld[101]: <0x2> ${mac.lib}\n`;
  fs.writeFileSync(macRawPath, macRaw);
  writeTrace(macTracePath, {
    platform: "macos",
    processes: [
      { pid: 100, ppid: 0, exe: mac.binary, state: "exited", loadedComplete: true, loaded: [{ path: mac.lib, kind: "library" }] },
      { pid: 101, ppid: 100, exe: mac.helper, state: "exited", loadedComplete: true, loaded: [{ path: mac.lib, kind: "library" }] },
    ],
    collector: {
      name: "loads-macos",
      version: "2",
      mechanism: "dyld-print-libraries+ps-process-poll",
      helperAccounting: "process-tree-poll",
      hostPlatform: "macos",
      hostArch: "x86_64",
      capturedAt: "2026-01-01T00:00:00.000Z",
      command: [mac.binary],
      exitCode: 0,
      timedOut: false,
      accounting: {
        processes: 2,
        helpers: 1,
        modules: 2,
        pollIntervalMs: 5,
        snapshots: 3,
        stableSnapshots: 2,
      },
      rawCapture: {
        format: "dyld-log",
        file: path.basename(macRawPath),
        sha256: digestFile(macRawPath),
        bytes: fs.statSync(macRawPath).size,
      },
    },
  });
  const macReport = audit(mac, { trace: macTracePath });
  assert.equal(macReport.verdict, "pass", JSON.stringify({ violations: macReport.violations, errors: macReport.errors }));
  assert.equal(macReport.evidence.runtimeTrace.rawCapture.verified, true);
  assert.equal(macReport.evidence.runtimeTrace.processAccounting.helperCount, 1);
  assert.equal(macReport.evidence.runtimeTrace.moduleAccounting.loadedEntries, 2);
  fs.rmSync(macRawPath);
  const macMissing = audit(mac, { trace: macTracePath });
  assert.equal(macMissing.verdict, "fail");
});

test("module format, architecture, duplicate accounting and truncated marker scans fail closed", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);

  const wrongPlatformDir = temp(t, "oxreact-robust-format-");
  const wrongPlatform = makeCleanCandidate(wrongPlatformDir);
  const peLib = writePe(path.join(wrongPlatformDir, "wrong.dll"));
  writeTrace(wrongPlatform.trace, {
    platform: "linux",
    processes: [{
      pid: 100,
      ppid: 0,
      exe: wrongPlatform.binary,
      state: "exited",
      loadedComplete: true,
      loaded: [{ path: peLib, kind: "library" }],
    }],
  });
  const formatReport = audit(wrongPlatform);
  assert.equal(formatReport.verdict, "fail");
  assert.ok(formatReport.violations.some((item) => item.kind === "trace-module-format-mismatch"));

  const wrongArchDir = temp(t, "oxreact-robust-arch-");
  const wrongArch = makeCleanCandidate(wrongArchDir);
  const armLib = writeElf(path.join(wrongArchDir, "arm64.so"), { arch: 183 });
  writeTrace(wrongArch.trace, {
    platform: "linux",
    processes: [{
      pid: 100,
      ppid: 0,
      exe: wrongArch.binary,
      state: "exited",
      loadedComplete: true,
      loaded: [{ path: armLib, kind: "library" }],
    }],
  });
  const archReport = audit(wrongArch);
  assert.equal(archReport.verdict, "fail");
  assert.ok(archReport.violations.some((item) => item.kind === "trace-module-architecture-mismatch"));

  const helperDir = temp(t, "oxreact-robust-helper-");
  const helperCase = makeCleanCandidate(helperDir);
  const peHelper = writePe(path.join(helperDir, "wrong-helper.exe"));
  writeTrace(helperCase.trace, {
    platform: "linux",
    processes: [
      { pid: 100, ppid: 0, exe: helperCase.binary, state: "exited", loadedComplete: true, loaded: [{ path: helperCase.lib, kind: "library" }] },
      { pid: 101, ppid: 100, exe: peHelper, state: "exited", loadedComplete: true, loaded: [{ path: helperCase.lib, kind: "library" }] },
    ],
  });
  const helperReport = audit(helperCase);
  assert.equal(helperReport.verdict, "fail");
  assert.ok(helperReport.violations.some((item) => item.kind === "trace-module-format-mismatch" && item.details?.role === "helper"));

  const duplicateTrace = path.join(dir, "duplicate-loaded.json");
  writeTrace(duplicateTrace, {
    processes: [{
      pid: 100,
      ppid: 0,
      exe: candidate.binary,
      state: "exited",
      loadedComplete: true,
      loaded: [
        { path: candidate.lib, kind: "library" },
        { path: candidate.lib, kind: "library" },
      ],
    }],
  });
  assert.throws(() => parseRuntimeTrace(duplicateTrace), (error) =>
    error instanceof AuditInputError && error.code === "unverifiable-trace");

  const markerDir = temp(t, "oxreact-robust-marker-");
  const marker = makeCleanCandidate(markerDir);
  writeElf(marker.binary, { markers: ["v8::internal::Isolate"], stripped: true });
  writeTrace(marker.trace, {
    platform: "linux",
    processes: [{
      pid: 100,
      ppid: 0,
      exe: marker.binary,
      state: "exited",
      loadedComplete: true,
      loaded: [{ path: marker.lib, kind: "library" }],
    }],
  });
  const markerReport = audit(marker);
  assert.equal(markerReport.verdict, "fail");
  assert.ok(markerReport.violations.some((item) => item.kind === "marker-scan-incomplete"));
  assert.ok(markerReport.violations.some((item) => item.kind === "v8-binary-marker"));
  assert.equal(markerReport.evidence.runtimeTrace.moduleAccounting.markerScansComplete, false);
});
