// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import {
  buildLinkMap,
  collectAudit,
  discoverLoadCollector,
  linkMapCandidates,
  validateAuditReport,
} from "../../../scripts/aot/release-audit.mjs";
import { sha256File } from "../../../scripts/aot/release-lib.mjs";
import {
  descriptorForHost,
  tempDir,
  writeExecutableScript,
  writeJson,
  writeTinyElf,
} from "./helpers.mjs";

test("link map flags cover Linux, macOS and Windows", () => {
  const target = path.join("tmp", "out", "compact.map");
  assert.ok(linkMapCandidates("linux", target)[0].join(" ").includes("-Wl,-Map="));
  assert.ok(linkMapCandidates("darwin", target)[0].join(" ").includes("-Wl,-map,"));
  assert.ok(linkMapCandidates("win32", target)[0].join(" ").includes("\\"));
  assert.ok(linkMapCandidates("win32", target)[0].join(" ").startsWith("-C link-arg=/MAP:"));
  assert.throws(() => linkMapCandidates("aix", target), /unsupported host platform/);
});

test("buildLinkMap writes the map and retries the next linker flag variant", async (t) => {
  if (process.platform === "win32") {
    t.skip("fake cargo script uses a POSIX shebang");
    return;
  }
  const dir = tempDir(t);
  const out = path.join(dir, "compact.map");
  const fakeCargo = writeExecutableScript(
    dir,
    "fake-cargo.mjs",
    `
import fs from "node:fs";
import path from "node:path";
const args = process.argv.slice(2);
if (args[0] !== "rustc") { console.error("expected rustc"); process.exit(3); }
const flag = args.find((arg) => arg.startsWith("link-arg="));
if (!flag) { console.error("missing link-arg"); process.exit(2); }
const marker = path.join(${JSON.stringify(dir)}, "ran");
fs.writeFileSync(marker, flag + "\\n");
if (${JSON.stringify(process.platform)} === "linux" && flag.includes("-Map=")) {
  console.error("simulated first variant failure");
  process.exit(1);
}
const mapPath = flag.startsWith("link-arg=-Wl,-Map=")
  ? flag.slice("link-arg=-Wl,-Map=".length)
  : flag.startsWith("link-arg=-Wl,-Map,")
    ? flag.slice("link-arg=-Wl,-Map,".length)
    : flag.startsWith("link-arg=-Wl,-map,")
      ? flag.slice("link-arg=-Wl,-map,".length)
      : flag.slice("link-arg=-Wl,-map=".length);
fs.mkdirSync(path.dirname(mapPath), { recursive: true });
fs.writeFileSync(mapPath, "VMA LMA Size Align Out In Symbol\\n0000 0000 10 1 fake.o test\\n");
`,
  );
  const result = await buildLinkMap({ out, cargoCommand: fakeCargo, platform: process.platform, timeoutMs: 15_000 });
  assert.equal(result.map.path, path.resolve(out));
  assert.ok(result.map.size > 0);
  assert.equal(result.map.sha256, sha256File(out));
  const attempts = result.attempts.length;
  if (process.platform === "linux") {
    assert.equal(attempts, 2, "first Linux linker variant should fail and be retried");
    assert.equal(result.attempts[0].ok, false);
    assert.equal(result.attempts[1].ok, true);
  } else {
    assert.equal(attempts, 1);
  }
  const ran = fs.readFileSync(path.join(dir, "ran"), "utf8").trim();
  assert.match(ran, /link-arg=/);
});

test("discoverLoadCollector resolves platform collectors and fails closed when absent", (t) => {
  const dir = tempDir(t);
  writeJson(path.join(dir, "loads-macos.mjs"), {});
  const found = discoverLoadCollector("darwin", null, dir);
  assert.equal(found, path.resolve(dir, "loads-macos.mjs"));
  assert.throws(() => discoverLoadCollector("win32", null, dir), /no runtime load collector found/);
  const explicit = writeJson(path.join(dir, "custom.mjs"), {});
  assert.equal(discoverLoadCollector("win32", explicit, dir), path.resolve(explicit));
});

