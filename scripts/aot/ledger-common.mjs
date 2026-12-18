// SPDX-License-Identifier: MIT
// Shared constants, errors and small helpers for the AOT size ledger.

import crypto from "node:crypto";
import fs from "node:fs";

export const SCHEMA_VERSION = 1;

export class LedgerError extends Error {
  constructor(code, message, details = undefined) {
    super(message);
    this.name = "LedgerError";
    this.code = code;
    if (details !== undefined) this.details = details;
  }
}

export const CATEGORIES = Object.freeze([
  "v8",
  "icu",
  "host-bindings",
  "style",
  "layout",
  "text",
  "gpu",
  "assets",
  "codecs",
  "platform",
  "dev-tooling",
  "shared",
  "unknown",
]);

export function emptyCategoryMap() {
  return Object.fromEntries(CATEGORIES.map((category) => [category, 0]));
}

export function isUint(value) {
  return Number.isSafeInteger(value) && value >= 0;
}

export function parseHex(value, what, lineNo = undefined) {
  if (typeof value !== "string" || !/^[0-9a-fA-F]+$/.test(value)) {
    const where = lineNo === undefined ? "" : ` at line ${lineNo}`;
    throw new LedgerError("MALFORMED_MAP", `invalid hexadecimal ${what} ${JSON.stringify(value)}${where}`);
  }
  const parsed = Number.parseInt(value, 16);
  if (!Number.isSafeInteger(parsed)) {
    const where = lineNo === undefined ? "" : ` at line ${lineNo}`;
    throw new LedgerError("MALFORMED_MAP", `${what} overflows safe integer${where}`);
  }
  return parsed;
}

export function parseDecimal(value, what, lineNo = undefined) {
  if (typeof value !== "string" || !/^[0-9]+$/.test(value)) {
    const where = lineNo === undefined ? "" : ` at line ${lineNo}`;
    throw new LedgerError("MALFORMED_MAP", `invalid ${what} ${JSON.stringify(value)}${where}`);
  }
  const parsed = Number.parseInt(value, 10);
  if (!Number.isSafeInteger(parsed)) {
    const where = lineNo === undefined ? "" : ` at line ${lineNo}`;
    throw new LedgerError("MALFORMED_MAP", `${what} overflows safe integer${where}`);
  }
  return parsed;
}

export function sha256Buffer(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}

export async function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  await new Promise((resolve, reject) => {
    const stream = fs.createReadStream(filePath);
    stream.on("error", reject);
    stream.on("data", (chunk) => hash.update(chunk));
    stream.on("end", resolve);
  });
  return hash.digest("hex");
}

export function sha256Path(filePath) {
  const bytes = fs.readFileSync(filePath);
  return sha256Buffer(bytes);
}

export function relativeDelta(baseline, candidate) {
  if (!Number.isFinite(baseline) || !Number.isFinite(candidate)) return null;
  if (baseline === 0) return candidate === 0 ? 0 : null;
  return ((candidate - baseline) / baseline) * 100;
}

export function reductionPercent(baseline, candidate) {
  if (!Number.isFinite(baseline) || !Number.isFinite(candidate)) return null;
  if (baseline === 0) return candidate === 0 ? 0 : null;
  return ((baseline - candidate) / baseline) * 100;
}

export function round(value, digits = 6) {
  if (!Number.isFinite(value)) return value;
  const factor = 10 ** digits;
  return Math.round(value * factor) / factor;
}

export function cwdRelative(filePath) {
  if (!filePath) return filePath;
  const cwd = process.cwd();
  const absolute = fs.existsSync(filePath) ? fs.realpathSync(filePath) : filePath;
  return absolute.startsWith(`${cwd}/`) ? absolute.slice(cwd.length + 1) : absolute;
}

// IEEE CRC32 (reflected polynomial 0xedb88320), used by pack trailers and v2 metadata.
const CRC_TABLE = new Uint32Array(256);
for (let i = 0; i < 256; i += 1) {
  let c = i;
  for (let bit = 0; bit < 8; bit += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  CRC_TABLE[i] = c >>> 0;
}

export function crc32(buffer, seed = 0) {
  let crc = (seed ^ 0xffffffff) >>> 0;
  for (let i = 0; i < buffer.length; i += 1) {
    crc = (CRC_TABLE[(crc ^ buffer[i]) & 0xff] ^ (crc >>> 8)) >>> 0;
  }
  return (crc ^ 0xffffffff) >>> 0;
}

export function checkBounds(buffer, offset, length, what, code = "MALFORMED_INPUT") {
  if (!isUint(offset) || !isUint(length) || offset + length > buffer.length) {
    throw new LedgerError(code, `${what} out of bounds (offset ${offset}, length ${length}, size ${buffer.length})`);
  }
}
