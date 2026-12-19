// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { CATEGORIES } from "../../../scripts/aot/ledger-common.mjs";
import { measureArtifact } from "../../../scripts/aot/ledger-lib.mjs";
import {
  assertReconciles,
  fixturesDir,
  makeAppendedBinary,
  makeTempDir,
  repoRoot,
} from "./helpers.mjs";

// The pinned image and map are a pair. A subsequent instrumented host
// build can replace target/dist without regenerating the reference map.
const pinned = path.join(repoRoot, "target/aot/v8-reference");
const runtimePath = fs.existsSync(pinned) ? pinned : path.join(repoRoot, "target/dist/oxreact-runtime");
const mapPath = path.join(repoRoot, "target/aot/v8.map");
const available = fs.existsSync(runtimePath) && fs.existsSync(mapPath);

test("actual Linux runtime and lld map attribute non-overlapping V8/ICU bytes", { skip: !available, timeout: 180_000 }, async () => {
  const runtimeBytes = fs.statSync(runtimePath).size;
  const ledger = await measureArtifact({
    artifactPath: runtimePath,
    mapPath,
    compression: "gzip-9",
    timeoutMs: 120_000,
    fixture: "runtime-reference",
    variant: "A",
  });
  assert.equal(ledger.artifact.kind, "binary");
  assert.equal(ledger.artifact.container.kind, "elf");
  assert.equal(ledger.runtimeBytes, runtimeBytes);
  assert.equal(ledger.wholeBytes, runtimeBytes);
  assert.equal(ledger.wholeExecutableBytes, runtimeBytes);
  assert.equal(ledger.artifact.runtime.sha256.length, 64);
  assert.equal(typeof ledger.compressedBytes, "number");
  assert.ok(ledger.compression["gzip-9"].bytes > 0 && ledger.compression["gzip-9"].bytes < runtimeBytes);

  const attribution = ledger.attribution;
  assert.ok(attribution, "map attribution present");
  assert.equal(attribution.containerKind, "elf");
  assert.equal(attribution.addressSpaceOnly, false);
  assert.equal(attribution.totalBytes, runtimeBytes);
  assert.deepEqual(Object.keys(attribution.categories), CATEGORIES);
  assertReconciles(ledger);
  const categories = attribution.categories;
  assert.ok(categories.v8 > 1_000_000, "V8 bytes attributed");
  assert.ok(categories.icu > 1_000_000, "ICU bytes separated from V8");
  assert.ok(categories.v8 > categories.icu);
  assert.ok(categories["host-bindings"] > 0);
  assert.ok(categories.style > 0);
  assert.ok(categories.layout > 0);
  assert.ok(categories.text > 0);
  assert.ok(categories.gpu > 0);
  assert.ok(categories.assets > 0);
  assert.ok(categories.codecs > 0);
  assert.ok(categories.platform > 0);
  assert.ok(categories["dev-tooling"] > 0);
  assert.ok(categories.shared > 0);
  assert.ok(categories.unknown > 0 && categories.unknown < runtimeBytes * 0.05, "unknown bytes stay bounded and explained");
  assert.ok(categories.v8 + categories.icu > runtimeBytes * 0.3, "V8+ICU is a substantial but not double-counted share");
  assert.ok(categories.v8 + categories.icu < runtimeBytes);

  assert.equal(attribution.diagnostics.shared.bytes, 0);
  assert.equal(attribution.diagnostics.clippedInputBytes, 0);
  assert.equal(attribution.diagnostics.clippedSymbolBytes, 0);
  assert.ok(attribution.diagnostics.folded.ranges > 0);
  assert.ok(attribution.diagnostics.folded.bytes > 0);
  assert.ok(attribution.diagnostics.folded.duplicateRows > 0);
  assert.ok(attribution.diagnostics.tlsRelativeSymbols > 0);
  assert.ok(attribution.diagnostics.symbolAttributedBytes > 0);
  assert.ok(attribution.diagnostics.inputAttributedBytes > 0);
  assert.ok(attribution.diagnostics.sectionGapBytes > 0);
  assert.ok(attribution.diagnostics.unknown.reasons["internal-merged-constants"] > 0);
  assert.ok(attribution.diagnostics.unknown.reasons["section-gap"] > 0);
  assert.ok(attribution.diagnostics.unknown.reasons["unmapped-file"] > 0);
  assert.ok((attribution.diagnostics.unknown.reasons["uncategorized-crate"] ?? 0) <= 128 * 1024);
  assert.equal(attribution.diagnostics.warnings.length, 0);
  assert.ok(attribution.mapVirtualBytes > attribution.totalBytes);
  assert.ok(attribution.nonFileMapBytes > 0);
  assert.ok(attribution.sections.length >= 30);
  assert.ok(attribution.stats.symbols > 1000);
  assert.ok(attribution.stats.inputs > 1000);

  const owners = new Set(attribution.owners.map((entry) => entry.owner));
  for (const owner of ["v8", "icu", "oxreact_host", "oxreact_js", "style", "oxreact_layout",
    "parley_engine", "wgpu_core", "oxreact_assets", "rav1d", "clap_builder", "std"]) {
    assert.ok(owners.has(owner), `owner ${owner} present in detailed attribution`);
  }
  const v8Owner = attribution.owners.find((entry) => entry.owner === "v8");
  assert.equal(v8Owner.category, "v8");
  assert.ok(v8Owner.symbolBytes > 0 && v8Owner.inputOnlyBytes > 0);
  const icuOwner = attribution.owners.find((entry) => entry.owner === "icu");
  assert.equal(icuOwner.category, "icu");
  assert.ok(icuOwner.bytes > 1_000_000);
});

test("actual runtime with appended pack reconciles map image, padding, pack and trailer", { skip: !available, timeout: 180_000 }, async () => {
  const dir = makeTempDir();
  try {
    const runtime = fs.readFileSync(runtimePath);
    const packBytes = fs.readFileSync(path.join(fixturesDir, "basic.oxpak"));
    const appended = makeAppendedBinary(runtime, packBytes);
    const artifactPath = path.join(dir, "runtime-appended");
    fs.writeFileSync(artifactPath, appended);

    const ledger = await measureArtifact({
      artifactPath,
      mapPath,
      compression: "none",
      timeoutMs: 120_000,
    });
    assert.equal(ledger.artifact.kind, "appended-binary");
    assert.equal(ledger.runtimeBytes, runtime.length, "ELF image end must recover the exact runtime byte size");
    assert.equal(ledger.artifact.runtime.source, "container-image-end");
    assert.equal(ledger.packBytes, packBytes.length);
    assert.equal(ledger.distribution.trailerBytes, 32);
    assert.equal(ledger.distribution.prePackPaddingBytes, 4096 - (runtime.length % 4096 === 0 ? 4096 : runtime.length % 4096));
    assert.equal(ledger.wholeBytes, appended.length);
    assert.equal(ledger.artifact.pack.container, "appended");
    assert.equal(ledger.pack.entryCount, 8);
    assert.equal(ledger.attribution.totalBytes, runtime.length);
    assertReconciles(ledger);
    assert.equal(ledger.attribution.categories.v8 + ledger.attribution.categories.icu > runtime.length * 0.3, true);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
