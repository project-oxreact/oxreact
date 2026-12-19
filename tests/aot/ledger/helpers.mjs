// SPDX-License-Identifier: MIT
// Shared test helpers for the M0 size ledger tests.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { crc32 } from "../../../scripts/aot/ledger-common.mjs";

export const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const ledgerPath = path.join(repoRoot, "scripts/aot/ledger.mjs");
export const fixturesDir = path.join(repoRoot, "tests/fixtures/pack");

const BUILTIN_MIMES = [
  "application/octet-stream",
  "text/html; charset=utf-8",
  "text/javascript; charset=utf-8",
  "text/css; charset=utf-8",
  "application/json",
  "font/woff2",
  "font/ttf",
  "font/otf",
  "image/png",
  "image/jpeg",
  "image/webp",
  "image/svg+xml",
  "image/x-icon",
  "application/wasm",
  "text/plain; charset=utf-8",
  "image/avif",
];

function alignUp(value, align) {
  return Math.ceil(value / align) * align;
}

export function fnv1a64(bytes) {
  let hash = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (const byte of bytes) {
    hash ^= BigInt(byte);
    hash = (hash * prime) & mask;
  }
  return hash;
}

/** Builds a valid v1 or v2 `.oxpak` for positive and negative tests. */
export function makePack(entries, options = {}) {
  const version = options.version ?? 1;
  const sorted = [...entries].sort((a, b) => Buffer.compare(Buffer.from(a.path), Buffer.from(b.path)));
  const pathPool = Buffer.alloc(0);
  const mimePool = Buffer.alloc(0);
  const chunks = [];
  let pathPoolBytes = [];
  let mimePoolBytes = [];
  let pathOffset = 0;
  let mimeOffset = 0;
  // Keep paths and custom MIMEs in one deterministic string pool.
  const poolChunks = [];
  let poolLength = 0;
  const appendPoolString = (text) => {
    const bytes = Buffer.from(text, "utf8");
    const offset = poolLength;
    poolChunks.push(bytes);
    poolLength += bytes.length;
    return { offset, length: bytes.length };
  };
  const records = [];
  let dataOffsetRelative = 0;
  const dataChunks = [];
  for (const entry of sorted) {
    const pathRef = appendPoolString(entry.path);
    let mimeId = BUILTIN_MIMES.indexOf(entry.mime);
    let mimeRef = { offset: 0, length: 0 };
    if (mimeId === -1) {
      mimeId = 0xffff;
      mimeRef = appendPoolString(entry.mime);
    }
    const payload = Buffer.from(entry.data ?? Buffer.alloc(0));
    dataOffsetRelative = alignUp(dataOffsetRelative, 8);
    records.push({
      path: entry.path,
      pathRef,
      mimeId,
      mimeRef,
      dataOff: dataOffsetRelative,
      data: payload,
    });
    if (dataOffsetRelative > chunks.reduce((sum, chunk) => sum + chunk.length, 0)) {
      // Track gaps using an absolute cursor instead below.
    }
    dataChunks.push({ offset: dataOffsetRelative, bytes: payload });
    dataOffsetRelative += payload.length;
  }
  const stringPool = Buffer.concat(poolChunks);
  const headerSize = 32;
  const indexSize = sorted.length * 32;
  const v2TableSize = version === 2 ? 8 + sorted.length * 32 : 0;
  const stringsOffset = headerSize + indexSize + v2TableSize;
  const dataOffset = alignUp(stringsOffset + stringPool.length, 64);
  const dataRegionLength = dataOffsetRelative;
  const dataRegion = Buffer.alloc(dataRegionLength, 0);
  for (const chunk of dataChunks) chunk.bytes.copy(dataRegion, chunk.offset);
  const header = Buffer.alloc(32, 0);
  const magic = version === 2
    ? Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x02, 0x00, 0x00])
    : Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x01, 0x00, 0x00]);
  magic.copy(header, 0);
  header.writeUInt32LE(sorted.length, 8);
  header.writeUInt32LE(32, 12);
  header.writeUInt32LE(stringsOffset, 16);
  header.writeUInt32LE(stringPool.length, 20);
  header.writeUInt32LE(dataOffset, 24);
  header.writeUInt32LE(0, 28);
  const index = Buffer.alloc(indexSize, 0);
  records.forEach((record, i) => {
    const at = i * 32;
    index.writeBigUInt64LE(fnv1a64(Buffer.from(record.path, "utf8")), at);
    index.writeUInt32LE(record.pathRef.offset, at + 8);
    index.writeUInt16LE(record.pathRef.length, at + 12);
    index.writeUInt16LE(record.mimeId, at + 14);
    index.writeUInt32LE(record.dataOff, at + 16);
    index.writeUInt32LE(record.data.length, at + 20);
    index.writeUInt32LE(record.mimeRef.offset, at + 24);
    index.writeUInt16LE(record.mimeRef.length, at + 28);
    index.writeUInt16LE(0, at + 30);
  });
  const metadata = Buffer.alloc(dataOffset, 0);
  header.copy(metadata, 0);
  index.copy(metadata, 32);
  if (version === 2) {
    const tableAt = 32 + indexSize;
    metadata.writeUInt32LE(crc32(dataRegion), tableAt + 4);
    records.forEach((record, i) => {
      const digest = crypto.createHash("sha256").update(record.data).digest();
      digest.copy(metadata, tableAt + 8 + i * 32);
    });
  }
  stringPool.copy(metadata, stringsOffset);
  if (version === 2) {
    // Metadata CRC is last: it excludes its own four-byte field at tableAt.
    const metadataCrc = crc32(metadata.subarray(tableAt + 4), crc32(metadata.subarray(0, tableAt)));
    metadata.writeUInt32LE(metadataCrc, tableAt);
  }
  return Buffer.concat([metadata, dataRegion]);
}

