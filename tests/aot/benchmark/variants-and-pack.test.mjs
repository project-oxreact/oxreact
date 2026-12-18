// SPDX-License-Identifier: MIT
// Tests for .oxpak inspection (v1/v2/appended/malformed), real executable
// --aot-descriptor probing, A-F variant verification, pair checks, and
// runtime launch assertions.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  assertRuntimeLaunch,
  inspectArtifact,
  inspectOxpak,
  verifyPair,
} from "../../../scripts/aot/benchmark-variants.mjs";

const alignUp = (n, align) => Math.ceil(n / align) * align;

/** Builds a valid v1 or v2 .oxpak buffer with the given [{ path, data }] entries. */
function buildSyntheticOxpak(entries, { version = 1 } = {}) {
  const sorted = [...entries].sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  const count = sorted.length;
  const headerSize = 32;
  const indexOffset = 32;
  const indexBytes = count * 32;
  const v2Overhead = version === 2 ? 8 + count * 32 : 0;
  const stringsOffset = indexOffset + indexBytes + v2Overhead;

  const pathBufs = sorted.map((e) => Buffer.from(e.path, "utf8"));
  const pathOffsets = [];
  let strCursor = 0;
  for (const buf of pathBufs) {
    pathOffsets.push(strCursor);
    strCursor += buf.length;
  }
  const stringsBuf = Buffer.concat(pathBufs);
  const dataOffset = alignUp(stringsOffset + stringsBuf.length, 64);

  const dataChunks = [];
  const dataOffsets = [];
  let dataCursor = 0;
  for (const e of sorted) {
    const buf = Buffer.isBuffer(e.data) ? e.data : Buffer.from(e.data, "utf8");
    const aligned = alignUp(dataCursor, 8);
    if (aligned > dataCursor) dataChunks.push(Buffer.alloc(aligned - dataCursor));
    dataCursor = aligned;
    dataOffsets.push(dataCursor);
    dataChunks.push(buf);
    dataCursor += buf.length;
  }

  const totalLen = dataOffset + dataCursor;
  const out = Buffer.alloc(totalLen);
  const magic = version === 2
    ? Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x02, 0x00, 0x00])
    : Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x01, 0x00, 0x00]);
  magic.copy(out, 0);
  out.writeUInt32LE(count, 8);
  out.writeUInt32LE(indexOffset, 12);
  out.writeUInt32LE(stringsOffset, 16);
  out.writeUInt32LE(stringsBuf.length, 20);
  out.writeUInt32LE(dataOffset, 24);
  out.writeUInt32LE(0, 28);

  for (let i = 0; i < count; i += 1) {
    const base = indexOffset + i * 32;
    const dataBuf = Buffer.isBuffer(sorted[i].data) ? sorted[i].data : Buffer.from(sorted[i].data, "utf8");
    out.writeBigUInt64LE(BigInt(i + 1), base);
    out.writeUInt32LE(pathOffsets[i], base + 8);
    out.writeUInt16LE(pathBufs[i].length, base + 12);
    out.writeUInt16LE(0, base + 14);
    out.writeUInt32LE(dataOffsets[i], base + 16);
    out.writeUInt32LE(dataBuf.length, base + 20);
  }
  stringsBuf.copy(out, stringsOffset);
  Buffer.concat(dataChunks).copy(out, dataOffset);
  return out;
}

/** Appends a pack + 32-byte OXPACK trailer to a prefix buffer (4096-aligned). */
function appendOxpakTrailer(prefixBuf, packBuf) {
  const packOffset = alignUp(prefixBuf.length, 4096);
  const padding = Buffer.alloc(packOffset - prefixBuf.length);
  const trailer = Buffer.alloc(32);
  Buffer.from("OXPACK\0\0", "ascii").copy(trailer, 0);
  trailer.writeUInt32LE(1, 8);
  trailer.writeUInt32LE(0, 12);
  trailer.writeBigUInt64LE(BigInt(packOffset), 16);
  trailer.writeUInt32LE(packBuf.length, 24);
  trailer.writeUInt32LE(0x12345678, 28);
  return Buffer.concat([prefixBuf, padding, packBuf, trailer]);
}

