// SPDX-License-Identifier: MIT
// Check observations from the packaged applications and native installers.
// These are developer-hook rehearsals. Production signing is gated separately.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { hostArchName, readJsonFile } from "./release-lib.mjs";

const digest = value => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
const bytes = value => Number.isSafeInteger(value) && value > 0;
const apps = ["shell","counter","virtual-list","shadcn","workbench","excalidraw"];

function packaged(evidence, fixtures, results) {
  for (const rows of [fixtures, results]) {
    assert.ok(Array.isArray(rows) && rows.length === 3 * apps.length, "expected all 18 packaged variants");
  }
  for (const name of apps) {
    let input;
    for (const variant of ["A","B","C"]) {
      const matches = row => row?.name === name && row.variant === variant;
      const f = fixtures.find(matches);
      const r = results.find(matches);
      const key = name + " " + variant;
      assert.ok(f?.hooks === true && !f.error && r?.passed === true && !r.error, key + " absent or failed");
      input ??= f.input;
      assert.ok(digest(input) && input === f.input, key + " web inputs differ");
      const runtime = evidence.report.artifacts[variant === "A" ? "reference" : "compact"].artifact;
      assert.ok(f.templateSha256 === runtime.sha256 && f.runtimeBytes === runtime.size, key + " template mismatch");
      assert.equal(f.compiled, variant === "C" && name !== "shell", key + " unexpected compilation mode");
      assert.ok(digest(f.packSha256) && bytes(f.packBytes), key + " missing pack identity");
      assert.ok(digest(f.executableSha256) && r.sha256 === f.executableSha256 && bytes(f.wholeExecutableBytes),
        key + " executable mismatch");
      if (variant !== "A") {
        assert.ok(Number.isFinite(r.diffRatio) && r.diffRatio >= 0 && r.diffRatio <= 0.005, key + " screenshot mismatch");
        if (name === "excalidraw") assert.equal(r.reopened, true, key + " no persistence check");
      }
    }
  }
}

function installed(evidence, report) {
  const [os, arch] = evidence.platform.split("-");
  const kind = {linux:"AppImage",darwin:"Dmg",win32:"Nsis"}[os];
  const target = (os === "win32" ? "windows" : os) + "-" + hostArchName(arch);
  assert.ok(kind && report?.schema === 1 && report.kind === kind && report.target === target, "installer target mismatch");
  assert.ok(report.ephemeralOnly === true && report.developerHooks === true && report.offline === true,
    "expected an offline rehearsal with disposable credentials");
  assert.ok(report.damagedUpdateRejected === true && report.storagePreserved === true,
    "failed update or retained storage unverified");
  assert.ok(Array.isArray(report.releases) && report.releases.length === 2, "missing installation pair");
  const [old, next] = report.releases;
  for (const release of report.releases) {
    assert.ok(digest(release?.sha256) && bytes(release.imageBytes) && bytes(release.executableBytes), "missing installer identity");
  }
  assert.notEqual(old.sha256, next.sha256, "identical installers");
  assert.deepEqual([old.version, next.version], ["1.0.0", "1.1.0"]);
  assert.deepEqual(report.launches, [old.version, old.version, next.version, old.version, old.version]);
  assert.equal(report.templateSha256, evidence.compactSha, "installer template mismatch");
}

export function checkDesktopEvidence(platform, evidence, comparisons, installation) {
  function check(criterion, paths, validate, summary) {
    if (!evidence) return criterion.block(platform + " requires paired build evidence");
    const files = paths.map(name => path.join(path.dirname(evidence.file), name));
    for (const [i, file] of files.entries()) {
      if (!fs.existsSync(file)) return criterion.block(platform + " missing " + paths[i]);
    }
    try {
      const reports = files.map(file => readJsonFile(file));
      if (validate === installed && reports[0]?.schema === 1 && !Object.hasOwn(reports[0], "templateSha256")) {
        return criterion.block(platform + " installation report lacks template digest");
      }
      validate(evidence, ...reports);
      criterion.pass(platform + " " + summary);
    } catch (error) {
      criterion.fail(platform + " " + error.message);
    }
  }
  check(comparisons, ["apps/fixtures.json","apps/packaged.json"], packaged, "all 18 packaged variants matched");
  check(installation, ["installation.json"], installed, "five installed launches with rollback and retained storage");
}
