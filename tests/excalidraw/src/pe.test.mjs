// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { PE_SUBSYSTEM_CONSOLE, PE_SUBSYSTEM_GUI, parsePe, parsePeImports, readPeImports } from "./pe.mjs";

function image({ machine = 0xaa64, magic = 0x20b, subsystem = PE_SUBSYSTEM_GUI, characteristics = 0x0022 } = {}) {
  const pe = 0x80;
  const bytes = Buffer.alloc(pe + 24 + 240);
  bytes.writeUInt16LE(0x5a4d, 0);
  bytes.writeUInt32LE(pe, 0x3c);
  bytes.writeUInt32LE(0x00004550, pe);
  bytes.writeUInt16LE(machine, pe + 4);
  bytes.writeUInt16LE(characteristics, pe + 22);
  bytes.writeUInt16LE(magic, pe + 24);
  bytes.writeUInt16LE(subsystem, pe + 24 + 68);
  return bytes;
}

test("parsePe reads machine, format and a GUI subsystem", () => {
  assert.deepEqual(parsePe(image()), {
    machine: "ARM64",
    format: "PE32+",
    executableImage: true,
    dll: false,
    subsystem: "GUI",
    subsystemId: 2,
  });
});

test("parsePe tells a console x86-64 executable apart", () => {
  const info = parsePe(image({ machine: 0x8664, subsystem: PE_SUBSYSTEM_CONSOLE }));
  assert.equal(info.machine, "x86-64");
  assert.equal(info.subsystem, "console");
});

test("parsePe rejects files that are not PE images", () => {
  assert.equal(parsePe(Buffer.from("\x7fELF not a pe file at all, but long enough to read past the stub")), null);
  const broken = image();
  broken.writeUInt32LE(0, 0x80);
  assert.equal(parsePe(broken), null);
});

const RDATA = { virtualAddress: 0x3000, rawPointer: 0x400, size: 0x400 };

/**
 * Builds a PE image whose import tables live in an .rdata section mapped at
 * a different file offset from its RVA, so names resolve only through the
 * section table. Delay descriptors are RVA-based unless `delayVaBased`.
 */
function importingImage({ plus = true, imports = [], delayImports = [], delayVaBased = false, directoryCount = 16 } = {}) {
  const pe = 0x80;
  const optionalSize = plus ? 0xf0 : 0xe0;
  const optional = pe + 24;
  const imageBase = plus ? 0x140000000n : 0x400000n;
  const bytes = Buffer.alloc(RDATA.rawPointer + RDATA.size);
  bytes.writeUInt16LE(0x5a4d, 0);
  bytes.writeUInt32LE(pe, 0x3c);
  bytes.writeUInt32LE(0x00004550, pe);
  bytes.writeUInt16LE(plus ? 0x8664 : 0x014c, pe + 4);
  bytes.writeUInt16LE(2, pe + 6); // NumberOfSections
  bytes.writeUInt16LE(optionalSize, pe + 20);
  bytes.writeUInt16LE(0x0022, pe + 22);
  bytes.writeUInt16LE(plus ? 0x20b : 0x10b, optional);
  if (plus) bytes.writeBigUInt64LE(imageBase, optional + 24);
  else bytes.writeUInt32LE(Number(imageBase), optional + 28);
  bytes.writeUInt32LE(0x200, optional + 60); // SizeOfHeaders
  bytes.writeUInt16LE(PE_SUBSYSTEM_GUI, optional + 68);
  const countAt = optional + (plus ? 108 : 92);
  bytes.writeUInt32LE(directoryCount, countAt);
  const directory = (index, rva, size) => {
    bytes.writeUInt32LE(rva, countAt + 4 + index * 8);
    bytes.writeUInt32LE(size, countAt + 8 + index * 8);
  };
  const section = (index, name, virtualAddress, rawPointer, size) => {
    const at = optional + optionalSize + index * 40;
    bytes.write(name, at, "latin1");
    bytes.writeUInt32LE(size, at + 8);
    bytes.writeUInt32LE(virtualAddress, at + 12);
    bytes.writeUInt32LE(size, at + 16);
    bytes.writeUInt32LE(rawPointer, at + 20);
  };
  section(0, ".text", 0x1000, 0x200, 0x200);
  section(1, ".rdata", RDATA.virtualAddress, RDATA.rawPointer, RDATA.size);

  // .rdata holds the import descriptors, then the delay descriptors, then
  // the names, each table ending in a zeroed descriptor.
  const rva = (offset) => RDATA.virtualAddress + offset;
  const delayAt = (imports.length + 1) * 20;
  let nameAt = delayAt + (delayImports.length + 1) * 32;
  const name = (text) => {
    bytes.write(`${text}\0`, RDATA.rawPointer + nameAt, "latin1");
    nameAt += text.length + 1;
    return rva(nameAt - text.length - 1);
  };
  imports.forEach((dll, index) => {
    const at = RDATA.rawPointer + index * 20;
    bytes.writeUInt32LE(rva(0x300), at); // OriginalFirstThunk
    bytes.writeUInt32LE(name(dll), at + 12);
    bytes.writeUInt32LE(rva(0x380), at + 16); // FirstThunk
  });
  delayImports.forEach((dll, index) => {
    const at = RDATA.rawPointer + delayAt + index * 32;
    const nameRva = name(dll);
    bytes.writeUInt32LE(delayVaBased ? 0 : 1, at); // Attributes: 1 = RVA-based
    bytes.writeUInt32LE(delayVaBased ? Number(imageBase) + nameRva : nameRva, at + 4);
  });
  if (imports.length > 0) directory(1, rva(0), (imports.length + 1) * 20);
  if (delayImports.length > 0) directory(13, rva(delayAt), (delayImports.length + 1) * 32);
  return bytes;
}