function writeCollectHarness(t, dir, { auditMode = "pass", collectorMode = "ok" } = {}) {
  const metadata = writeJson(path.join(dir, "metadata.json"), { packages: [], resolve: { nodes: [] } });
  const map = path.join(dir, "compact.map");
  fs.writeFileSync(map, "VMA LMA Size Align Out In Symbol\n0 0 10 1 fake.o test\n");
  const collector = writeExecutableScript(
    dir,
    "collector.mjs",
    `
import crypto from "node:crypto";
import fs from "node:fs";
const [output, binary] = process.argv.slice(2);
if (${JSON.stringify(collectorMode)} === "fail") { console.error("collector failed"); process.exit(1); }
const digest = (file) => crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const trace = {
  schema: "oxreact-audit-trace/1",
  complete: true,
  platform: ${JSON.stringify(process.platform)},
  rootPid: 7,
  processes: [{
    pid: 7, ppid: 0, exe: binary, sha256: digest(binary), state: "exited",
    loadedComplete: true, loaded: [{ path: binary, kind: "executable", sha256: digest(binary) }],
  }],
};
fs.writeFileSync(output, JSON.stringify(trace, null, 2) + "\\n");
`,
  );
  const audit = writeExecutableScript(
    dir,
    "audit.mjs",
    `
import crypto from "node:crypto";
import fs from "node:fs";
const args = process.argv.slice(2);
function take(flag) { const i = args.indexOf(flag); return i === -1 ? null : args[i + 1]; }
const binary = take("--binary");
const out = take("--out");
const digest = (file) => crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const mode = ${JSON.stringify(auditMode)};
const report = {
  schema: "oxreact-v8-exclusion-audit/1",
  milestone: "M8",
  package: "oxreact-compact",
  target: "test-target",
  verdict: mode === "fail" ? "fail" : "pass",
  passed: mode !== "fail",
  requiredEvidence: {
    rustGraph: true,
    imports: true,
    linkMap: true,
    runtimeTrace: mode !== "missing-layer",
    helpers: true,
  },
  evidence: { binary: { sha256: mode === "wrong-sha" ? "0".repeat(64) : digest(binary), v8Detected: false } },
  violations: mode === "fail" ? [{ layer: "binary", message: "V8 marker found" }] : [],
  missingEvidence: [],
  errors: [],
  summary: { checkedPackages: 1, checkedProcesses: 1, helperProcesses: 0, v8Findings: 0 },
};
fs.writeFileSync(out, JSON.stringify(report, null, 2) + "\\n");
`,
  );
  return { metadata, map, collector, audit };
}

test("collectAudit captures a trace, runs the auditor and validates the M8 report", async (t) => {
  const dir = tempDir(t);
  const harness = writeCollectHarness(t, dir);
  const binary = writeTinyElf(path.join(dir, "compact"), "not executed by fake collector\n");
  const out = path.join(dir, "collected", "audit.json");
  const result = await collectAudit({
    out,
    binary,
    map: harness.map,
    metadata: harness.metadata,
    collector: harness.collector,
    auditScript: harness.audit,
    platform: "linux-x64",
    timeoutMs: 15_000,
  });
  assert.equal(result.platform, "linux-x64");
  assert.equal(result.binary.sha256, sha256File(binary));
  assert.equal(result.report.verdict, "pass");
  assert.ok(fs.existsSync(path.join(dir, "collected", "runtime-load-trace.json")));
  assert.equal(JSON.parse(fs.readFileSync(out, "utf8")).milestone, "M8");
});

test("collectAudit fails closed on collector, audit and digest failures", async (t) => {
  const dir = tempDir(t);
  const binary = writeTinyElf(path.join(dir, "compact"), "fixture\n");
  const expectFailure = async (mode, pattern) => {
    const harness = writeCollectHarness(t, dir, mode);
    const out = path.join(dir, `out-${mode.auditMode}-${mode.collectorMode}`, "audit.json");
    await assert.rejects(
      collectAudit({
        out,
        binary,
        map: harness.map,
        metadata: harness.metadata,
        collector: harness.collector,
        auditScript: harness.audit,
        platform: "linux-x64",
        timeoutMs: 15_000,
      }),
      pattern,
    );
  };
  await expectFailure({ auditMode: "fail", collectorMode: "fail" }, /collector failed/);
  await expectFailure({ auditMode: "fail", collectorMode: "ok" }, /V8 exclusion audit failed/);
  await expectFailure({ auditMode: "wrong-sha", collectorMode: "ok" }, /does not match/);
  await expectFailure({ auditMode: "missing-layer", collectorMode: "ok" }, /requiredEvidence\.runtimeTrace|V8 exclusion audit failed/);
});

test("validateAuditReport requires every evidence layer and a matching binary digest", () => {
  const base = {
    schema: "oxreact-v8-exclusion-audit/1",
    milestone: "M8",
    package: "oxreact-compact",
    verdict: "pass",
    passed: true,
    requiredEvidence: { rustGraph: true, imports: true, linkMap: true, runtimeTrace: true, helpers: true },
    evidence: { binary: { sha256: "a".repeat(64), v8Detected: false } },
    violations: [],
    missingEvidence: [],
    errors: [],
    summary: { v8Findings: 0 },
  };
  assert.equal(validateAuditReport(base, { binarySha256: "a".repeat(64) }).ok, true);
  assert.equal(validateAuditReport({ ...base, requiredEvidence: {} }, { binarySha256: "a".repeat(64) }).ok, false);
  assert.equal(validateAuditReport({ ...base, verdict: "fail" }, { binarySha256: "a".repeat(64) }).ok, false);
  assert.equal(validateAuditReport(base, { binarySha256: "b".repeat(64) }).ok, false);
  assert.equal(validateAuditReport({ ...base, evidence: { binary: { sha256: "a".repeat(64), v8Detected: true } } }, { binarySha256: "a".repeat(64) }).ok, false);
});
