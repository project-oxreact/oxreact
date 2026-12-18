// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import {
  LedgerError,
  crc32,
} from "../../../scripts/aot/ledger-common.mjs";
import { measureArtifact } from "../../../scripts/aot/ledger-lib.mjs";
import {
  locatePackTrailer,
  parsePack,
  parsePackFromFile,
} from "../../../scripts/aot/ledger-pack.mjs";
import {
  assertCliError,
  assertReconciles,
  fixturesDir,
  makeAppendedBinary,
  makePack,
  makeTempDir,
  runLedger,
} from "./helpers.mjs";

const FIXTURES = fixturesDir;

test("golden v1 pack measurement attributes pack entries and overhead", async () => {
  const ledger = await measureArtifact({
    artifactPath: path.join(FIXTURES, "basic.oxpak"),
    compression: "none",
  });
  assert.equal(ledger.kind, "ledger");
  assert.equal(ledger.artifact.kind, "pack");
  assert.equal(ledger.artifact.bytes, 5861);
  assert.equal(ledger.runtimeBytes, 0);
  assert.equal(ledger.packBytes, 5861);
  assert.equal(ledger.appBytes, 5861);
  assert.equal(ledger.wholeBytes, 5861);
  assert.equal(ledger.wholeExecutableBytes, null);
  assert.equal(ledger.compressedBytes, null);
  assert.equal(ledger.pack.formatVersion, 1);
  assert.equal(ledger.pack.entryCount, 8);
  assert.equal(ledger.pack.dataOffset, 448);
  assert.equal(ledger.pack.entriesTotalBytes, 5392);
  assert.equal(ledger.pack.metadataBytes, 469);
  assert.equal(ledger.pack.paddingAndGapsBytes, 42);
  assert.equal(ledger.pack.byGroup.document, 4256);
  assert.equal(ledger.pack.byGroup["pack-metadata"], 77);
  assert.equal(ledger.pack.byGroup.javascript, 81);
  assert.equal(ledger.pack.byGroup.json, 34);
  assert.equal(ledger.pack.byGroup.fonts, 24);
  assert.equal(ledger.pack.byGroup.images, 70);
  assert.equal(ledger.pack.byGroup.html, 773);
  assert.equal(ledger.pack.byGroup.css, 77);
  assert.deepEqual(
    ledger.pack.entries.map((entry) => entry.path),
    [
      "/__oxreact/document.bin",
      "/__oxreact/manifest.json",
      "/assets/main.js",
      "/data/config.json",
      "/fonts/sample.woff2",
      "/images/dot.png",
      "/index.html",
      "/styles/app.css",
    ],
  );
  assert.equal(ledger.attribution, null);
  assertReconciles(ledger);
});

test("golden appended binary separates runtime, pack, trailer and CRC", async () => {
  const ledger = await measureArtifact({
    artifactPath: path.join(FIXTURES, "basic.appended.bin"),
    compression: "none",
  });
  assert.equal(ledger.artifact.kind, "appended-binary");
  assert.equal(ledger.artifact.bytes, 9989);
  assert.equal(ledger.runtimeBytes, 4096);
  assert.equal(ledger.artifact.runtime.source, "pack-offset");
  assert.equal(ledger.packBytes, 5861);
  assert.equal(ledger.distribution.trailerBytes, 32);
  assert.equal(ledger.distribution.prePackPaddingBytes, 0);
  assert.equal(ledger.wholeExecutableBytes, 9989);
  assert.equal(ledger.installedBundleBytes, 9989);
  assert.equal(ledger.wholeBytes, 9989);
  assert.equal(ledger.pack.container, "appended");
  assert.equal(ledger.pack.offset, 4096);
  assert.equal(ledger.pack.trailer.packOffset, 4096);
  assert.equal(ledger.pack.trailer.packLen, 5861);
  assert.equal(ledger.pack.crcValid, true);
  assert.equal(ledger.distribution.components.length, 3);
  const raw = fs.readFileSync(path.join(FIXTURES, "basic.appended.bin"));
  assert.equal(
    ledger.artifact.runtime.sha256,
    crypto.createHash("sha256").update(raw.subarray(0, 4096)).digest("hex"),
    "runtime hash must cover the runtime prefix, not the whole appended file",
  );
  assert.equal(ledger.artifact.pack.sha256, crypto.createHash("sha256")
    .update(raw.subarray(4096, 4096 + 5861)).digest("hex"));
  assertReconciles(ledger);
});