test("parsePeImports lists a PE32+ image's import and delay-load DLLs through the section table", () => {
  const bytes = importingImage({
    imports: ["KERNEL32.dll", "USER32.dll", "api-ms-win-crt-runtime-l1-1-0.dll"],
    delayImports: ["d3d12.dll"],
  });
  assert.deepEqual(parsePeImports(bytes), {
    format: "PE32+",
    imports: ["KERNEL32.dll", "USER32.dll", "api-ms-win-crt-runtime-l1-1-0.dll"],
    delayImports: ["d3d12.dll"],
  });
});

test("parsePeImports reads a PE32 image and old virtual-address delay descriptors", () => {
  const bytes = importingImage({
    plus: false,
    imports: ["KERNEL32.dll"],
    delayImports: ["dwmapi.dll", "uxtheme.dll"],
    delayVaBased: true,
  });
  assert.deepEqual(parsePeImports(bytes), {
    format: "PE32",
    imports: ["KERNEL32.dll"],
    delayImports: ["dwmapi.dll", "uxtheme.dll"],
  });
});

test("parsePeImports reads only the data directories the header declares", () => {
  const bytes = importingImage({ imports: ["KERNEL32.dll"], delayImports: ["d3d12.dll"], directoryCount: 13 });
  assert.deepEqual(parsePeImports(bytes), { format: "PE32+", imports: ["KERNEL32.dll"], delayImports: [] });
});

test("parsePeImports returns empty lists for an image without import tables", () => {
  assert.deepEqual(parsePeImports(importingImage()), { format: "PE32+", imports: [], delayImports: [] });
});

test("parsePeImports rejects names outside every section and files that are not PE images", () => {
  const bytes = importingImage({ imports: ["KERNEL32.dll"] });
  bytes.writeUInt32LE(0x9000, RDATA.rawPointer + 12); // the first descriptor's name RVA
  assert.throws(() => parsePeImports(bytes), /name RVA 0x9000 is in no section/);
  assert.equal(parsePeImports(Buffer.from("\x7fELF not a pe file at all, but long enough to read past the stub")), null);
});

test("readPeImports reads the tables from a file with a pack appended", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-pe-"));
  try {
    const file = path.join(dir, "app.exe");
    const bytes = importingImage({ imports: ["KERNEL32.dll", "ws2_32.dll"], delayImports: ["dcomp.dll"] });
    // oxreact build appends the pack after the image, where no section maps.
    fs.writeFileSync(file, Buffer.concat([bytes, Buffer.alloc(8192, 0xa5)]));
    assert.deepEqual(readPeImports(file), parsePeImports(bytes));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
