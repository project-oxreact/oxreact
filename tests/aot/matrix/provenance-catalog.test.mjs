// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { sha256Hex, sha256File } from "../../../scripts/aot/matrix-pack.mjs";
import { verifyCatalogProvenance, collectMatrixProvenance } from "../../../scripts/aot/matrix-provenance.mjs";
import {
  COMPACT_ABI_MARKER_PREFIX, COMPACT_DEV_MARKER, COMPACT_SEALED_MARKER,
  expectedRustArch, expectedRustOs,
} from "../../../scripts/aot/matrix-runtime.mjs";

const plain = "oxreact-compact";
const uiir = "oxreact-compact-uiir";
const sealed = "oxreact-compact-window";
const engineBuild = "quickjs-ng/test";
const record = (bits) => `OXREACT_COMPACT_CAPS_V1:${bits}\0`;

function fixture(t, id = uiir, {
  windows = process.platform === "win32",
  marker = record(id === sealed ? "000" : id === uiir ? "110" : "100"),
  prefix = "",
  tools = id !== sealed,
} = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-audit-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const runtimeBin = path.join(dir, id + (windows ? ".EXE" : ""));
  const platform = windows ? "windows" : expectedRustOs();
  const abi = COMPACT_ABI_MARKER_PREFIX + engineBuild;
  const data = Buffer.from(prefix + marker + abi + "\0" + (tools ? COMPACT_DEV_MARKER : COMPACT_SEALED_MARKER));
  fs.writeFileSync(runtimeBin, data);
  const sha256 = sha256Hex(data);
  const arch = expectedRustArch();
  const pass = { status: "pass", v8Detected: false };
  const activeFeatures = id === sealed ? [] : id === uiir ? ["uiir", "developer-tools"] : ["default", "developer-tools"];
  const audit = {
    schema: "oxreact-v8-exclusion-audit/1", package: plain, passed: true, verdict: "pass",
    violations: [], missingEvidence: [], errors: [],
    evidence: {
      rustGraph: { ...pass, root: { name: plain }, featureClosure: { activeFeatures, verified: true, violations: [] } },
      imports: { ...pass },
      linkMap: { ...pass, scanComplete: true },
      binary: {
        ...pass, sizeBytes: data.length, sha256, bits: 64, endian: "le", architecture: arch,
        format: { windows: "pe", linux: "elf", macos: "macho" }[platform],
        markerScan: { complete: true, bytesScanned: data.length },
      },
      runtimeTrace: {
        ...pass, complete: true, platform, mainExeMatched: true,
        processes: [{ role: "main", loadedComplete: true, sha256 }],
      },
    },
  };
  const catalog = { schema: 2, revision: "abc123", variants: [id], toolchain: "rustc", requireUiirReceiver: id === uiir };
  const descriptor = {
    engine: "quickjs-ng", engineBuild, os: platform, arch,
    capabilities: { schema: 1, developerTools: id !== sealed, uiirReceiver: id === uiir, appRuntime: false },
  };
  const catalogPath = path.join(dir, "catalog.json");
  const auditPath = path.join(dir, id + ".audit.json");
  function verify(options = {}) {
    fs.writeFileSync(catalogPath, JSON.stringify(catalog));
    fs.writeFileSync(auditPath, JSON.stringify(audit));
    return verifyCatalogProvenance({ runtimeBin, runtimeSha256: sha256, ...options });
  }
  return { verify, catalog, audit, descriptor, runtimeBin, catalogPath, auditPath };
}

function rejected(result, reason) {
  assert.equal(result.status, "invalid");
  assert.equal(result.valid, false);
  assert.match(result.errors.join("\n"), reason);
}

test("schema 2 binds all three profiles to their audit, embedded capabilities and descriptor", (t) => {
  for (const id of [plain, uiir, sealed]) {
    const f = fixture(t, id);
    const result = f.verify({ runtimeDescriptor: f.descriptor });
    assert.equal(result.valid, true, result.errors.join("\n"));
    assert.deepEqual(result.capabilities, f.descriptor.capabilities);
    assert.equal(result.audit.sha256, sha256File(f.auditPath));
    assert.equal(result.catalogSha256, sha256File(f.catalogPath));
    assert.equal(result.schema, 2);
    assert.equal(result.requireUiirReceiver, id === uiir);
    assert.equal(result.scope, "catalog-and-image");
    f.catalog.requireUiirReceiver = false;
    assert.equal(f.verify().valid, true);
    f.catalog.requireUiirReceiver = true;
    if (id !== uiir) rejected(f.verify(), /policy/);
  }
});

test("Windows executable suffix is excluded from ids and sibling audit filenames", (t) => {
  const f = fixture(t, uiir, { windows: true, prefix: "x".repeat(1024 * 1024 - 10) });
  const result = f.verify({ runtimeDescriptor: f.descriptor });
  assert.equal(result.valid, true, result.errors.join("\n"));
  assert.equal(result.imageName, uiir);
  assert.equal(result.audit.path, f.auditPath);
  f.catalog.variants = [uiir + ".exe"];
  rejected(f.verify(), /variant/);
});

