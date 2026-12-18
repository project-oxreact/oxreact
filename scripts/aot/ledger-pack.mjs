// SPDX-License-Identifier: MIT
// `.oxpak` v1/v2 reading, your appended-runtime trailer locator, and
// deterministic distribution compression for the M0 size ledger.

import { spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import zlib from "node:zlib";

import { LedgerError, checkBounds, crc32 } from "./ledger-common.mjs";

const OXPK_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x01, 0x00, 0x00]);
const OXPK_V2_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x02, 0x00, 0x00]);
const TRAILER_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x41, 0x43, 0x4b, 0x00, 0x00]);
const TRAILER_SIZE = 32;
const TRAILER_ALIGN = 4096n;
const PACK_HEADER_SIZE = 32;
const PACK_ENTRY_SIZE = 32;
const PACK_DATA_ALIGN = 64;
const MIME_CUSTOM = 0xffff;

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

function readU16(buffer, offset) {
  checkBounds(buffer, offset, 2, "u16", "MALFORMED_PACK");
  return buffer.readUInt16LE(offset);
}
function readU32(buffer, offset) {
  checkBounds(buffer, offset, 4, "u32", "MALFORMED_PACK");
  return buffer.readUInt32LE(offset);
}
function readU64Big(buffer, offset) {
  checkBounds(buffer, offset, 8, "u64", "MALFORMED_PACK");
  return buffer.readBigUInt64LE(offset);
}
function readU64Safe(buffer, offset, what) {
  const value = readU64Big(buffer, offset);
  if (value > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new LedgerError("MALFORMED_PACK", `${what} exceeds safe integer`);
  }
  return Number(value);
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

export function isValidPackPath(path) {
  if (typeof path !== "string" || path.length === 0 || path[0] !== "/") return false;
  if (path.includes("\\") || path.includes("\0")) return false;
  const rest = path.slice(1);
  if (rest.length === 0) return false;
  return rest.split("/").every((segment) => segment.length > 0 && segment !== "." && segment !== "..");
}

export function decodePackTrailer(bytes, offset = 0) {
  checkBounds(bytes, offset, TRAILER_SIZE, "pack trailer", "MALFORMED_PACK");
  const slice = bytes.subarray(offset, offset + TRAILER_SIZE);
  if (!slice.subarray(0, 8).equals(TRAILER_MAGIC)) {
    throw new LedgerError("MALFORMED_TRAILER", "bad pack trailer magic");
  }
  const version = slice.readUInt32LE(8);
  if (version !== 1) {
    throw new LedgerError("MALFORMED_TRAILER", `unsupported pack trailer version ${version}`);
  }
  const flags = slice.readUInt32LE(12);
  if (flags !== 0) throw new LedgerError("MALFORMED_TRAILER", "non-zero pack trailer flags");
  const packOffset = slice.readBigUInt64LE(16);
  if (packOffset % TRAILER_ALIGN !== 0n) {
    throw new LedgerError("MALFORMED_TRAILER", `pack offset ${packOffset} is not 4096-byte aligned`);
  }
  if (packOffset > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new LedgerError("MALFORMED_TRAILER", "pack offset exceeds safe integer");
  }
  const packLen = slice.readUInt32LE(24);
  const packCrc32 = slice.readUInt32LE(28);
  return {
    packOffset: Number(packOffset),
    packLen,
    packCrc32,
    trailerBytes: TRAILER_SIZE,
    trailerPosition: offset,
  };
}

function peOverlayForTrailer(buffer) {
  if (buffer.length < 64 || buffer[0] !== 0x4d || buffer[1] !== 0x5a) return { signed: false, imageEnd: 0 };
  const pe = buffer.readUInt32LE(0x3c);
  if (pe + 24 > buffer.length) return { signed: false, imageEnd: 0 };
  if (buffer.subarray(pe, pe + 4).toString("latin1") !== "PE\0\0") return { signed: false, imageEnd: 0 };
  const sections = buffer.readUInt16LE(pe + 6);
  const optSize = buffer.readUInt16LE(pe + 20);
  const opt = pe + 24;
  if (optSize < 2 || opt + optSize > buffer.length) throw new LedgerError("MALFORMED_TRAILER", "invalid PE optional header");
  const magic = buffer.readUInt16LE(opt);
  const countOffset = magic === 0x10b ? 92 : magic === 0x20b ? 108 : null;
  if (countOffset === null || optSize < countOffset + 4) {
    throw new LedgerError("MALFORMED_TRAILER", "invalid PE optional header magic");
  }
  const directoryCount = buffer.readUInt32LE(opt + countOffset);
  if (countOffset + 4 + directoryCount * 8 > optSize) {
    throw new LedgerError("MALFORMED_TRAILER", "invalid PE data directory table");
  }
  const table = opt + optSize;
  if (sections === 0 || table + sections * 40 > buffer.length) {
    throw new LedgerError("MALFORMED_TRAILER", "invalid PE section table");
  }
  let imageEnd = table + sections * 40;
  imageEnd = Math.max(imageEnd, buffer.readUInt32LE(opt + 60));
  for (let i = 0; i < sections; i += 1) {
    const at = table + i * 40 + 16;
    const rawSize = buffer.readUInt32LE(at);
    const rawPtr = buffer.readUInt32LE(at + 4);
    if (rawSize > 0) imageEnd = Math.max(imageEnd, rawPtr + rawSize);
  }
  if (directoryCount < 5) return { signed: false, imageEnd };
  const entry = opt + countOffset + 4 + 4 * 8;
  const cert = buffer.readUInt32LE(entry);
  const size = buffer.readUInt32LE(entry + 4);
  if (cert === 0 && size === 0) return { signed: false, imageEnd };
  if (cert < imageEnd || cert % 8 !== 0 || size < 8 || size % 8 !== 0 || cert + size !== buffer.length) {
    return { signed: false, imageEnd };
  }
  // Validate the WIN_CERTIFICATE records so a random tail is not treated as a signature.
  let pos = cert;
  while (pos < buffer.length) {
    const length = buffer.readUInt32LE(pos);
    if (length <= 8 || !Number.isInteger(length)) return { signed: false, imageEnd };
    const revision = buffer.readUInt16LE(pos + 4);
    if (revision !== 0x100 && revision !== 0x200) return { signed: false, imageEnd };
    if (buffer.readUInt16LE(pos + 6) === 0) return { signed: false, imageEnd };
    pos += Math.ceil(length / 8) * 8;
    if (pos > buffer.length) return { signed: false, imageEnd };
  }
  return { signed: true, certificate: cert, imageEnd };
}

export function locatePackTrailer(buffer) {
  if (buffer.length < TRAILER_SIZE) return null;
  let end = buffer.length;
  let imageEnd = 0;
  let maxPadding = 0;
  if (buffer.length >= 2 && buffer[0] === 0x4d && buffer[1] === 0x5a) {
    let overlay;
    try {
      overlay = peOverlayForTrailer(buffer);
    } catch {
      return null;
    }
    if (overlay.signed) {
      end = overlay.certificate;
      imageEnd = overlay.imageEnd;
      maxPadding = 7;
    }
  }
  if (end < TRAILER_SIZE) return null;
  const windowLen = Math.min(TRAILER_SIZE + maxPadding, end);
  const windowStart = end - windowLen;
  const window = buffer.subarray(windowStart, end);
  for (let padding = 0; padding <= maxPadding; padding += 1) {
    const stop = windowLen - padding;
    const start = stop - TRAILER_SIZE;
    if (start < 0) break;
    let zeroTail = true;
    for (let i = stop; i < windowLen; i += 1) {
      if (window[i] !== 0) {
        zeroTail = false;
        break;
      }
    }
    if (!zeroTail) break;
    const slice = window.subarray(start, stop);
    if (!slice.subarray(0, 8).equals(TRAILER_MAGIC)) continue;
    const trailer = decodePackTrailer(slice, 0);
    const trailerPos = windowStart + start;
    if (trailer.packOffset < imageEnd) {
      throw new LedgerError("MALFORMED_TRAILER", "pack trailer offset precedes the runtime image end");
    }
    if (trailer.packOffset + trailer.packLen !== trailerPos) {
      throw new LedgerError("MALFORMED_TRAILER", "pack trailer does not point to a pack ending at the trailer");
    }
    return {
      ...trailer,
      trailerPosition: trailerPos,
      trailerBytes: TRAILER_SIZE,
      paddingAfterPackBytes: padding,
      tailAfterTrailerBytes: buffer.length - (trailerPos + TRAILER_SIZE),
    };
  }
  return null;
}

function decodeHeader(headerBuffer) {
  if (headerBuffer.length < PACK_HEADER_SIZE) {
    throw new LedgerError("MALFORMED_PACK", "pack header is truncated");
  }
  const magic = headerBuffer.subarray(0, 8);
  let version;
  if (magic.equals(OXPK_MAGIC)) version = 1;
  else if (magic.equals(OXPK_V2_MAGIC)) version = 2;
  else throw new LedgerError("MALFORMED_PACK", "bad `.oxpak` magic");
  const entryCount = headerBuffer.readUInt32LE(8);
  const indexOffset = headerBuffer.readUInt32LE(12);
  const stringsOffset = headerBuffer.readUInt32LE(16);
  const stringsLen = headerBuffer.readUInt32LE(20);
  const dataOffset = headerBuffer.readUInt32LE(24);
  const flags = headerBuffer.readUInt32LE(28);
  if (indexOffset !== PACK_HEADER_SIZE) {
    throw new LedgerError("MALFORMED_PACK", `pack index offset ${indexOffset} != 32`);
  }
  if (dataOffset % PACK_DATA_ALIGN !== 0) {
    throw new LedgerError("MALFORMED_PACK", `pack data offset ${dataOffset} is not 64-byte aligned`);
  }
  if (flags !== 0) throw new LedgerError("MALFORMED_PACK", "non-zero reserved pack header flags");
  return { version, entryCount, indexOffset, stringsOffset, stringsLen, dataOffset, flags };
}

function decodeEntry(buffer, at, packBufferLength, dataOffset) {
  checkBounds(buffer, at, PACK_ENTRY_SIZE, "pack index entry", "MALFORMED_PACK");
  const pathHash = readU64Big(buffer, at);
  const pathOff = buffer.readUInt32LE(at + 8);
  const pathLen = buffer.readUInt16LE(at + 12);
  const mimeId = buffer.readUInt16LE(at + 14);
  const dataOff = buffer.readUInt32LE(at + 16);
  const dataLen = buffer.readUInt32LE(at + 20);
  const mimeOff = buffer.readUInt32LE(at + 24);
  const mimeLen = buffer.readUInt16LE(at + 28);
  const entryFlags = buffer.readUInt16LE(at + 30);
  if (mimeId >= BUILTIN_MIMES.length && mimeId !== MIME_CUSTOM) {
    throw new LedgerError("MALFORMED_PACK", `invalid built-in MIME id ${mimeId}`);
  }
  if (mimeId !== MIME_CUSTOM && (mimeOff !== 0 || mimeLen !== 0)) {
    throw new LedgerError("MALFORMED_PACK", "built-in MIME entry has custom MIME fields");
  }
  if (dataOff % 8 !== 0) {
    throw new LedgerError("MALFORMED_PACK", `entry data offset ${dataOff} is not 8-byte aligned`);
  }
  if (entryFlags !== 0) throw new LedgerError("MALFORMED_PACK", "non-zero reserved entry flags");
  if (dataOff + dataLen > packBufferLength - dataOffset || dataOff + dataLen < dataOff) {
    throw new LedgerError("MALFORMED_PACK", "entry data range is outside the pack data region");
  }
  return { pathHash, pathOff, pathLen, mimeId, dataOff, dataLen, mimeOff, mimeLen, entryFlags };
}

function classifyPackEntry(path, mime) {
  if (path === "/__oxreact/document.bin") return "document";
  if (path.startsWith("/__oxreact_aot/")) return "bytecode-aot";
  if (path.startsWith("/__oxreact/")) return "pack-metadata";
  const lowerPath = path.toLowerCase();
  const lowerMime = mime.toLowerCase();
  if (lowerMime.includes("javascript") || /\.(?:m?js|cjs)$/.test(lowerPath)) return "javascript";
  if (lowerMime.includes("css") || lowerPath.endsWith(".css")) return "css";
  if (lowerMime.includes("html") || /\.html?$/.test(lowerPath)) return "html";
  if (lowerMime.includes("json") || /\.(?:json|webmanifest)$/.test(lowerPath)) return "json";
  if (lowerMime.startsWith("font/") || /\.(?:woff2?|ttf|otf)$/.test(lowerPath)) return "fonts";
  if (lowerMime.startsWith("image/") || /\.(?:png|jpe?g|webp|gif|svg|ico|avif|avif)$/.test(lowerPath)) return "images";
  if (lowerMime.includes("wasm") || lowerPath.endsWith(".wasm")) return "wasm";
  if (lowerMime.startsWith("text/")) return "text";
  return "other";
}

export function parsePack(packBuffer, options = {}) {
  const packLen = options.packLen ?? packBuffer.length;
  if (packLen < PACK_HEADER_SIZE || packLen > packBuffer.length) {
    throw new LedgerError("MALFORMED_PACK", `pack length ${packLen} is invalid for ${packBuffer.length} bytes`);
  }
  const bytes = packBuffer.subarray(0, packLen);
  const header = decodeHeader(bytes);
  const { version, entryCount, stringsOffset, stringsLen, dataOffset } = header;
  const expectedIndexEnd = PACK_HEADER_SIZE + entryCount * PACK_ENTRY_SIZE;
  if (!Number.isSafeInteger(expectedIndexEnd) || expectedIndexEnd > bytes.length) {
    throw new LedgerError("MALFORMED_PACK", "pack index extends past the pack bytes");
  }
  if (version === 2) {
    const poolStart = expectedIndexEnd + 8 + entryCount * 32;
    if (!Number.isSafeInteger(poolStart) || stringsOffset !== poolStart) {
      throw new LedgerError("MALFORMED_PACK", `v2 string pool offset ${stringsOffset} does not follow the digest table`);
    }
    const metadataEnd = (poolStart + stringsLen + PACK_DATA_ALIGN - 1) & ~(PACK_DATA_ALIGN - 1);
    if (metadataEnd !== dataOffset) {
      throw new LedgerError("MALFORMED_PACK", `v2 metadata end ${metadataEnd} does not match data offset ${dataOffset}`);
    }
    if (dataOffset > bytes.length) throw new LedgerError("MALFORMED_PACK", "v2 metadata extends past the pack bytes");
    const stored = readU32(bytes, expectedIndexEnd);
    // The stored metadata CRC covers metadata with its own four-byte field omitted.
    const actualMetadataCrc = crc32(bytes.subarray(expectedIndexEnd + 4, dataOffset), crc32(bytes.subarray(0, expectedIndexEnd)));
    if (stored !== actualMetadataCrc) {
      throw new LedgerError("MALFORMED_PACK", "v2 metadata CRC32 mismatch");
    }
  } else if (stringsOffset < expectedIndexEnd || stringsOffset + stringsLen < stringsOffset) {
    throw new LedgerError("MALFORMED_PACK", "pack string pool overlaps the index or overflows");
  }
  if (stringsOffset + stringsLen > dataOffset || dataOffset > bytes.length) {
    throw new LedgerError("MALFORMED_PACK", "pack sections overlap or exceed the pack bytes");
  }
  const pool = bytes.subarray(stringsOffset, stringsOffset + stringsLen);
  const entries = [];
  let previousPathBytes = null;
  let previousDataEnd = 0;
  let entriesTotalBytes = 0;
  const byMime = {};
  const byGroup = {};
  const digests = [];
  for (let i = 0; i < entryCount; i += 1) {
    const at = PACK_HEADER_SIZE + i * PACK_ENTRY_SIZE;
    const raw = decodeEntry(bytes, at, bytes.length, dataOffset);
    if (raw.pathOff + raw.pathLen > pool.length) {
      throw new LedgerError("MALFORMED_PACK", `entry ${i} path is outside the string pool`);
    }
    const pathBytes = pool.subarray(raw.pathOff, raw.pathOff + raw.pathLen);
    let path;
    try {
      path = new TextDecoder("utf-8", { fatal: true }).decode(pathBytes);
    } catch {
      throw new LedgerError("MALFORMED_PACK", `entry ${i} path is not valid UTF-8`);
    }
    if (!isValidPackPath(path)) throw new LedgerError("MALFORMED_PACK", `invalid pack path ${JSON.stringify(path)}`);
    if (previousPathBytes && Buffer.compare(previousPathBytes, pathBytes) >= 0) {
      throw new LedgerError("MALFORMED_PACK", "pack entries are not strictly sorted by path");
    }
    previousPathBytes = Buffer.from(pathBytes);
    if (fnv1a64(pathBytes) !== raw.pathHash) {
      throw new LedgerError("MALFORMED_PACK", `path hash mismatch for ${path}`);
    }
    let mime;
    if (raw.mimeId === MIME_CUSTOM) {
      if (raw.mimeOff + raw.mimeLen > pool.length || raw.mimeLen === 0) {
        throw new LedgerError("MALFORMED_PACK", `custom MIME of ${path} is out of range`);
      }
      try {
        mime = new TextDecoder("utf-8", { fatal: true }).decode(pool.subarray(raw.mimeOff, raw.mimeOff + raw.mimeLen));
      } catch {
        throw new LedgerError("MALFORMED_PACK", `custom MIME of ${path} is not valid UTF-8`);
      }
      if (mime.length === 0 || /[\0\r\n]/.test(mime)) {
        throw new LedgerError("MALFORMED_PACK", `invalid custom MIME of ${path}`);
      }
    } else {
      mime = BUILTIN_MIMES[raw.mimeId];
    }
    if (version === 2) {
      if (raw.dataOff < previousDataEnd) {
        throw new LedgerError("MALFORMED_PACK", "v2 entry payloads overlap or are unsorted");
      }
      previousDataEnd = raw.dataOff + raw.dataLen;
    }
    const digestOffset = expectedIndexEnd + 8 + i * 32;
    const digest = version === 2 ? bytes.subarray(digestOffset, digestOffset + 32) : null;
    if (version === 2) {
      const payload = bytes.subarray(dataOffset + raw.dataOff, dataOffset + raw.dataOff + raw.dataLen);
      const actual = crypto.createHash("sha256").update(payload).digest();
      if (!digest.equals(actual)) {
        throw new LedgerError("MALFORMED_PACK", `v2 SHA-256 digest mismatch for ${path}`);
      }
      digests.push(Buffer.from(digest).toString("hex"));
    }
    const group = classifyPackEntry(path, mime);
    entries.push({
      path,
      mime,
      group,
      bytes: raw.dataLen,
      offset: dataOffset + raw.dataOff,
      dataOffset: raw.dataOff,
    });
    entriesTotalBytes += raw.dataLen;
    byMime[mime] = (byMime[mime] ?? 0) + raw.dataLen;
    byGroup[group] = (byGroup[group] ?? 0) + raw.dataLen;
  }
  const v2TableBytes = version === 2 ? 8 + entryCount * 32 : 0;
  const dataRegionBytes = packLen - dataOffset;
  const paddingAndGapsBytes = packLen - PACK_HEADER_SIZE - entryCount * PACK_ENTRY_SIZE -
    v2TableBytes - stringsLen - entriesTotalBytes;
  if (paddingAndGapsBytes < 0) {
    throw new LedgerError("MALFORMED_PACK", "pack layout bytes are negative");
  }
  return {
    formatVersion: version,
    magic: version === 2 ? "OXPKv2" : "OXPKv1",
    packBytes: packLen,
    archiveBytes: options.archiveBytes ?? packLen,
    entryCount,
    dataOffset,
    indexBytes: entryCount * PACK_ENTRY_SIZE,
    stringPoolBytes: stringsLen,
    v2TableBytes,
    entriesTotalBytes,
    metadataBytes: packLen - entriesTotalBytes,
    paddingAndGapsBytes,
    entries,
    byMime,
    byGroup,
    crc32: options.crc32 ?? crc32(bytes),
    trailer: options.trailer ?? null,
    container: options.container ?? "standalone",
    offset: options.offset ?? 0,
  };
}

export function parsePackFromFile(buffer, kind, options = {}) {
  if (kind === "pack") {
    return parsePack(buffer, {
      packLen: buffer.length,
      container: "standalone",
      archiveBytes: buffer.length,
      ...options,
    });
  }
  const trailer = locatePackTrailer(buffer);
  if (!trailer) return null;
  if (trailer.packOffset + trailer.packLen > buffer.length) {
    throw new LedgerError("MALFORMED_TRAILER", "trailer pack range extends past end of file");
  }
  const slice = buffer.subarray(trailer.packOffset, trailer.packOffset + trailer.packLen);
  const actualCrc = crc32(slice);
  if (actualCrc !== trailer.packCrc32) {
    throw new LedgerError(
      "MALFORMED_TRAILER",
      `pack CRC32 mismatch: trailer has 0x${trailer.packCrc32.toString(16).padStart(8, "0")}, computed 0x${actualCrc.toString(16).padStart(8, "0")}`,
    );
  }
  const pack = parsePack(slice, {
    packLen: trailer.packLen,
    container: "appended",
    offset: trailer.packOffset,
    archiveBytes: trailer.packLen,
    trailer,
    crc32: actualCrc,
  });
  return { pack, trailer };
}

// ---------------------------------------------------------------------------
// Compression and deterministic bundle tar support.

function pipeSize(input, child, timeoutMs, method) {
  return new Promise((resolve, reject) => {
    let bytes = 0;
    let settled = false;
    let stderr = "";
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      child.kill("SIGKILL");
      reject(new LedgerError("COMPRESSION_TIMEOUT", `${method} compression exceeded ${timeoutMs} ms`));
    }, timeoutMs);
    const finish = (error, value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (error) reject(error);
      else resolve(value);
    };
    child.stdout.on("data", (chunk) => { bytes += chunk.length; });
    child.stderr.on("data", (chunk) => {
      if (stderr.length < 2048) stderr += chunk.toString("utf8");
    });
    child.on("error", (error) => {
      finish(new LedgerError("COMPRESSION_UNAVAILABLE", `${method} compression failed: ${error.message}`));
    });
    child.on("close", (code, signal) => {
      if (code === 0) finish(null, bytes);
      else finish(new LedgerError("COMPRESSION_FAILED", `${method} compression exited ${code ?? signal}: ${stderr.trim()}`));
    });
    if (input === null) {
      // Caller pipes a file into stdin.
    } else if (Buffer.isBuffer(input)) {
      child.stdin.end(input);
    }
  });
}