export function makeAppendedBinary(runtimeBuffer, packBuffer, options = {}) {
  const align = options.align ?? 4096;
  const packOffset = alignUp(runtimeBuffer.length, align);
  const padding = options.padding ?? 0;
  const tail = options.tail ?? Buffer.alloc(0);
  const out = Buffer.alloc(packOffset + packBuffer.length + padding + 32 + tail.length, 0);
  runtimeBuffer.copy(out, 0);
  packBuffer.copy(out, packOffset);
  const trailer = Buffer.alloc(32, 0);
  Buffer.from([0x4f, 0x58, 0x50, 0x41, 0x43, 0x4b, 0x00, 0x00]).copy(trailer, 0);
  trailer.writeUInt32LE(1, 8);
  trailer.writeUInt32LE(0, 12);
  trailer.writeBigUInt64LE(BigInt(packOffset), 16);
  trailer.writeUInt32LE(packBuffer.length, 24);
  trailer.writeUInt32LE(crc32(packBuffer), 28);
  trailer.copy(out, packOffset + packBuffer.length + padding);
  tail.copy(out, packOffset + packBuffer.length + padding + 32);
  return out;
}

export function lldMap(sections, options = {}) {
  const lines = ["             VMA              LMA     Size Align Out     In      Symbol"];
  const line = (vma, size, align, rest) =>
    `${vma.toString(16).padStart(16)} ${vma.toString(16).padStart(16)} ${size.toString(16).padStart(8)} ${String(align).padStart(5)} ${rest}`;
  for (const section of sections) {
    const sVma = section.vma ?? 0;
    const sSize = section.size ?? 0;
    lines.push(line(sVma, sSize, section.align ?? 1, section.name));
    for (const input of section.inputs ?? []) {
      const iVma = input.vma ?? sVma;
      const iSize = input.size ?? 0;
      lines.push(line(iVma, iSize, input.align ?? 1, `        ${input.raw}`));
      for (const symbol of input.symbols ?? []) {
        const yVma = symbol.vma ?? iVma;
        lines.push(line(yVma, symbol.size ?? 0, symbol.align ?? 1, `                ${symbol.name}`));
      }
    }
  }
  return `${lines.join("\n")}\n`;
}

export function makeElfBuffer(options = {}) {
  const is64 = options.bits !== 32;
  const arch = options.arch ?? "x64";
  const machine = arch === "arm64" ? 183 : arch === "x86" ? 3 : 62;
  const headerSize = is64 ? 64 : 52;
  const sectionHeaderSize = is64 ? 64 : 40;
  const total = options.total ?? headerSize + sectionHeaderSize;
  const buffer = Buffer.alloc(total, 0);
  buffer[0] = 0x7f; buffer[1] = 0x45; buffer[2] = 0x4c; buffer[3] = 0x46;
  buffer[4] = is64 ? 2 : 1; // ELFCLASS
  buffer[5] = 1; // little endian
  buffer[6] = 1; // version
  buffer.writeUInt16LE(2, 16); // ET_EXEC
  buffer.writeUInt16LE(machine, 18);
  buffer.writeUInt32LE(1, 20); // version
  if (is64) {
    buffer.writeBigUInt64LE(BigInt(headerSize), 40); // e_shoff
    buffer.writeUInt16LE(headerSize, 52); // e_ehsize
    buffer.writeUInt16LE(sectionHeaderSize, 58); // e_shentsize
    buffer.writeUInt16LE(1, 60); // e_shnum
    buffer.writeUInt16LE(0, 62); // e_shstrndx
  } else {
    buffer.writeUInt32LE(headerSize, 32);
    buffer.writeUInt16LE(headerSize, 40);
    buffer.writeUInt16LE(sectionHeaderSize, 46);
    buffer.writeUInt16LE(1, 48);
    buffer.writeUInt16LE(0, 50);
  }
  return buffer;
}

