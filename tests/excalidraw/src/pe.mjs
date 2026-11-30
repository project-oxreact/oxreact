// SPDX-License-Identifier: MIT
// Reads the fields of a Windows PE executable that packaging checks: its
// headers and the DLLs its import and delay-load import tables name.

import fs from "node:fs";

export const PE_SUBSYSTEM_GUI = 2;
export const PE_SUBSYSTEM_CONSOLE = 3;

const MACHINES = new Map([
  [0x8664, "x86-64"],
  [0xaa64, "ARM64"],
  [0x014c, "i386"],
]);

const PE32_MAGIC = 0x10b;
const PE32_PLUS_MAGIC = 0x20b;
// Data directory indices (PE format, "Optional Header Data Directories").
const IMPORT_DIRECTORY = 1;
const DELAY_IMPORT_DIRECTORY = 13;
const IMPORT_DESCRIPTOR_BYTES = 20;
const DELAY_DESCRIPTOR_BYTES = 32;
const SECTION_HEADER_BYTES = 40;
// Bounds that keep a malformed table from turning into an endless walk.
const MAX_DESCRIPTORS = 4096;
const MAX_NAME_BYTES = 512;

/**
 * Parses the DOS stub, PE signature, COFF header and the start of the
 * optional header. Returns null when `bytes` is not a PE image.
 */
export function parsePe(bytes) {
  if (bytes.length < 0x40 || bytes.readUInt16LE(0) !== 0x5a4d) return null; // "MZ"
  const pe = bytes.readUInt32LE(0x3c);
  const optional = pe + 24;
  if (optional + 70 > bytes.length || bytes.readUInt32LE(pe) !== 0x00004550) return null; // "PE\0\0"
  const machine = bytes.readUInt16LE(pe + 4);
  const characteristics = bytes.readUInt16LE(pe + 22);
  const magic = bytes.readUInt16LE(optional);
  // The subsystem sits at the same offset in PE32 and PE32+ optional headers.
  const subsystem = bytes.readUInt16LE(optional + 68);
  return {
    machine: MACHINES.get(machine) ?? `0x${machine.toString(16)}`,
    format: magic === PE32_PLUS_MAGIC ? "PE32+" : magic === PE32_MAGIC ? "PE32" : `0x${magic.toString(16)}`,
    executableImage: (characteristics & 0x0002) !== 0,
    dll: (characteristics & 0x2000) !== 0,
    subsystem:
      subsystem === PE_SUBSYSTEM_GUI ? "GUI" : subsystem === PE_SUBSYSTEM_CONSOLE ? "console" : String(subsystem),
    subsystemId: subsystem,
  };
}

/** Reads the headers of the PE file at `file`, which lie in its first 4 KiB. */
export function readPe(file) {
  const handle = fs.openSync(file, "r");
  try {
    const bytes = Buffer.alloc(4096);
    const length = fs.readSync(handle, bytes, 0, bytes.length, 0);
    return parsePe(bytes.subarray(0, length));
  } finally {
    fs.closeSync(handle);
  }
}

/**
 * Lists the DLLs a PE image names in its import directory (loaded with the
 * image) and its delay-load import directory (loaded on first call), in table
 * order, for PE32 and PE32+ images. Returns null when `bytes` is not a PE
 * image; throws when an import table points outside the file.
 */
export function parsePeImports(bytes) {
  return importsFrom((offset, length) => bytes.subarray(offset, offset + length));
}

/** Reads the import tables of the PE file at `file` without loading it whole. */
export function readPeImports(file) {
  const handle = fs.openSync(file, "r");
  try {
    const size = fs.fstatSync(handle).size;
    return importsFrom((offset, length) => {
      const bytes = Buffer.alloc(Math.max(0, Math.min(length, size - offset)));
      const read = bytes.length > 0 ? fs.readSync(handle, bytes, 0, bytes.length, offset) : 0;
      return bytes.subarray(0, read);
    });
  } finally {
    fs.closeSync(handle);
  }
}

/** `read(offset, length)` returns up to `length` bytes of the file at `offset`. */
function importsFrom(read) {
  const image = imageLayout(read);
  if (!image) return null;
  const imports = [];
  walkDescriptors(read, image, image.directories[IMPORT_DIRECTORY], IMPORT_DESCRIPTOR_BYTES, (entry) => {
    imports.push(readName(read, image, entry.readUInt32LE(12), "import"));
  });
  const delayImports = [];
  walkDescriptors(read, image, image.directories[DELAY_IMPORT_DIRECTORY], DELAY_DESCRIPTOR_BYTES, (entry) => {
    // Bit 0 of the attributes marks the RVA-based (version 2) layout every
    // current linker writes. Without it the fields are virtual addresses.
    const rvaBased = (entry.readUInt32LE(0) & 1) !== 0;
    const name = entry.readUInt32LE(4);
    const rva = rvaBased ? name : Number(BigInt(name) - image.imageBase);
    delayImports.push(readName(read, image, rva, "delay-load import"));
  });
  return { format: image.format, imports, delayImports };
}

