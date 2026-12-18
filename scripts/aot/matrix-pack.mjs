// SPDX-License-Identifier: MIT
// Pure-JS .oxpak v1/v2 reader, v1 builder, CRC32/FNV-1a helpers, and corruption
// / AOT-manifest mutators for M3/M8 compatibility matrix negative testing.
// Mirrors crates/oxreact-types/src/pack.rs and crates/oxreact-compact/src/bytecode/format.rs.

import crypto from "node:crypto";
import fs from "node:fs";

export const OXPK_V1_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x01, 0x00, 0x00]); // "OXPK\0\x01\0\0"
export const OXPK_V2_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x02, 0x00, 0x00]); // "OXPK\0\x02\0\0"
export const TRAILER_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x41, 0x43, 0x4b, 0x00, 0x00]); // "OXPACK\0\0"
export const OXDOC_MAGIC = Buffer.from([0x4f, 0x58, 0x44, 0x4f, 0x43, 0x00, 0x00, 0x00]); // "OXDOC\0\0\0"

export const PACK_HEADER_SIZE = 32;
export const PACK_ENTRY_SIZE = 32;
export const PACK_DATA_ALIGN = 64;
export const PACK_ENTRY_DATA_ALIGN = 8;
export const TRAILER_SIZE = 32;
export const TRAILER_VERSION = 1;
export const TRAILER_ALIGN = 4096;
export const MIME_CUSTOM = 0xffff;

export const AOT_PREFIX = "/__oxreact_aot/";
export const AOT_MANIFEST_PATH = "/__oxreact_aot/manifest.json";
export const DOCUMENT_PATH = "/__oxreact/document.bin";

export const BUILTIN_MIMES = Object.freeze([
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
]);

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