test("schema 2 fails closed for invalid policies, duplicate ids and path traversal", (t) => {
  const f = fixture(t);
  const initial = structuredClone(f.catalog);
  for (const update of [
    { schema: 3 }, { schema: 1 }, { revision: " " }, { toolchain: "bad\nversion" },
    { requireUiirReceiver: undefined }, { requireUiirReceiver: "false" }, { requireUiirReceiver: null },
    { policy: "unrecognized" }, { variants: [] }, { variants: [uiir, uiir] }, { variants: [plain] },
    { variants: [uiir, "../escape"] }, { variants: [uiir, "..\\escape"] },
  ]) {
    Object.assign(f.catalog, update);
    rejected(f.verify(), /catalog|policy|variant/i);
    for (const key of Object.keys(update)) delete f.catalog[key];
    Object.assign(f.catalog, initial);
  }
  fs.writeFileSync(f.catalogPath, "null");
  rejected(verifyCatalogProvenance({ runtimeBin: f.runtimeBin }), /schema/);
});

test("active features must match both selected and sibling profiles", (t) => {
  const f = fixture(t);
  const closure = f.audit.evidence.rustGraph.featureClosure;
  for (const features of [[], ["developer-tools"], ["uiir"], ["uiir", "developer-tools", "app-runtime"], null]) {
    closure.activeFeatures = features;
    rejected(f.verify(), /feature closure/);
  }
  closure.activeFeatures = ["developer-tools", "uiir"];
  f.catalog.variants.push(plain);
  rejected(f.verify(), /Missing sibling/);
  const sibling = path.join(path.dirname(f.runtimeBin), plain + ".audit.json");
  fs.writeFileSync(sibling, JSON.stringify(f.audit));
  rejected(f.verify(), /feature closure/);
  const other = structuredClone(f.audit);
  other.evidence.rustGraph.featureClosure.activeFeatures = ["developer-tools"];
  fs.writeFileSync(sibling, JSON.stringify(other));
  rejected(f.verify(), /Conflicting/);
});

test("invalid markers cannot be rescued by a matching audit, environment strings or probe", (t) => {
  for (const marker of [
    "", "OXREACT_UIIR_PLAN OXREACT_UIIR_STATS", record("100"), record("010"), record("111"),
    record("110") + record("110"), "OXREACT_COMPACT_CAPS_V2:110\0", "OXREACT_COMPACT_CAPS_V1:110",
  ]) {
    const f = fixture(t, uiir, { marker });
    rejected(f.verify({ runtimeDescriptor: f.descriptor }), /capabilit/i);
  }
  rejected(fixture(t, uiir, { tools: false }).verify(), /ABI/);
  const f = fixture(t);
  f.verify();
  f.descriptor.capabilities.uiirReceiver = false;
  const result = collectMatrixProvenance({ runtimeBin: f.runtimeBin, runtimeDescriptor: f.descriptor });
  assert.equal(result.valid, false);
  rejected(result.catalog, /descriptor/);
});

test("probe, current bytes, trace, closure and all V8 layers are independently checked", (t) => {
  const f = fixture(t);
  rejected(f.verify({ runtimeSha256: "0".repeat(64) }), /SHA-256 mismatch/);
  rejected(f.verify({ runtimeSizeBytes: 1 }), /size mismatch/);
  const evidence = f.audit.evidence;
  for (const [object, key, bad] of [
    [f.audit, "violations", ["leak"]], [evidence.rustGraph, "featureClosure", undefined],
    [evidence.rustGraph.featureClosure, "verified", false], [evidence.linkMap, "scanComplete", false],
    [evidence.binary, "architecture", "unknown"], [evidence.binary.markerScan, "complete", false],
    [evidence.runtimeTrace.processes[0], "sha256", "f".repeat(64)],
    [evidence.runtimeTrace, "processes", [...evidence.runtimeTrace.processes, ...evidence.runtimeTrace.processes]],
    ...Object.values(evidence).map((layer) => [layer, "v8Detected", true]),
  ]) {
    const original = object[key];
    object[key] = bad;
    rejected(f.verify(), /layer|trace|evidence|violations|closure/);
    object[key] = original;
  }
  fs.appendFileSync(f.runtimeBin, "changed");
  rejected(f.verify(), /SHA-256 mismatch/);
  rejected(f.verify({ runtimeSha256: null }), /SHA-256 mismatch/);
});

test("historical schema 1 is diagnostic only and direct probes need no catalog", (t) => {
  const f = fixture(t, plain, { marker: "" });
  assert.equal(verifyCatalogProvenance({ runtimeBin: f.runtimeBin }).status, "not-supplied");
  f.catalog.schema = 1;
  delete f.catalog.requireUiirReceiver;
  delete f.audit.evidence.rustGraph.featureClosure;
  const result = f.verify();
  assert.equal(result.valid, true);
  assert.equal(result.scope, "legacy-diagnostic");
  assert.equal(result.capabilities, null);
  f.audit.evidence.imports.v8Detected = true;
  rejected(f.verify(), /imports/);
});

test("real M4 templates match both schema 2 policies", { skip: !process.env.OXREACT_M4_DIR }, () => {
  const dir = process.env.OXREACT_M4_DIR;
  for (const id of [sealed, plain, uiir]) {
    const runtimeBin = path.join(dir, id + (process.platform === "win32" ? ".exe" : ""));
    const result = verifyCatalogProvenance({
      runtimeBin, runtimeSha256: sha256File(runtimeBin),
      catalogPath: path.join(dir, id === uiir ? "require.json" : "prune.json"),
    });
    assert.equal(result.valid, true, result.errors.join("\n"));
    assert.equal(result.capabilities.uiirReceiver, id === uiir);
    assert.equal(result.capabilities.developerTools, id !== sealed);
  }
});