export function makePeBuffer(options = {}) {
  const imageBase = options.imageBase ?? 0x140000000n;
  const sizeOfHeaders = options.sizeOfHeaders ?? 0x200;
  const rawPointer = options.rawPointer ?? 0x200;
  const rawSize = options.rawSize ?? 0x200;
  const virtualAddress = options.virtualAddress ?? 0x1000;
  const virtualSize = options.virtualSize ?? 0x100;
  const total = options.total ?? rawPointer + rawSize;
  const buffer = Buffer.alloc(total, 0);
  buffer.write("MZ", 0, "latin1");
  buffer.writeUInt32LE(0x40, 0x3c);
  const pe = 0x40;
  buffer.write("PE\0\0", pe, "latin1");
  buffer.writeUInt16LE(0x8664, pe + 4);
  buffer.writeUInt16LE(1, pe + 6); // one section
  buffer.writeUInt16LE(0, pe + 16);
  buffer.writeUInt16LE(0, pe + 18);
  buffer.writeUInt16LE(240, pe + 20);
  const opt = pe + 24;
  buffer.writeUInt16LE(0x20b, opt);
  buffer.writeBigUInt64LE(imageBase, opt + 24);
  buffer.writeUInt32LE(sizeOfHeaders, opt + 60);
  const table = opt + 240;
  buffer.write(".text", table, "latin1");
  buffer.writeUInt32LE(virtualSize, table + 8);
  buffer.writeUInt32LE(virtualAddress, table + 12);
  buffer.writeUInt32LE(rawSize, table + 16);
  buffer.writeUInt32LE(rawPointer, table + 20);
  buffer.writeUInt32LE(0x60000020, table + 36);
  return buffer;
}

export function makeMachOBuffer(options = {}) {
  const addr = options.addr ?? 0x100000000n;
  const fileOffset = options.fileOffset ?? 0x200;
  const sectionSize = options.sectionSize ?? 0x100;
  const segmentSize = options.segmentSize ?? 0x400;
  const total = options.total ?? 0x400;
  const buffer = Buffer.alloc(total, 0);
  buffer.writeUInt32LE(0xfeedfacf, 0);
  buffer.writeUInt32LE(0x0100000c, 4);
  buffer.writeUInt32LE(0, 8);
  buffer.writeUInt32LE(2, 12);
  buffer.writeUInt32LE(1, 16); // ncmds
  buffer.writeUInt32LE(152, 20); // sizeofcmds
  buffer.writeUInt32LE(0, 24);
  buffer.writeUInt32LE(0, 28);
  const cmd = 32;
  buffer.writeUInt32LE(0x19, cmd); // LC_SEGMENT_64
  buffer.writeUInt32LE(152, cmd + 4);
  buffer.write("__TEXT", cmd + 8, "latin1");
  buffer.writeBigUInt64LE(addr, cmd + 24);
  buffer.writeBigUInt64LE(BigInt(segmentSize), cmd + 32);
  buffer.writeBigUInt64LE(0n, cmd + 40);
  buffer.writeBigUInt64LE(BigInt(segmentSize), cmd + 48);
  buffer.writeUInt32LE(1, cmd + 64); // nsects
  const sect = cmd + 72;
  buffer.write("__text", sect, "latin1");
  buffer.write("__TEXT", sect + 16, "latin1");
  buffer.writeBigUInt64LE(addr, sect + 32);
  buffer.writeBigUInt64LE(BigInt(sectionSize), sect + 40);
  buffer.writeUInt32LE(fileOffset, sect + 48);
  buffer.writeUInt32LE(0, sect + 64); // S_REGULAR
  return buffer;
}

export function makeTempDir(prefix = "ledger-") {
  const base = "/tmp/opencode";
  fs.mkdirSync(base, { recursive: true });
  return fs.mkdtempSync(path.join(base, prefix));
}

export function runLedger(args, options = {}) {
  const result = spawnSync(process.execPath, [ledgerPath, ...args], {
    cwd: options.cwd ?? repoRoot,
    encoding: "utf8",
    timeout: options.timeout ?? 60_000,
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, ...(options.env ?? {}) },
  });
  return {
    status: result.status,
    signal: result.signal,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

export function assertCliError(result, code) {
  assert.notEqual(result.status, 0, `expected nonzero exit; stdout=${result.stdout.slice(0, 500)} stderr=${result.stderr.slice(0, 500)}`);
  assert.match(result.stderr, new RegExp(`ledger: ${code}:`), `stderr did not mention ${code}:\n${result.stderr}`);
}

export function assertReconciles(ledger) {
  const sum = ledger.distribution.components.reduce((total, entry) => total + entry.bytes, 0);
  assert.equal(sum, ledger.wholeBytes, "distribution components must equal wholeBytes");
  if (ledger.attribution) {
    const categorySum = Object.values(ledger.attribution.categories).reduce((total, value) => total + value, 0);
    assert.equal(categorySum, ledger.attribution.totalBytes, "categories must equal attribution totalBytes");
    for (const [category, bytes] of Object.entries(ledger.attribution.categories)) {
      assert.ok(Number.isSafeInteger(bytes) && bytes >= 0, `${category} must be a non-negative integer`);
    }
  }
}