/** Standard IEEE 802.3 CRC-32 matching crc32fast in Rust. */
export function crc32(buffer) {
  let c = 0xffffffff;
  for (let i = 0; i < buffer.length; i++) {
    c = CRC32_TABLE[(c ^ buffer[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

/** 64-bit FNV-1a hash matching oxreact_types::pack::fnv1a_64. */
export function fnv1a64(bytes) {
  const buf = typeof bytes === "string" ? Buffer.from(bytes, "utf8") : bytes;
  let hash = 0xcbf29ce484222325n;
  const prime = 0x00000100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (let i = 0; i < buf.length; i++) {
    hash ^= BigInt(buf[i]);
    hash = (hash * prime) & mask;
  }
  return hash;
}

/** SHA-256 hex digest of a Buffer or UTF-8 string. */
export function sha256Hex(data) {
  return crypto.createHash("sha256").update(data).digest("hex");
}

/** SHA-256 hex digest of a file on disk. */
export function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(filePath, "r");
  try {
    const chunk = Buffer.allocUnsafe(64 * 1024);
    while (true) {
      const n = fs.readSync(fd, chunk, 0, chunk.length, null);
      if (n === 0) break;
      hash.update(n === chunk.length ? chunk : chunk.subarray(0, n));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

export function alignUp(value, align) {
  const rem = value % align;
  return rem === 0 ? value : value + (align - rem);
}

export function mimeIdFromStr(mime) {
  const idx = BUILTIN_MIMES.indexOf(mime);
  return idx >= 0 ? idx : MIME_CUSTOM;
}

/**
 * Locates an appended OXPACK trailer at the end of a binary buffer, if present.
 * Returns null if no OXPACK trailer magic is present.
 */
export function readTrailer(buf) {
  if (buf.length < TRAILER_SIZE) return null;
  const trailer = buf.subarray(buf.length - TRAILER_SIZE);
  if (!trailer.subarray(0, 8).equals(TRAILER_MAGIC)) return null;
  const version = trailer.readUInt32LE(8);
  const flags = trailer.readUInt32LE(12);
  const packOffset = Number(trailer.readBigUInt64LE(16));
  const packLen = trailer.readUInt32LE(24);
  const packCrc32 = trailer.readUInt32LE(28);
  const inBounds = packOffset >= 0 && packOffset + packLen <= buf.length - TRAILER_SIZE;
  const actualCrc32 = inBounds ? crc32(buf.subarray(packOffset, packOffset + packLen)) : null;
  return {
    version,
    flags,
    packOffset,
    packLen,
    packCrc32,
    actualCrc32,
    aligned: packOffset % TRAILER_ALIGN === 0,
    inBounds,
    crcValid: inBounds && actualCrc32 === packCrc32,
  };
}

/**
 * Extracts raw .oxpak bytes from either a standalone .oxpak file or an appended binary.
 */
export function extractPackBytes(fileBytes) {
  if (
    fileBytes.length >= 8 &&
    (fileBytes.subarray(0, 8).equals(OXPK_V1_MAGIC) || fileBytes.subarray(0, 8).equals(OXPK_V2_MAGIC))
  ) {
    return { container: "standalone-oxpak", packBytes: fileBytes, trailer: null };
  }
  const trailer = readTrailer(fileBytes);
  if (trailer && trailer.inBounds) {
    return {
      container: "appended-binary",
      packBytes: fileBytes.subarray(trailer.packOffset, trailer.packOffset + trailer.packLen),
      trailer,
    };
  }
  throw new Error("Input is neither a standalone .oxpak archive nor an appended runtime binary with a valid trailer");
}

/**
 * Parses a standalone .oxpak (v1 or v2) buffer into its header and entry list.
 */
export function parseOxpak(packBytes) {
  if (packBytes.length < PACK_HEADER_SIZE) {
    throw new Error(`Truncated .oxpak header (${packBytes.length} < ${PACK_HEADER_SIZE} bytes)`);
  }
  const magic = packBytes.subarray(0, 8);
  let formatVersion;
  if (magic.equals(OXPK_V1_MAGIC)) {
    formatVersion = 1;
  } else if (magic.equals(OXPK_V2_MAGIC)) {
    formatVersion = 2;
  } else {
    throw new Error(`Bad .oxpak magic: ${magic.toString("hex")}`);
  }
  const entryCount = packBytes.readUInt32LE(8);
  const indexOffset = packBytes.readUInt32LE(12);
  const stringsOffset = packBytes.readUInt32LE(16);
  const stringsLen = packBytes.readUInt32LE(20);
  const dataOffset = packBytes.readUInt32LE(24);
  const flags = packBytes.readUInt32LE(28);
  if (indexOffset !== PACK_HEADER_SIZE) {
    throw new Error(`Unexpected index_offset ${indexOffset} (expected ${PACK_HEADER_SIZE})`);
  }
  if (flags !== 0) {
    throw new Error(`Non-zero reserved header flags: ${flags}`);
  }
  if (dataOffset % PACK_DATA_ALIGN !== 0) {
    throw new Error(`Unaligned data_offset ${dataOffset}`);
  }
  if (stringsOffset + stringsLen > packBytes.length || dataOffset > packBytes.length) {
    throw new Error("Pack string pool or data section exceeds archive length");
  }

  const indexEnd = indexOffset + entryCount * PACK_ENTRY_SIZE;
  if (indexEnd > packBytes.length) {
    throw new Error("Pack index table exceeds archive length");
  }

  const stringPool = packBytes.subarray(stringsOffset, stringsOffset + stringsLen);
  const entries = [];
  for (let i = 0; i < entryCount; i++) {
    const off = indexOffset + i * PACK_ENTRY_SIZE;
    const pathHash = packBytes.readBigUInt64LE(off);
    const pathOff = packBytes.readUInt32LE(off + 8);
    const pathLen = packBytes.readUInt16LE(off + 12);
    const mimeId = packBytes.readUInt16LE(off + 14);
    const dataOff = packBytes.readUInt32LE(off + 16);
    const dataLen = packBytes.readUInt32LE(off + 20);
    const mimeOff = packBytes.readUInt32LE(off + 24);
    const mimeLen = packBytes.readUInt16LE(off + 28);
    const entryFlags = packBytes.readUInt16LE(off + 30);

    if (pathOff + pathLen > stringPool.length) {
      throw new Error(`Entry ${i} path range exceeds string pool`);
    }
    const entryPath = stringPool.subarray(pathOff, pathOff + pathLen).toString("utf8");
    let mime;
    if (mimeId === MIME_CUSTOM) {
      if (mimeOff + mimeLen > stringPool.length) {
        throw new Error(`Entry ${i} custom MIME range exceeds string pool`);
      }
      mime = stringPool.subarray(mimeOff, mimeOff + mimeLen).toString("utf8");
    } else if (mimeId < BUILTIN_MIMES.length) {
      mime = BUILTIN_MIMES[mimeId];
    } else {
      throw new Error(`Entry ${i} invalid mime_id ${mimeId}`);
    }
    const absStart = dataOffset + dataOff;
    const absEnd = absStart + dataLen;
    if (absEnd > packBytes.length) {
      throw new Error(`Entry ${entryPath} payload exceeds archive length (${absEnd} > ${packBytes.length})`);
    }
    entries.push({
      path: entryPath,
      pathHash,
      mime,
      mimeId,
      entryFlags,
      data: Buffer.from(packBytes.subarray(absStart, absEnd)),
    });
  }

  return {
    formatVersion,
    entryCount,
    stringsOffset,
    stringsLen,
    dataOffset,
    crc32: crc32(packBytes),
    entries,
  };
}

/**
 * Builds a structurally valid .oxpak v1 archive from `{ path, mime, data }[]`.
 * Entries are sorted lexicographically by UTF-8 path bytes as required by PackReader.
 */
export function buildOxpakV1(entriesInput) {
  const sorted = [...entriesInput]
    .map((e) => ({
      path: e.path,
      mime: e.mime ?? "application/octet-stream",
      data: Buffer.isBuffer(e.data) ? e.data : Buffer.from(e.data),
    }))
    .sort((a, b) => Buffer.compare(Buffer.from(a.path, "utf8"), Buffer.from(b.path, "utf8")));

  const seen = new Set();
  for (const e of sorted) {
    if (seen.has(e.path)) throw new Error(`Duplicate .oxpak entry path: ${e.path}`);
    seen.add(e.path);
  }

  const stringChunks = [];
  let stringCursor = 0;
  const pushString = (str) => {
    const b = Buffer.from(str, "utf8");
    const off = stringCursor;
    stringChunks.push(b);
    stringCursor += b.length;
    return { off, len: b.length };
  };

  const entryRecords = [];
  const dataChunks = [];
  let dataCursor = 0;

  for (const entry of sorted) {
    const pathSpan = pushString(entry.path);
    const mimeId = mimeIdFromStr(entry.mime);
    let mimeOff = 0;
    let mimeLen = 0;
    if (mimeId === MIME_CUSTOM) {
      const mSpan = pushString(entry.mime);
      mimeOff = mSpan.off;
      mimeLen = mSpan.len;
    }
    const alignedDataOff = alignUp(dataCursor, PACK_ENTRY_DATA_ALIGN);
    if (alignedDataOff > dataCursor) {
      dataChunks.push(Buffer.alloc(alignedDataOff - dataCursor));
      dataCursor = alignedDataOff;
    }
    dataChunks.push(entry.data);
    const dataLen = entry.data.length;
    dataCursor += dataLen;

    entryRecords.push({
      pathHash: fnv1a64(entry.path),
      pathOff: pathSpan.off,
      pathLen: pathSpan.len,
      mimeId,
      dataOff: alignedDataOff,
      dataLen,
      mimeOff,
      mimeLen,
      entryFlags: 0,
    });
  }

  const indexOffset = PACK_HEADER_SIZE;
  const stringsOffset = indexOffset + entryRecords.length * PACK_ENTRY_SIZE;
  const stringPool = Buffer.concat(stringChunks);
  const stringsLen = stringPool.length;
  const dataOffset = alignUp(stringsOffset + stringsLen, PACK_DATA_ALIGN);
  const preDataPad = Buffer.alloc(dataOffset - (stringsOffset + stringsLen));

  const header = Buffer.alloc(PACK_HEADER_SIZE);
  OXPK_V1_MAGIC.copy(header, 0);
  header.writeUInt32LE(entryRecords.length, 8);
  header.writeUInt32LE(indexOffset, 12);
  header.writeUInt32LE(stringsOffset, 16);
  header.writeUInt32LE(stringsLen, 20);
  header.writeUInt32LE(dataOffset, 24);
  header.writeUInt32LE(0, 28);

  const indexBuf = Buffer.alloc(entryRecords.length * PACK_ENTRY_SIZE);
  for (let i = 0; i < entryRecords.length; i++) {
    const rec = entryRecords[i];
    const off = i * PACK_ENTRY_SIZE;
    indexBuf.writeBigUInt64LE(rec.pathHash, off);
    indexBuf.writeUInt32LE(rec.pathOff, off + 8);
    indexBuf.writeUInt16LE(rec.pathLen, off + 12);
    indexBuf.writeUInt16LE(rec.mimeId, off + 14);
    indexBuf.writeUInt32LE(rec.dataOff, off + 16);
    indexBuf.writeUInt32LE(rec.dataLen, off + 20);
    indexBuf.writeUInt32LE(rec.mimeOff, off + 24);
    indexBuf.writeUInt16LE(rec.mimeLen, off + 28);
    indexBuf.writeUInt16LE(rec.entryFlags, off + 30);
  }

  return Buffer.concat([header, indexBuf, stringPool, preDataPad, ...dataChunks]);
}

/**
 * Appends an .oxpak archive to a host executable buffer with 4096-byte page alignment
 * and a valid 32-byte OXPACK trailer.
 */
export function appendPackWithTrailer(baseBytes, packBytes) {
  const packOffset = alignUp(baseBytes.length, TRAILER_ALIGN);
  const pad = Buffer.alloc(packOffset - baseBytes.length);
  const trailer = Buffer.alloc(TRAILER_SIZE);
  TRAILER_MAGIC.copy(trailer, 0);
  trailer.writeUInt32LE(TRAILER_VERSION, 8);
  trailer.writeUInt32LE(0, 12);
  trailer.writeBigUInt64LE(BigInt(packOffset), 16);
  trailer.writeUInt32LE(packBytes.length, 24);
  trailer.writeUInt32LE(crc32(packBytes), 28);
  return Buffer.concat([baseBytes, pad, packBytes, trailer]);
}

/**
 * Reads an existing .oxpak (or appended binary), applies a mutator `(entriesMap) => void`,
 * and rebuilds a structurally valid .oxpak v1 archive.
 */
export function mutateOxpakEntries(inputBytes, mutator) {
  const { packBytes } = extractPackBytes(inputBytes);
  const parsed = parseOxpak(packBytes);
  const map = new Map(parsed.entries.map((e) => [e.path, { path: e.path, mime: e.mime, data: e.data }]));
  mutator(map);
  return buildOxpakV1([...map.values()]);
}

/**
 * Inspects AOT metadata inside a pack (if any `/__oxreact_aot/*` entries exist)
 * without executing any code.
 */
export function inspectPackAotMetadata(filePath) {
  const bytes = fs.readFileSync(filePath);
  const { container, packBytes, trailer } = extractPackBytes(bytes);
  const parsed = parseOxpak(packBytes);
  const aotEntries = parsed.entries.filter((e) => e.path === "/__oxreact_aot" || e.path.startsWith(AOT_PREFIX));
  const manifestEntry = aotEntries.find((e) => e.path === AOT_MANIFEST_PATH) ?? null;
  let manifest = null;
  let manifestParseError = null;
  if (manifestEntry) {
    try {
      manifest = JSON.parse(manifestEntry.data.toString("utf8"));
    } catch (error) {
      manifestParseError = error instanceof Error ? error.message : String(error);
    }
  }
  return {
    container,
    formatVersion: parsed.formatVersion,
    entryCount: parsed.entryCount,
    packBytes: packBytes.length,
    packSha256: sha256Hex(packBytes),
    trailer,
    hasAotNamespace: aotEntries.length > 0,
    aotEntryPaths: aotEntries.map((e) => e.path),
    manifest,
    manifestParseError,
    entryPaths: parsed.entries.map((e) => e.path),
  };
}

/**
 * Validates AOT manifest & bytecode record invariants structurally against an
 * expected runtime descriptor (mirrors crates/oxreact-compact/src/bytecode.rs).
 * Returns `{ valid, mode, errors }`.
 */
export function validatePackAotStructure(packBytes, expectedDescriptor = null) {
  const parsed = parseOxpak(packBytes);
  const byPath = new Map(parsed.entries.map((e) => [e.path, e]));
  const aotEntries = parsed.entries.filter((e) => e.path === "/__oxreact_aot" || e.path.startsWith(AOT_PREFIX));
  if (aotEntries.length === 0) {
    return { valid: true, mode: "source-only", errors: [] };
  }
  const errors = [];
  const manifestEntry = byPath.get(AOT_MANIFEST_PATH);
  if (!manifestEntry) {
    return { valid: false, mode: "bytecode", errors: ["missing compact manifest"] };
  }
  let manifest;
  try {
    manifest = JSON.parse(manifestEntry.data.toString("utf8"));
  } catch (err) {
    return { valid: false, mode: "bytecode", errors: [`invalid compact manifest: ${err.message}`] };
  }
  if (manifest.schema !== 1) {
    errors.push(`unsupported compact schema ${manifest.schema}`);
  }
  if (!manifest.descriptor || typeof manifest.descriptor !== "object") {
    errors.push("missing compact descriptor in manifest");
  } else if (expectedDescriptor) {
    for (const key of [
      "schema",
      "runtime",
      "engine",
      "engineBuild",
      "compilerBuild",
      "bytecodeFormat",
      "arch",
      "os",
      "abi",
      "endian",
      "pointerBits",
      "jsValueBytes",
      "parser",
    ]) {
      if (expectedDescriptor[key] !== undefined && manifest.descriptor[key] !== expectedDescriptor[key]) {
        errors.push(
          `incompatible compact descriptor field ${key}: expected ${JSON.stringify(expectedDescriptor[key])}, found ${JSON.stringify(manifest.descriptor[key])}`,
        );
      }
    }
  }
  if (!Array.isArray(manifest.modules) || manifest.modules.length === 0) {
    errors.push("invalid compact entry or artifact count: modules must be non-empty");
  } else {
    const expectedExtraCount = aotEntries.length - 1;
    if (manifest.modules.length !== expectedExtraCount) {
      errors.push(
        `invalid compact entry or artifact count: manifest lists ${manifest.modules.length}, pack contains ${expectedExtraCount} .qbc artifacts`,
      );
    }
    for (const rec of manifest.modules) {
      const expectedId = sha256Hex(Buffer.from(String(rec.url ?? ""), "utf8"));
      if (rec.id !== expectedId) {
        errors.push(`invalid module record id for ${rec.url}`);
      }
      const src = byPath.get(rec.url);
      if (!src) {
        errors.push(`missing source module ${rec.url}`);
      } else if (src.data.length !== rec.sourceBytes || sha256Hex(src.data) !== rec.sourceSha256) {
        errors.push(`stale compact source digest for ${rec.url}`);
      }
      const qbc = byPath.get(rec.artifact);
      if (!qbc) {
        errors.push(`missing bytecode artifact ${rec.artifact}`);
      } else if (qbc.data.length !== rec.bytecodeBytes || sha256Hex(qbc.data) !== rec.bytecodeSha256) {
        errors.push(`invalid compact bytecode length or digest for ${rec.url}`);
      }
    }
  }
  return { valid: errors.length === 0, mode: "bytecode", errors, manifest };
}
