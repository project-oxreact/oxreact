// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  AOT_MANIFEST_PATH,
  AOT_PREFIX,
  appendPackWithTrailer,
  buildOxpakV1,
  crc32,
  extractPackBytes,
  fnv1a64,
  inspectPackAotMetadata,
  mutateOxpakEntries,
  parseOxpak,
  readTrailer,
  sha256Hex,
  validatePackAotStructure,
} from "../../../scripts/aot/matrix-pack.mjs";

const DESCRIPTOR = {
  schema: 1,
  runtime: "compact",
  engine: "quickjs-ng",
  engineBuild: "quickjs-ng/0.18.0+test",
  compilerBuild: "oxreact-bytecode/0.6.1/1",
  bytecodeFormat: 29,
  arch: "x86_64",
  os: "linux",
  abi: "gnu",
  endian: "little",
  pointerBits: 64,
  jsValueBytes: 16,
  parser: true,
};

test("crc32 and fnv1a64 match standard test vectors", () => {
  assert.equal(crc32(Buffer.from("123456789")), 0xcbf43926);
  assert.equal(crc32(Buffer.alloc(0)), 0x00000000);
  // FNV-1a 64-bit empty offset basis
  assert.equal(fnv1a64(""), 0xcbf29ce484222325n);
  assert.notEqual(fnv1a64("/index.html"), fnv1a64("/app.js"));
});

test("buildOxpakV1 and parseOxpak round-trip entries sorted with custom MIME", () => {
  const pack = buildOxpakV1([
    { path: "/z.bin", mime: "application/x-custom-test", data: Buffer.from([1, 2, 3]) },
    { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.from("<h1>ok</h1>") },
    { path: "/app.js", mime: "text/javascript; charset=utf-8", data: Buffer.from("export default 1;\n") },
  ]);
  const parsed = parseOxpak(pack);
  assert.equal(parsed.formatVersion, 1);
  assert.equal(parsed.entryCount, 3);
  assert.deepEqual(
    parsed.entries.map((e) => e.path),
    ["/app.js", "/index.html", "/z.bin"],
  );
  assert.equal(parsed.entries[1].data.toString("utf8"), "<h1>ok</h1>");
  assert.equal(parsed.entries[2].mime, "application/x-custom-test");
});

test("appendPackWithTrailer aligns pack to 4096 bytes and validates CRC32", () => {
  const host = Buffer.alloc(1234, 0xaa);
  const pack = buildOxpakV1([{ path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.from("hi") }]);
  const appended = appendPackWithTrailer(host, pack);
  const trailer = readTrailer(appended);
  assert.ok(trailer);
  assert.equal(trailer.packOffset, 4096);
  assert.equal(trailer.aligned, true);
  assert.equal(trailer.crcValid, true);

  const extracted = extractPackBytes(appended);
  assert.equal(extracted.container, "appended-binary");
  assert.ok(extracted.packBytes.equals(pack));

  // Flip one payload byte -> trailer CRC becomes invalid.
  const corrupted = Buffer.from(appended);
  corrupted[4096 + 10] ^= 0xff;
  const badTrailer = readTrailer(corrupted);
  assert.equal(badTrailer.crcValid, false);
});

test("parseOxpak rejects truncated and corrupted magic archives", () => {
  const pack = buildOxpakV1([{ path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.from("hello") }]);
  assert.throws(() => parseOxpak(pack.subarray(0, 16)), /Truncated/);
  const badMagic = Buffer.from(pack);
  badMagic[0] = 0x00;
  assert.throws(() => parseOxpak(badMagic), /Bad \.oxpak magic/);
  assert.throws(() => parseOxpak(pack.subarray(0, pack.length - 3)), /exceeds archive length/);
});