test("golden v2 packs validate metadata CRC and SHA-256 entry digests", async () => {
  const lazy = await measureArtifact({ artifactPath: path.join(FIXTURES, "lazy-v2.oxpak"), compression: "none" });
  assert.equal(lazy.pack.formatVersion, 2);
  assert.equal(lazy.pack.magic, "OXPKv2");
  assert.equal(lazy.pack.entryCount, 3);
  assert.equal(lazy.pack.v2TableBytes, 8 + 3 * 32);
  assertReconciles(lazy);

  const worker = await measureArtifact({ artifactPath: path.join(FIXTURES, "worker-v2.oxpak"), compression: "none" });
  assert.equal(worker.pack.formatVersion, 2);
  assert.equal(worker.pack.entryCount, 1);
  assert.equal(worker.pack.byGroup.javascript, 8);

  const custom = await measureArtifact({ artifactPath: path.join(FIXTURES, "custom-mime.oxpak"), compression: "none" });
  assert.equal(custom.pack.formatVersion, 1);
  assert.equal(custom.pack.entries[0].path, "/data/sample.custom");
  assert.equal(custom.pack.entries[0].mime, "application/vnd.oxreact.test");
  assert.equal(custom.pack.byGroup.other, 14);
});

test("compression reports full distribution sizes for each requested method", async () => {
  const ledger = await measureArtifact({
    artifactPath: path.join(FIXTURES, "basic.oxpak"),
    compression: "xz-9,zstd-19,gzip-9,brotli-11",
    timeoutMs: 60_000,
  });
  assert.equal(typeof ledger.compressedBytes, "number");
  assert.equal(ledger.compressedBytes, ledger.compressedByMethod["xz-9"]);
  assert.equal(ledger.xz9Bytes, ledger.compressedByMethod["xz-9"]);
  assert.equal(ledger.zstd19Bytes, ledger.compressedByMethod["zstd-19"]);
  for (const method of ["xz-9", "zstd-19", "gzip-9", "brotli-11"]) {
    const entry = ledger.compression[method];
    assert.ok(entry.bytes > 0 && entry.bytes < ledger.wholeBytes, `${method} compressed size should be positive and smaller for this fixture`);
    assert.equal(entry.bytes, ledger.compressedByMethod[method]);
    assert.equal(entry.method, method);
    assert.equal(entry.targetKind, "file");
    assert.ok(entry.reductionPct > 0);
  }
  const gzip = await measureArtifact({
    artifactPath: path.join(FIXTURES, "basic.oxpak"),
    compression: "gzip-9",
  });
  assert.equal(gzip.compressedByMethod["gzip-9"], ledger.compressedByMethod["gzip-9"], "gzip output must be deterministic");
  assert.equal(gzip.compressedBytes, gzip.compressedByMethod["gzip-9"]);
});