function imageLayout(read) {
  const dos = read(0, 0x40);
  if (dos.length < 0x40 || dos.readUInt16LE(0) !== 0x5a4d) return null;
  const pe = dos.readUInt32LE(0x3c);
  const coff = read(pe, 24);
  if (coff.length < 24 || coff.readUInt32LE(0) !== 0x00004550) return null;
  const sectionCount = coff.readUInt16LE(6);
  const optionalSize = coff.readUInt16LE(20);
  const optional = read(pe + 24, optionalSize);
  if (optional.length < 2 || optional.length < optionalSize) return null;
  const magic = optional.readUInt16LE(0);
  if (magic !== PE32_MAGIC && magic !== PE32_PLUS_MAGIC) return null;
  const plus = magic === PE32_PLUS_MAGIC;
  // PE32+ widens ImageBase and the four stack/heap sizes to 8 bytes, which
  // moves NumberOfRvaAndSizes and the data directories 16 bytes on.
  const countAt = plus ? 108 : 92;
  const directoriesAt = countAt + 4;
  if (optionalSize < directoriesAt) return null;
  const imageBase = plus ? optional.readBigUInt64LE(24) : BigInt(optional.readUInt32LE(28));
  const sizeOfHeaders = optional.readUInt32LE(60);
  const declared = optional.readUInt32LE(countAt);
  const directories = [];
  for (let index = 0; index < 16; index++) {
    const at = directoriesAt + index * 8;
    const present = index < declared && at + 8 <= optionalSize;
    directories.push(
      present ? { rva: optional.readUInt32LE(at), size: optional.readUInt32LE(at + 4) } : { rva: 0, size: 0 },
    );
  }
  const table = read(pe + 24 + optionalSize, sectionCount * SECTION_HEADER_BYTES);
  if (table.length < sectionCount * SECTION_HEADER_BYTES) return null;
  const sections = [];
  for (let index = 0; index < sectionCount; index++) {
    const at = index * SECTION_HEADER_BYTES;
    sections.push({
      name: table.toString("latin1", at, at + 8).replace(/\0+$/, ""),
      virtualSize: table.readUInt32LE(at + 8),
      virtualAddress: table.readUInt32LE(at + 12),
      rawSize: table.readUInt32LE(at + 16),
      rawPointer: table.readUInt32LE(at + 20),
    });
  }
  return { format: plus ? "PE32+" : "PE32", imageBase, sizeOfHeaders, directories, sections };
}

/**
 * Maps a relative virtual address to its file offset through the section
 * table, or returns null when no section holds file bytes for it.
 */
function rvaToOffset(image, rva) {
  if (rva < image.sizeOfHeaders) return rva;
  for (const section of image.sections) {
    const delta = rva - section.virtualAddress;
    const span = section.virtualSize === 0 ? section.rawSize : section.virtualSize;
    if (delta >= 0 && delta < span) return delta < section.rawSize ? section.rawPointer + delta : null;
  }
  return null;
}

function walkDescriptors(read, image, directory, entryBytes, visit) {
  if (directory.rva === 0 || directory.size === 0) return;
  const start = rvaToOffset(image, directory.rva);
  if (start === null) throw new Error(`import directory RVA 0x${directory.rva.toString(16)} is in no section`);
  // A zeroed descriptor ends the table; the directory size may or may not
  // count it, so the walk reads on to it rather than trusting the size.
  for (let index = 0; index < MAX_DESCRIPTORS; index++) {
    const entry = read(start + index * entryBytes, entryBytes);
    if (entry.length < entryBytes) throw new Error("import directory runs past the end of the file");
    if (entry.every((byte) => byte === 0)) return;
    visit(entry);
  }
  throw new Error(`import directory has more than ${MAX_DESCRIPTORS} entries`);
}

function readName(read, image, rva, table) {
  const offset = rva > 0 ? rvaToOffset(image, rva) : null;
  if (offset === null) throw new Error(`${table} name RVA 0x${rva.toString(16)} is in no section`);
  const bytes = read(offset, MAX_NAME_BYTES);
  const end = bytes.indexOf(0);
  if (end <= 0) throw new Error(`${table} name at 0x${offset.toString(16)} is empty or unterminated`);
  return bytes.toString("latin1", 0, end);
}