/** Writes an executable mock runtime script (optionally with an appended pack). */
function writeMockExecutable(filePath, scriptBody, { packEntries = null, version = 1 } = {}) {
  const script = `#!/usr/bin/env node\n${scriptBody}\n`;
  let bytes = Buffer.from(script, "utf8");
  if (packEntries) {
    // Ensure appended binary pack appears after a JS comment terminator or process.exit.
    const pack = buildSyntheticOxpak(packEntries, { version });
    bytes = appendOxpakTrailer(Buffer.concat([bytes, Buffer.from("\n// EOF\nprocess.exit(0);\n/*\n")]), pack);
  }
  fs.writeFileSync(filePath, bytes);
  fs.chmodSync(filePath, 0o755);
  return filePath;
}

test("inspectOxpak reads standalone v1/v2 packs, appended binaries, and rejects malformed packs", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-pack-"));
  try {
    const entries = [
      { path: "/index.html", data: "<html></html>" },
      { path: "/__oxreact/document.bin", data: Buffer.from("OXDOC\0\0\0") },
      { path: "/__oxreact/manifest.json", data: JSON.stringify({ app: "excalidraw" }) },
      {
        path: "/__oxreact_aot/manifest.json",
        data: JSON.stringify({ schema: 1, engine: "quickjs-ng", engineBuild: "qjs-0.18.0" }),
      },
      { path: "/__oxreact_aot/assets/index.qbc", data: Buffer.from([1, 2, 3, 4]) },
    ];

    const v1Path = path.join(dir, "v1.oxpak");
    fs.writeFileSync(v1Path, buildSyntheticOxpak(entries, { version: 1 }));
    const r1 = inspectOxpak(v1Path);
    assert.equal(r1.found, true);
    assert.equal(r1.valid, true);
    assert.equal(r1.container, "standalone");
    assert.equal(r1.packVersion, 1);
    assert.equal(r1.entryCount, 5);
    assert.equal(r1.hasDocumentBin, true);
    assert.equal(r1.hasAotManifest, true);
    assert.equal(r1.bytecodeFileCount, 1);
    assert.equal(r1.aotManifest.engine, "quickjs-ng");

    const v2Path = path.join(dir, "v2.oxpak");
    fs.writeFileSync(v2Path, buildSyntheticOxpak(entries, { version: 2 }));
    const r2 = inspectOxpak(v2Path);
    assert.equal(r2.valid, true);
    assert.equal(r2.packVersion, 2);
    assert.equal(r2.manifest.app, "excalidraw");

    const appendedPath = path.join(dir, "app.bin");
    fs.writeFileSync(appendedPath, appendOxpakTrailer(Buffer.alloc(5000, 0x90), buildSyntheticOxpak(entries)));
    const ra = inspectOxpak(appendedPath);
    assert.equal(ra.found, true);
    assert.equal(ra.valid, true);
    assert.equal(ra.container, "appended");
    assert.equal(ra.packOffset, 8192);
    assert.equal(ra.hasAotManifest, true);

    // Malformed trailer: unaligned pack_offset
    const badAlignPath = path.join(dir, "bad-align.bin");
    const bad = Buffer.alloc(128);
    Buffer.from("OXPACK\0\0", "ascii").copy(bad, bad.length - 32);
    bad.writeUInt32LE(1, bad.length - 24);
    bad.writeBigUInt64LE(123n, bad.length - 16); // not 4096-aligned
    fs.writeFileSync(badAlignPath, bad);
    const rBad = inspectOxpak(badAlignPath);
    assert.equal(rBad.found, true);
    assert.equal(rBad.valid, false);
    assert.match(rBad.error, /unaligned/);

    // Corrupted JSON inside /__oxreact_aot/manifest.json
    const badJsonPath = path.join(dir, "bad-json.oxpak");
    fs.writeFileSync(
      badJsonPath,
      buildSyntheticOxpak([{ path: "/__oxreact_aot/manifest.json", data: "{not json" }]),
    );
    const rJson = inspectOxpak(badJsonPath);
    assert.equal(rJson.valid, false);
    assert.match(rJson.error, /invalid JSON/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("variant and pair verification passes valid A-F targets and fails closed on mismatches", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-var-"));
  try {
    const v8Script = `
      const args = process.argv.slice(2);
      if (args.includes("--aot-descriptor")) { console.error("unexpected argument --aot-descriptor"); process.exit(2); }
      if (args.includes("--version")) { console.log("oxreact-runtime 0.6.1"); process.exit(0); }
      if (args.includes("--third-party-notices")) { console.log("Google V8 (rusty_v8) BSD-3-Clause"); process.exit(0); }
      process.exit(0);
    `;
    const compactScript = (desc) => `
      const args = process.argv.slice(2);
      if (args.includes("--aot-descriptor")) { console.log(JSON.stringify(${JSON.stringify(desc)})); process.exit(0); }
      if (args.includes("--version")) { console.log("oxreact-compact 0.1.0"); process.exit(0); }
      process.exit(0);
    `;

    const sourcePack = path.join(dir, "source.oxpak");
    fs.writeFileSync(
      sourcePack,
      buildSyntheticOxpak([
        { path: "/index.html", data: "<html></html>" },
        { path: "/__oxreact/manifest.json", data: JSON.stringify({ app: "excalidraw" }) },
      ]),
    );

    const bytecodePack = path.join(dir, "bytecode.oxpak");
    fs.writeFileSync(
      bytecodePack,
      buildSyntheticOxpak([
        { path: "/index.html", data: "<html></html>" },
        {
          path: "/__oxreact_aot/manifest.json",
          data: JSON.stringify({
            schema: 1,
            engine: "quickjs-ng",
            engineBuild: "qjs-0.18.0",
            capabilities: ["dom", "canvas2d"],
            precalculation: { enabled: true },
            uiir: { enabled: true },
          }),
        },
        { path: "/__oxreact_aot/app.qbc", data: Buffer.from([0xde, 0xad, 0xbe, 0xef]) },
      ]),
    );

    const binA = writeMockExecutable(path.join(dir, "oxreact-v8"), v8Script);
    const binB = writeMockExecutable(
      path.join(dir, "oxreact-compact-b"),
      compactScript({ schema: 1, engine: "quickjs-ng", engineBuild: "qjs-0.18.0", runtime: "compact", parser: true }),
    );
    const binC = writeMockExecutable(
      path.join(dir, "oxreact-compact-c"),
      compactScript({ schema: 1, engine: "quickjs-ng", engineBuild: "qjs-0.18.0", runtime: "compact", parser: true }),
    );
    const binMismatch = writeMockExecutable(
      path.join(dir, "oxreact-compact-old"),
      compactScript({ schema: 1, engine: "quickjs-ng", engineBuild: "qjs-0.17.0", runtime: "compact", parser: true }),
    );

    const artA = inspectArtifact({ binaryPath: binA, variant: "A", packPath: sourcePack });
    assert.equal(artA.engineId, "v8");
    assert.equal(artA.verification.passed, true);

    const artB = inspectArtifact({ binaryPath: binB, variant: "B", packPath: sourcePack });
    assert.equal(artB.engineId, "quickjs-ng");
    assert.equal(artB.verification.passed, true);

    const artC = inspectArtifact({ binaryPath: binC, variant: "C", packPath: bytecodePack });
    assert.equal(artC.verification.passed, true);

    const artF = inspectArtifact({ binaryPath: binC, variant: "F", packPath: bytecodePack });
    assert.equal(artF.verification.passed, true);

    const goodPair = verifyPair(artA, artB);
    assert.equal(goodPair.passed, true);
    assert.equal(goodPair.comparison, "A -> B");

    // Negative 1: V8 binary disguised as compact Variant B -> FAIL
    const fakeB = inspectArtifact({ binaryPath: binA, variant: "B", packPath: sourcePack });
    assert.equal(fakeB.verification.passed, false);
    assert.ok(fakeB.verification.errors.some((e) => e.includes("descriptor-supported")));
    assert.ok(fakeB.verification.errors.some((e) => e.includes("engine-is-non-v8")));

    // Negative 2: Compact binary passed as Variant A -> FAIL
    const fakeA = inspectArtifact({ binaryPath: binB, variant: "A", packPath: sourcePack });
    assert.equal(fakeA.verification.passed, false);
    assert.ok(fakeA.verification.errors.some((e) => e.includes("engine-is-v8")));

    // Negative 3: Variant B accidentally containing bytecode -> FAIL
    const dirtyB = inspectArtifact({ binaryPath: binB, variant: "B", packPath: bytecodePack });
    assert.equal(dirtyB.verification.passed, false);
    assert.ok(dirtyB.verification.errors.some((e) => e.includes("bytecode-absent")));

    // Negative 4: Variant C missing bytecode -> FAIL
    const sourceC = inspectArtifact({ binaryPath: binC, variant: "C", packPath: sourcePack });
    assert.equal(sourceC.verification.passed, false);
    assert.ok(sourceC.verification.errors.some((e) => e.includes("bytecode-present")));

    // Negative 5: Variant C with mismatched engineBuild between descriptor and manifest -> FAIL
    const badBuildC = inspectArtifact({ binaryPath: binMismatch, variant: "C", packPath: bytecodePack });
    assert.equal(badBuildC.verification.passed, false);
    assert.ok(badBuildC.verification.errors.some((e) => e.includes("bytecode-descriptor-match")));

    // Negative 6: Identical binary SHA-256 without opt-in -> FAIL; with opt-in on A/A -> PASS
    const samePairDenied = verifyPair(artA, artA, { allowIdenticalBinaries: false });
    assert.equal(samePairDenied.passed, false);
    assert.ok(samePairDenied.errors.some((e) => e.includes("distinct-binaries")));

    const samePairAllowed = verifyPair(artA, artA, { allowIdenticalBinaries: true });
    assert.equal(samePairAllowed.passed, true);

    // Negative 7: assertRuntimeLaunch catches compact variant leaking V8 phases or engine
    const badLaunch = assertRuntimeLaunch(artB, {
      binaryPath: binB,
      observedEngine: "v8",
      phases: { "pack-v8-and-event-loop": 6.1 },
    });
    assert.equal(badLaunch.passed, false);
    assert.ok(badLaunch.reasons.some((r) => r.includes("V8")));

    // Positive + Negative 8: real nested aotManifest.descriptor schema & Variant D rejects full-compact
    const nestedPack = path.join(dir, "nested-aot.oxpak");
    fs.writeFileSync(
      nestedPack,
      buildSyntheticOxpak([
        { path: "/index.html", data: "<html></html>" },
        {
          path: "/__oxreact_aot/manifest.json",
          data: JSON.stringify({
            schema: 1,
            descriptor: { engine: "quickjs-ng", engineBuild: "qjs-0.18.0", bytecodeFormat: 29 },
            capabilities: ["full-compact"],
          }),
        },
        { path: "/__oxreact_aot/mod.qbc", data: Buffer.from([1, 2, 3]) },
      ]),
    );
    const fullCompactReport = path.join(dir, "build-report.json");
    fs.writeFileSync(
      fullCompactReport,
      JSON.stringify({
        compilerUs: 15948,
        timingsUs: { total: 3870 },
        runtime: { requested: "compact-full", selected: null, verified: false },
        selectedRuntime: { bytes: 39925952, descriptor: { engine: "quickjs-ng" } },
      }),
    );
    const nestedC = inspectArtifact({ binaryPath: binC, variant: "C", packPath: nestedPack, reportPath: fullCompactReport });
    assert.equal(nestedC.verification.passed, true);
    assert.equal(nestedC.buildReport.buildTimeMs, 15.948);
    assert.equal(nestedC.buildReport.analysisTimeMs, 3.87);

    const nestedD = inspectArtifact({ binaryPath: binC, variant: "D", packPath: nestedPack, reportPath: fullCompactReport });
    assert.equal(nestedD.verification.passed, false);
    assert.ok(nestedD.verification.errors.some((e) => e.includes("capability-selection-evidence")));

    const nestedMismatch = inspectArtifact({ binaryPath: binMismatch, variant: "C", packPath: nestedPack });
    assert.equal(nestedMismatch.verification.passed, false);
    assert.ok(nestedMismatch.verification.errors.some((e) => e.includes("bytecode-descriptor-match")));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