function commandSpec(method) {
  switch (method) {
    case "xz-9": return { command: "xz", args: ["-9", "-T1", "-c"] };
    case "zstd-19": return { command: "zstd", args: ["-19", "-T1", "-q", "-c"] };
    case "gzip-9": return { command: "gzip", args: ["-9", "-n", "-c"] };
    case "brotli-11": return { command: "brotli", args: ["-q", "11", "-c"] };
    default: return null;
  }
}

export const COMPRESSION_METHODS = ["xz-9", "zstd-19", "gzip-9", "brotli-11", "none"];

export function parseCompressionList(value) {
  if (value === undefined || value === null || value === "") return ["xz-9", "zstd-19"];
  const parts = String(value).split(",").map((part) => part.trim()).filter(Boolean);
  if (parts.length === 0) return ["xz-9", "zstd-19"];
  const methods = [];
  for (const part of parts) {
    if (!COMPRESSION_METHODS.includes(part)) {
      throw new LedgerError("BAD_ARGUMENT", `unknown compression method ${JSON.stringify(part)} (expected ${COMPRESSION_METHODS.join(", ")})`);
    }
    if (!methods.includes(part)) methods.push(part);
  }
  return methods;
}

export async function compressBufferToSize(buffer, method, options = {}) {
  const timeoutMs = options.timeoutMs ?? 180_000;
  if (method === "none") return buffer.length;
  if (method === "gzip-9") {
    return zlib.gzipSync(buffer, { level: 9, mtime: 0 }).length;
  }
  if (method === "brotli-11") {
    return zlib.brotliCompressSync(buffer, {
      params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 11 },
    }).length;
  }
  const spec = commandSpec(method);
  if (!spec) throw new LedgerError("BAD_ARGUMENT", `unknown compression method ${method}`);
  const child = spawn(spec.command, spec.args, { stdio: ["pipe", "pipe", "pipe"] });
  // Handle immediate spawn failure (ENOENT) before writing stdin.
  const done = pipeSize(buffer, child, timeoutMs, method);
  child.stdin.on("error", () => {});
  child.stdin.end(buffer);
  return done;
}