test("separate runtime, external pack, helpers and installer reconcile", async () => {
  const dir = makeTempDir();
  try {
    const runtimePath = path.join(dir, "runtime.bin");
    fs.writeFileSync(runtimePath, Buffer.from("RUNTIME-PREFIX".repeat(20)));
    const helperFile = path.join(dir, "helper.dat");
    fs.writeFileSync(helperFile, Buffer.alloc(37, 7));
    const helperDir = path.join(dir, "lib");
    fs.mkdirSync(helperDir);
    fs.writeFileSync(path.join(helperDir, "helper.so"), Buffer.alloc(51, 1));
    const installer = path.join(dir, "installer.deb");
    fs.writeFileSync(installer, Buffer.alloc(211, 9));
    const packPath = path.join(FIXTURES, "basic.oxpak");
    const ledger = await measureArtifact({
      artifactPath: runtimePath,
      packPath,
      helpers: [helperFile, helperDir],
      installerPath: installer,
      compression: "gzip-9",
      label: "runtime+pack",
      variant: "A",
      fixture: "counter",
    });
    assert.equal(ledger.artifact.kind, "binary");
    assert.equal(ledger.runtimeBytes, fs.statSync(runtimePath).size);
    assert.equal(ledger.packBytes, 5861);
    assert.equal(ledger.helperBytes, 37 + 51);
    assert.equal(ledger.distribution.helperBytes, 37 + 51);
    assert.equal(ledger.wholeExecutableBytes, fs.statSync(runtimePath).size);
    assert.equal(ledger.installedBundleBytes, ledger.wholeBytes);
    assert.equal(ledger.wholeBytes, fs.statSync(runtimePath).size + 5861 + 37 + 51);
    assert.equal(ledger.artifact.installer.bytes, 211);
    assert.equal(ledger.compression["gzip-9"].targetKind, "tar", "multiple distribution files use a deterministic tar");
    assert.equal(ledger.label, "runtime+pack");
    assert.equal(ledger.variant, "A");
    assert.equal(ledger.fixture, "counter");
    assert.equal(ledger.distribution.files.length, 4);
    assertReconciles(ledger);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("bundle measurement handles executable, internal pack, other files and helpers", async () => {
  const dir = makeTempDir();
  try {
    const app = path.join(dir, "Demo.app");
    fs.mkdirSync(path.join(app, "Contents", "MacOS"), { recursive: true });
    fs.mkdirSync(path.join(app, "Contents", "Resources"), { recursive: true });
    const exe = Buffer.alloc(300, 0xaa);
    fs.writeFileSync(path.join(app, "Contents", "MacOS", "demo"), exe);
    fs.copyFileSync(path.join(FIXTURES, "basic.oxpak"), path.join(app, "Contents", "Resources", "app.oxpak"));
    fs.writeFileSync(path.join(app, "Contents", "Info.plist"), Buffer.alloc(73, 0xbb));
    fs.writeFileSync(path.join(app, "Contents", "Resources", "extra.txt"), Buffer.alloc(19, 0xcc));
    const helper = path.join(dir, "helper.txt");
    fs.writeFileSync(helper, Buffer.alloc(11, 0xdd));

    const ledger = await measureArtifact({
      artifactPath: app,
      helpers: [helper],
      compression: "gzip-9",
    });
    assert.equal(ledger.artifact.kind, "bundle");
    assert.equal(ledger.artifact.bytes, 300 + 5861 + 73 + 19);
    assert.equal(ledger.wholeExecutableBytes, 300);
    assert.equal(ledger.runtimeBytes, 300);
    assert.equal(ledger.packBytes, 5861);
    assert.equal(ledger.distribution.executableFileBytes, 300);
    assert.equal(ledger.distribution.otherBundleBytes, 73 + 19);
    assert.equal(ledger.distribution.helperBytes, 11);
    assert.equal(ledger.wholeBytes, 300 + 5861 + 73 + 19 + 11);
    assert.equal(ledger.installedBundleBytes, ledger.wholeBytes);
    assert.equal(ledger.compression["gzip-9"].targetKind, "tar");
    assert.equal(ledger.pack.container, "standalone");
    assert.equal(ledger.pack.entries.length, 8);
    assertReconciles(ledger);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("bundle with external pack and appended executable pack reconcile", async () => {
  const dir = makeTempDir();
  try {
    const app1 = path.join(dir, "External.app");
    fs.mkdirSync(path.join(app1, "Contents", "MacOS"), { recursive: true });
    fs.writeFileSync(path.join(app1, "Contents", "MacOS", "demo"), Buffer.alloc(128, 1));
    fs.writeFileSync(path.join(app1, "Contents", "Info.plist"), Buffer.alloc(40, 2));
    const externalPack = path.join(dir, "external.oxpak");
    fs.copyFileSync(path.join(FIXTURES, "basic.oxpak"), externalPack);
    const externalLedger = await measureArtifact({
      artifactPath: app1,
      packPath: externalPack,
      compression: "none",
    });
    assert.equal(externalLedger.wholeBytes, 128 + 40 + 5861);
    assert.equal(externalLedger.runtimeBytes, 128);
    assertReconciles(externalLedger);

    const app2 = path.join(dir, "Appended.app");
    fs.mkdirSync(path.join(app2, "Contents", "MacOS"), { recursive: true });
    fs.writeFileSync(path.join(app2, "Contents", "Info.plist"), Buffer.alloc(40, 2));
    const fakeRuntime = Buffer.alloc(128, 0x33);
    const appended = makeAppendedBinary(fakeRuntime, fs.readFileSync(path.join(FIXTURES, "basic.oxpak")));
    fs.writeFileSync(path.join(app2, "Contents", "MacOS", "demo"), appended);
    const appendedLedger = await measureArtifact({ artifactPath: app2, compression: "none" });
    assert.equal(appendedLedger.artifact.kind, "bundle");
    assert.equal(appendedLedger.pack.container, "appended");
    assert.equal(appendedLedger.runtimeBytes, 4096);
    assert.equal(appendedLedger.distribution.fileBytes, undefined);
    assert.equal(appendedLedger.wholeBytes, appended.length + 40);
    assert.equal(appendedLedger.artifact.runtime.source, "pack-offset");
    assertReconciles(appendedLedger);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("malformed packs, trailers and ledgers fail closed", () => {
  const dir = makeTempDir();
  try {
    const basic = fs.readFileSync(path.join(FIXTURES, "basic.oxpak"));
    const badMagic = Buffer.from(basic);
    badMagic[0] = 0x00;
    fs.writeFileSync(path.join(dir, "bad-magic.oxpak"), badMagic);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-magic.oxpak"), "--compression", "none"]), "MALFORMED_PACK");

    fs.writeFileSync(path.join(dir, "truncated.oxpak"), basic.subarray(0, 20));
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "truncated.oxpak"), "--compression", "none"]), "MALFORMED_PACK");

    const badIndex = Buffer.from(basic);
    badIndex.writeUInt32LE(31, 12);
    fs.writeFileSync(path.join(dir, "bad-index.oxpak"), badIndex);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-index.oxpak"), "--compression", "none"]), "MALFORMED_PACK");

    const badHash = Buffer.from(basic);
    badHash[32] ^= 1;
    fs.writeFileSync(path.join(dir, "bad-hash.oxpak"), badHash);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-hash.oxpak"), "--compression", "none"]), "MALFORMED_PACK");

    const badMime = Buffer.from(basic);
    badMime.writeUInt16LE(0x1234, 32 + 14);
    fs.writeFileSync(path.join(dir, "bad-mime.oxpak"), badMime);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-mime.oxpak"), "--compression", "none"]), "MALFORMED_PACK");

    // v2 metadata CRC field corruption.
    const v2 = fs.readFileSync(path.join(FIXTURES, "lazy-v2.oxpak"));
    const badV2Meta = Buffer.from(v2);
    const parsedV2 = parsePack(v2);
    assert.ok(parsedV2.formatVersion === 2);
    // Flip a byte in the string pool (still inside metadata, after the v2 table).
    badV2Meta[32 + parsedV2.entryCount * 32 + 8 + parsedV2.entryCount * 32] ^= 0x01;
    fs.writeFileSync(path.join(dir, "bad-v2-meta.oxpak"), badV2Meta);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-v2-meta.oxpak"), "--compression", "none"]), "MALFORMED_PACK");

    // v2 entry payload corruption should fail the SHA-256 digest check.
    const badV2Payload = Buffer.from(v2);
    badV2Payload[parsedV2.entries[0].offset] ^= 0x01;
    fs.writeFileSync(path.join(dir, "bad-v2-payload.oxpak"), badV2Payload);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-v2-payload.oxpak"), "--compression", "none"]), "MALFORMED_PACK");

    // Appended pack trailer CRC mismatch.
    const appended = fs.readFileSync(path.join(FIXTURES, "basic.appended.bin"));
    const badCrc = Buffer.from(appended);
    badCrc[badCrc.length - 1] ^= 0xff;
    fs.writeFileSync(path.join(dir, "bad-crc.bin"), badCrc);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-crc.bin"), "--compression", "none"]), "MALFORMED_TRAILER");

    // Trailer magic present at EOF but version invalid.
    const badVersion = Buffer.from(appended);
    badVersion.writeUInt32LE(9, badVersion.length - 24);
    fs.writeFileSync(path.join(dir, "bad-trailer-version.bin"), badVersion);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-trailer-version.bin"), "--compression", "none"]), "MALFORMED_TRAILER");

    // Trailer offset not pointing to the pack start.
    const badOffset = Buffer.from(appended);
    badOffset.writeBigUInt64LE(8192n, badOffset.length - 16);
    fs.writeFileSync(path.join(dir, "bad-trailer-offset.bin"), badOffset);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-trailer-offset.bin"), "--compression", "none"]), "MALFORMED_TRAILER");

    // Unaligned pack offset in trailer.
    const badAlign = Buffer.from(appended);
    badAlign.writeBigUInt64LE(4097n, badAlign.length - 16);
    fs.writeFileSync(path.join(dir, "bad-trailer-align.bin"), badAlign);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-trailer-align.bin"), "--compression", "none"]), "MALFORMED_TRAILER");

    // Pack CRC mutation inside the archive slice.
    const badPackCrc = Buffer.from(appended);
    badPackCrc[4096 + 10] ^= 0x01;
    fs.writeFileSync(path.join(dir, "bad-pack-crc.bin"), badPackCrc);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "bad-pack-crc.bin"), "--compression", "none"]), "MALFORMED_TRAILER");

    // A valid trailer whose packed bytes are not an OXPK archive.
    const notPack = Buffer.alloc(128, 0x55);
    const fakePack = Buffer.from("NOT-A-PACK" + "x".repeat(117));
    const wrapper = makeAppendedBinary(notPack, fakePack);
    // makeAppendedBinary computed CRC over fakePack, so the trailer CRC is valid;
    // parsing the pack must fail on its magic.
    fs.writeFileSync(path.join(dir, "not-pack.bin"), wrapper);
    assertCliError(runLedger(["measure", "--artifact", path.join(dir, "not-pack.bin"), "--compression", "none"]), "MALFORMED_PACK");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("malformed CLI arguments and missing files fail with clear codes", () => {
  assertCliError(runLedger(["measure", "--compression", "none"]), "BAD_ARGUMENT");
  assertCliError(runLedger(["measure", "--artifact", path.join(FIXTURES, "basic.oxpak"), "--unknown", "x"]), "BAD_ARGUMENT");
  assertCliError(runLedger(["measure", "--artifact", path.join(FIXTURES, "basic.oxpak"), "--compression", "bogus"]), "BAD_ARGUMENT");
  assertCliError(runLedger(["measure", "--artifact", path.join(FIXTURES, "basic.oxpak"), "--compression", "none", "--no-compress"]), "BAD_ARGUMENT");
  assertCliError(runLedger(["measure", "--artifact", path.join(FIXTURES, "does-not-exist.oxpak"), "--compression", "none"]), "MISSING_FILE");
  assertCliError(runLedger(["measure", "--artifact", path.join(FIXTURES, "basic.appended.bin"), "--map", path.join(FIXTURES, "basic.oxpak"), "--compression", "none"]), "MAP_REQUIRES_CONTAINER");
  assertCliError(runLedger(["not-a-command"]), "BAD_ARGUMENT");
  const help = runLedger(["--help"]);
  assert.equal(help.status, 0);
  assert.match(help.stdout, /measure/);
  assert.match(help.stdout, /compare/);
});

test("pack parser rejects hand-built structural corruption", () => {
  const good = makePack([{ path: "/a.txt", mime: "text/plain; charset=utf-8", data: Buffer.from("alpha") }]);
  assert.equal(parsePack(good).entries[0].bytes, 5);
  const unsorted = makePack([
    { path: "/b.txt", mime: "text/plain; charset=utf-8", data: Buffer.from("b") },
    { path: "/a.txt", mime: "text/plain; charset=utf-8", data: Buffer.from("a") },
  ]);
  assert.equal(parsePack(unsorted).entries[0].path, "/a.txt");
  // Swap index records to create an unsorted index.
  const swapped = Buffer.from(unsorted);
  const first = Buffer.from(swapped.subarray(32, 64));
  swapped.copy(swapped, 32, 64, 96);
  first.copy(swapped, 64);
  assert.throws(() => parsePack(swapped), (error) => error instanceof LedgerError && error.code === "MALFORMED_PACK");

  // Invalid pack path in a hand-built archive.
  const badPath = makePack([{ path: "/ok.txt", mime: "text/plain; charset=utf-8", data: Buffer.from("ok") }]);
  const stringsOffset = badPath.readUInt32LE(16);
  badPath.write("xok.txt", stringsOffset, "utf8");
  assert.throws(() => parsePack(badPath), (error) => error instanceof LedgerError && error.code === "MALFORMED_PACK");

  // A trailer-like suffix with valid magic must not be silently ignored.
  assert.throws(
    () => parsePackFromFile(Buffer.concat([Buffer.alloc(128), Buffer.from("OXPACK\0\0"), Buffer.alloc(24)]), "binary"),
    (error) => error instanceof LedgerError && error.code === "MALFORMED_TRAILER",
  );
  // Standalone v1 pack with data offset unaligned.
  const badAlign = Buffer.from(good);
  badAlign.writeUInt32LE(badAlign.readUInt32LE(24) + 1, 24);
  assert.throws(() => parsePack(badAlign), (error) => error instanceof LedgerError && error.code === "MALFORMED_PACK");
  // An invalid trailer with no magic returns null for random non-pack files.
  assert.equal(locatePackTrailer(Buffer.from("ordinary binary bytes".repeat(4))), null);
  void crc32;
});