test("validatePackAotStructure validates clean packs and detects every AOT defect", () => {
  const src = Buffer.from("export const n = 1;\n");
  const qbc = Buffer.from([29, 1, 2, 3, 4]);
  const id = sha256Hex(Buffer.from("/app.js", "utf8"));
  const artifact = `${AOT_PREFIX}${id}.qbc`;
  const validManifest = {
    schema: 1,
    descriptor: DESCRIPTOR,
    entryHtml: "/index.html",
    entryModules: ["/app.js"],
    capabilities: ["full-compact"],
    rootOwner: "react",
    fallback: "source-required",
    modules: [
      {
        id,
        url: "/app.js",
        imports: [],
        artifact,
        sourceBytes: src.length,
        sourceSha256: sha256Hex(src),
        bytecodeBytes: qbc.length,
        bytecodeSha256: sha256Hex(qbc),
        cacheKey: "k",
      },
    ],
  };

  const basePack = buildOxpakV1([
    { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.from("<script src='/app.js'></script>") },
    { path: "/app.js", mime: "text/javascript; charset=utf-8", data: src },
  ]);
  assert.equal(validatePackAotStructure(basePack, DESCRIPTOR).mode, "source-only");
  assert.equal(validatePackAotStructure(basePack, DESCRIPTOR).valid, true);

  const validAot = mutateOxpakEntries(basePack, (entries) => {
    entries.set(AOT_MANIFEST_PATH, {
      path: AOT_MANIFEST_PATH,
      mime: "application/json",
      data: Buffer.from(JSON.stringify(validManifest)),
    });
    entries.set(artifact, { path: artifact, mime: "application/octet-stream", data: qbc });
  });
  assert.equal(validatePackAotStructure(validAot, DESCRIPTOR).valid, true);

  // Unsupported schema
  const badSchema = mutateOxpakEntries(validAot, (entries) => {
    entries.set(AOT_MANIFEST_PATH, {
      path: AOT_MANIFEST_PATH,
      mime: "application/json",
      data: Buffer.from(JSON.stringify({ ...validManifest, schema: 99 })),
    });
  });
  const schemaRes = validatePackAotStructure(badSchema, DESCRIPTOR);
  assert.equal(schemaRes.valid, false);
  assert.match(schemaRes.errors.join("\n"), /unsupported compact schema 99/);

  // Wrong arch
  const badArch = mutateOxpakEntries(validAot, (entries) => {
    entries.set(AOT_MANIFEST_PATH, {
      path: AOT_MANIFEST_PATH,
      mime: "application/json",
      data: Buffer.from(JSON.stringify({ ...validManifest, descriptor: { ...DESCRIPTOR, arch: "aarch64" } })),
    });
  });
  const archRes = validatePackAotStructure(badArch, DESCRIPTOR);
  assert.equal(archRes.valid, false);
  assert.match(archRes.errors.join("\n"), /arch/);

  // Truncated bytecode
  const truncQbc = mutateOxpakEntries(validAot, (entries) => {
    entries.set(artifact, { path: artifact, mime: "application/octet-stream", data: qbc.subarray(0, 2) });
  });
  const qbcRes = validatePackAotStructure(truncQbc, DESCRIPTOR);
  assert.equal(qbcRes.valid, false);
  assert.match(qbcRes.errors.join("\n"), /invalid compact bytecode/);

  // Missing manifest
  const missingManifest = mutateOxpakEntries(validAot, (entries) => {
    entries.delete(AOT_MANIFEST_PATH);
  });
  const missRes = validatePackAotStructure(missingManifest, DESCRIPTOR);
  assert.equal(missRes.valid, false);
  assert.match(missRes.errors.join("\n"), /missing compact manifest/);

  // inspectPackAotMetadata reads from disk cleanly
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-pack-"));
  try {
    const file = path.join(tmpDir, "valid-aot.oxpak");
    fs.writeFileSync(file, validAot);
    const meta = inspectPackAotMetadata(file);
    assert.equal(meta.hasAotNamespace, true);
    assert.equal(meta.manifest.schema, 1);
    assert.equal(meta.entryCount, 4);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