export async function compressFileToSize(filePath, method, options = {}) {
  const timeoutMs = options.timeoutMs ?? 180_000;
  if (method === "none") return fs.statSync(filePath).size;
  if (method === "gzip-9" || method === "brotli-11") {
    const buffer = fs.readFileSync(filePath);
    return compressBufferToSize(buffer, method, { timeoutMs });
  }
  const spec = commandSpec(method);
  if (!spec) throw new LedgerError("BAD_ARGUMENT", `unknown compression method ${method}`);
  const child = spawn(spec.command, spec.args, { stdio: ["pipe", "pipe", "pipe"] });
  const done = pipeSize(null, child, timeoutMs, method);
  const source = fs.createReadStream(filePath);
  source.on("error", (error) => {
    child.kill("SIGKILL");
    done.catch(() => {});
    // Reject the returned promise through stdin close; emit error on source path is handled below.
    child.emit("error", error);
  });
  source.pipe(child.stdin);
  child.stdin.on("error", () => {});
  try {
    return await done;
  } finally {
    source.destroy();
  }
}

export function tarRegularFiles(files) {
  // files: [{ path: relativePath, bytes: Buffer, mode?: number }]
  const sorted = [...files].sort((a, b) => a.path.localeCompare(b.path));
  const chunks = [];
  const octal = (value, width) => `${Math.max(0, Math.trunc(value))}`.padStart(width - 1, "0") + "\0";
  for (const file of sorted) {
    const name = file.path.replace(/^\/+/, "");
    const header = Buffer.alloc(512, 0);
    let prefix = "";
    let shortName = name;
    if (Buffer.byteLength(name) > 100) {
      const slash = name.lastIndexOf("/");
      prefix = name.slice(0, slash);
      shortName = name.slice(slash + 1);
      if (Buffer.byteLength(prefix) > 155 || Buffer.byteLength(shortName) > 100) {
        throw new LedgerError("BAD_ARGUMENT", `bundle path too long for ustar: ${name}`);
      }
    }
    header.write(shortName, 0, 100, "utf8");
    header.write(octal(file.mode ?? 0o644, 8), 100, 8, "ascii");
    header.write(octal(0, 8), 108, 8, "ascii"); // uid
    header.write(octal(0, 8), 116, 8, "ascii"); // gid
    header.write(octal(file.bytes.length, 12), 124, 12, "ascii");
    header.write(octal(0, 12), 136, 12, "ascii"); // mtime deterministic
    header.write("        ", 148, 8, "ascii"); // checksum placeholder
    header.write("0", 156, 1, "ascii");
    header.write("ustar\0", 257, 6, "ascii");
    header.write("00", 263, 2, "ascii");
    header.write(prefix, 345, 155, "utf8");
    let sum = 0;
    for (const byte of header) sum += byte;
    header.write(octal(sum, 8), 148, 8, "ascii");
    chunks.push(header, file.bytes);
    const padding = (512 - (file.bytes.length % 512)) % 512;
    if (padding > 0) chunks.push(Buffer.alloc(padding, 0));
  }
  chunks.push(Buffer.alloc(1024, 0));
  return Buffer.concat(chunks);
}

export function payloadBytesOfDirectory(root) {
  let total = 0;
  const entries = [];
  const visit = (dir, relative) => {
    const names = fs.readdirSync(dir).sort();
    for (const name of names) {
      const full = `${dir}/${name}`;
      const rel = relative ? `${relative}/${name}` : name;
      const stat = fs.lstatSync(full);
      if (stat.isSymbolicLink()) {
        entries.push({ path: rel, type: "symlink", bytes: 0 });
      } else if (stat.isDirectory()) {
        entries.push({ path: rel, type: "directory", bytes: 0 });
        visit(full, rel);
      } else if (stat.isFile()) {
        entries.push({ path: rel, type: "file", bytes: stat.size });
        total += stat.size;
      } else {
        entries.push({ path: rel, type: "other", bytes: 0 });
      }
    }
  };
  visit(root, "");
  return { totalBytes: total, entries };
}
