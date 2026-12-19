// SPDX-License-Identifier: MIT
// Data-only parsers used by the V8 exclusion audit (scripts/aot/audit.mjs).
//
// Nothing in this module executes an audited binary. Binaries are read as
// bytes with bounded offsets: ELF/PE/Mach-O headers, import tables and markers
// are inspected directly. Missing, malformed or unrecognised evidence throws
// AuditInputError so the caller fails closed.

import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { StringDecoder } from "node:string_decoder";

export class AuditInputError extends Error {
  constructor(message, code = "invalid-evidence") {
    super(message);
    this.name = "AuditInputError";
    this.code = code;
  }
}

// ---------------------------------------------------------------------------
// V8 matchers

// Markers are chosen to be specific to V8 rather than a bare "v8" token. They
// survive symbol stripping because V8's fatal error messages, build flags and
// embedded snapshot/configuration strings remain in the executable image.
export const V8_BINARY_MARKERS = Object.freeze(
  [
    "v8::internal::",
    "v8::base::",
    "v8::platform::",
    "v8::FunctionCallbackInfo",
    "v8::SnapshotCreator",
    "v8::HandleScope",
    "v8::StartupData",
    "v8::Isolate",
    "v8::Context",
    "v8::Platform",
    "v8::ArrayBuffer",
    "v8::Promise",
    "v8::Object",
    "v8::String",
    "v8::Value",
    "v8::Local<",
    "v8::V8::",
    "V8 build configuration",
    "V8 snapshot",
    "V8_ENABLE_",
    "v8_enable_",
    "v8_context_snapshot",
    "v8_monolith",
    "libv8-",
    // Note: bare "rusty_v8" is intentionally not a binary marker. Crate
    // metadata/help text can mention it (for example rquickjs's own
    // documentation strings) without embedding V8. Link-map archive names
    // still match rusty_v8, and V8 images have v8::internal:: markers.
    "_ZN2v8",
    "_ZNK2v8",
    "@v8@@",
  ].sort((a, b) => b.length - a.length),
);

const V8_MARKER_SOURCE = V8_BINARY_MARKERS.map((marker) =>
  marker.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"),
).join("|");
const V8_MARKER_RE = new RegExp(V8_MARKER_SOURCE, "g");

export function isV8CrateName(name) {
  if (typeof name !== "string" || !name) return null;
  const normalized = name.toLowerCase().replace(/_/g, "-");
  if (
    normalized === "v8" ||
    normalized === "libv8" ||
    normalized === "rusty-v8" ||
    normalized === "v8-sys" ||
    normalized === "v8-platform" ||
    normalized === "v8-build" ||
    normalized === "v8-cmake"
  ) {
    return `V8 crate ${name}`;
  }
  if (
    normalized.startsWith("v8-") ||
    normalized.startsWith("rusty-v8-") ||
    normalized.startsWith("rusty-v8")
  ) {
    return `V8 crate ${name}`;
  }
  return null;
}

// Match an imported shared library/runtime library name. Only the basename is
// considered, so a project directory that happens to contain "v8" does not
// trigger this rule.
export function v8LibraryName(name) {
  if (typeof name !== "string" || !name) return null;
  const base = name.replace(/\\/g, "/").split("/").pop().trim().toLowerCase();
  if (!base) return null;
  let stem = base.replace(/\.framework$/i, "");
  stem = stem.replace(/\.(?:so|dylib|dll|lib|a|tbd)(?:\..*)?$/i, "");
  stem = stem.replace(/^lib/, "");
  if (!stem) return null;
  if (
    stem === "v8" ||
    stem.startsWith("v8_") ||
    stem.startsWith("v8-") ||
    stem.startsWith("rusty_v8") ||
    stem.startsWith("rusty-v8")
  ) {
    return `V8-bearing library ${base}`;
  }
  if (stem === "node") {
    return `Node runtime library ${base} (embeds V8)`;
  }
  return null;
}

// Match a symbol name from an import table, export table or link map. Supports
// Itanium (C++/Rust), MSVC C++ and plain C demangled forms.
export function v8SymbolName(symbol) {
  if (typeof symbol !== "string" || !symbol) return null;
  if (/(^|[^A-Za-z0-9_])v8::/.test(symbol)) return "v8:: namespace symbol";
  if (/(?:^|[^A-Za-z0-9])_ZNK?2v8/.test(symbol) || /_ZN2v8/.test(symbol)) {
    return "Itanium-mangled v8 symbol";
  }
  if (/@v8@@/.test(symbol)) return "MSVC-mangled v8 symbol";
  if (/^rusty_v8(?:_|$)/.test(symbol)) return "rusty_v8 symbol";
  if (/^v8_(?:internal|base|platform|Isolate|Context|Initialize|Dispose)/.test(symbol)) {
    return "V8 C symbol";
  }
  return null;
}

function v8MapArtifactPattern(line) {
  const patterns = [
    /(?:^|[/\\\s(])(?:lib)?v8(?:[._-][A-Za-z0-9._-]*)?\.(?:rlib|a|lib|o|obj|so|dylib|dll|tbd)(?:\.[0-9]+)*/i,
    /(?:^|[/\\\s(])rusty[-_]v8(?:[._-][A-Za-z0-9._-]*)?\.(?:rlib|a|lib|o|obj|so|dylib|dll|tbd)/i,
    /(?:^|[._-])v8-[0-9a-f]{8,}[._-]/i,
    /(?:^|[/\\\s(])libnode\.(?:so|dylib|a|lib|dll)/i,
  ];
  for (const pattern of patterns) {
    const match = pattern.exec(line);
    if (match) return match[0].trim();
  }
  return null;
}

function v8MapSymbolPattern(line) {
  const patterns = [
    /(?:^|[^A-Za-z0-9_])v8::[A-Za-z_][A-Za-z0-9_:<>~]*/,
    /_ZNK?2v8[A-Za-z0-9_$]*/,
    /@v8@@[A-Za-z0-9_$?@]*/,
    /(?:^|[\s(])v8_(?:internal|base|platform|Isolate|Context|Initialize|Dispose)[A-Za-z0-9_]*/,
  ];
  for (const pattern of patterns) {
    const match = pattern.exec(line);
    if (match) return match[0].trim();
  }
  return null;
}

// ---------------------------------------------------------------------------
// File helpers

export function canonicalPath(filePath) {
  const resolved = path.resolve(filePath);
  try {
    return fs.realpathSync.native(resolved);
  } catch {
    return resolved;
  }
}

export function sameFilePath(a, b) {
  const ca = canonicalPath(a);
  const cb = canonicalPath(b);
  if (process.platform === "win32") return ca.toLowerCase() === cb.toLowerCase();
  return ca === cb;
}

function openExisting(filePath, label = "file") {
  let fd;
  try {
    fd = fs.openSync(filePath, "r");
  } catch (error) {
    if (error?.code === "ENOENT") {
      throw new AuditInputError(`missing ${label}: ${filePath}`, "missing-file");
    }
    throw new AuditInputError(`cannot open ${label} ${filePath}: ${error.message}`, "unreadable-evidence");
  }
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile()) {
      throw new AuditInputError(`${label} is not a regular file: ${filePath}`, "invalid-evidence");
    }
    return { fd, size: stat.size };
  } catch (error) {
    fs.closeSync(fd);
    if (error instanceof AuditInputError) throw error;
    throw new AuditInputError(`cannot stat ${label} ${filePath}: ${error.message}`, "unreadable-evidence");
  }
}

function readFileText(filePath, label) {
  try {
    return fs.readFileSync(filePath, "utf8");
  } catch (error) {
    if (error?.code === "ENOENT") {
      throw new AuditInputError(`missing ${label}: ${filePath}`, "missing-file");
    }
    throw new AuditInputError(`cannot read ${label} ${filePath}: ${error.message}`, "unreadable-evidence");
  }
}

class FileView {
  constructor(fd, base, length, totalSize) {
    this.fd = fd;
    this.base = base;
    this.length = length;
    this.totalSize = totalSize;
  }

  slice(offset, length, label = "slice") {
    if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(length) || offset < 0 || length < 0) {
      throw new AuditInputError(`invalid ${label} bounds`);
    }
    if (offset + length > this.length) {
      throw new AuditInputError(`truncated binary while reading ${label}`);
    }
    return new FileView(this.fd, this.base + offset, length, this.totalSize);
  }

  read(offset, length, label = "binary data") {
    if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(length) || offset < 0 || length < 0) {
      throw new AuditInputError(`invalid ${label} bounds`);
    }
    if (offset + length > this.length) {
      throw new AuditInputError(`truncated binary while reading ${label}`);
    }
    const buffer = Buffer.allocUnsafe(length);
    let done = 0;
    while (done < length) {
      const n = fs.readSync(this.fd, buffer, done, length - done, this.base + offset + done);
      if (n <= 0) throw new AuditInputError(`short read while reading ${label}`);
      done += n;
    }
    return buffer;
  }

  readCString(offset, label = "string", maxLength = 4096) {
    if (!Number.isSafeInteger(offset) || offset < 0 || offset >= this.length) {
      throw new AuditInputError(`invalid string offset in ${label}`);
    }
    const limit = Math.min(maxLength, this.length - offset);
    let result = "";
    let pos = 0;
    while (pos < limit) {
      const step = Math.min(256, limit - pos);
      const bytes = this.read(offset + pos, step, label);
      const nul = bytes.indexOf(0);
      if (nul !== -1) {
        result += bytes.subarray(0, nul).toString("latin1");
        return result;
      }
      result += bytes.toString("latin1");
      pos += step;
    }
    throw new AuditInputError(`${label} is not NUL-terminated within ${maxLength} bytes`);
  }
}

function readU16(buffer, offset, endian) {
  return endian === "le" ? buffer.readUInt16LE(offset) : buffer.readUInt16BE(offset);
}
function readU32(buffer, offset, endian) {
  return endian === "le" ? buffer.readUInt32LE(offset) : buffer.readUInt32BE(offset);
}
function readU64(buffer, offset, endian) {
  const value = endian === "le" ? buffer.readBigUInt64LE(offset) : buffer.readBigUInt64BE(offset);
  if (value > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new AuditInputError("binary offset/size exceeds safe integer range");
  }
  return Number(value);
}

function cStringFromBuffer(buffer, offset, label) {
  if (!Number.isSafeInteger(offset) || offset < 0 || offset >= buffer.length) {
    throw new AuditInputError(`invalid string offset in ${label}`);
  }
  const nul = buffer.indexOf(0, offset);
  const end = nul === -1 ? buffer.length : nul;
  return buffer.subarray(offset, end).toString("latin1");
}

// ---------------------------------------------------------------------------
// ELF parsing (Linux/BSD). Supports 32/64-bit and both byte orders.

function parseElf(view) {
  if (view.length < 52) throw new AuditInputError("truncated ELF identification header");
  const ident = view.read(0, 16, "ELF ident");
  const elfClass = ident[4];
  const elfData = ident[5];
  if (elfClass !== 1 && elfClass !== 2) throw new AuditInputError(`unsupported ELF class ${elfClass}`);
  if (elfData !== 1 && elfData !== 2) throw new AuditInputError(`unsupported ELF data encoding ${elfData}`);
  const is64 = elfClass === 2;
  const endian = elfData === 1 ? "le" : "be";
  const headerSize = is64 ? 64 : 52;
  if (view.length < headerSize) throw new AuditInputError("truncated ELF header");
  const header = view.read(0, headerSize, "ELF header");
  const eType = readU16(header, 16, endian);
  const eMachine = readU16(header, 18, endian);
  let ePhOff;
  let eShOff;
  let eFlags;
  let eEhSize;
  let ePhentSize;
  let ePhNum;
  let eShentSize;
  let eShNum;
  let eShStrNdx;
  if (is64) {
    ePhOff = readU64(header, 32, endian);
    eShOff = readU64(header, 40, endian);
    eFlags = readU32(header, 48, endian);
    eEhSize = readU16(header, 52, endian);
    ePhentSize = readU16(header, 54, endian);
    ePhNum = readU16(header, 56, endian);
    eShentSize = readU16(header, 58, endian);
    eShNum = readU16(header, 60, endian);
    eShStrNdx = readU16(header, 62, endian);
  } else {
    ePhOff = readU32(header, 28, endian);
    eShOff = readU32(header, 32, endian);
    eFlags = readU32(header, 36, endian);
    eEhSize = readU16(header, 40, endian);
    ePhentSize = readU16(header, 42, endian);
    ePhNum = readU16(header, 44, endian);
    eShentSize = readU16(header, 46, endian);
    eShNum = readU16(header, 48, endian);
    eShStrNdx = readU16(header, 50, endian);
  }
  if (eEhSize < headerSize) throw new AuditInputError("invalid ELF header size");
  const expectedPhEnt = is64 ? 56 : 32;
  const expectedShEnt = is64 ? 64 : 40;

  // Program headers (may be absent in synthetic or object-like inputs).
  const programHeaders = [];
  if (ePhNum > 0) {
    if (ePhentSize < expectedPhEnt) throw new AuditInputError("invalid ELF program header entry size");
    if (ePhOff + ePhNum * ePhentSize > view.length) {
      throw new AuditInputError("truncated ELF program header table");
    }
    const table = view.read(ePhOff, ePhNum * ePhentSize, "ELF program headers");
    for (let i = 0; i < ePhNum; i++) {
      const o = i * ePhentSize;
      let pType;
      let pOffset;
      let pVaddr;
      let pFilesz;
      let pMemsz;
      let pFlags;
      if (is64) {
        pType = readU32(table, o, endian);
        pFlags = readU32(table, o + 4, endian);
        pOffset = readU64(table, o + 8, endian);
        pVaddr = readU64(table, o + 16, endian);
        pFilesz = readU64(table, o + 32, endian);
        pMemsz = readU64(table, o + 40, endian);
      } else {
        pType = readU32(table, o, endian);
        pOffset = readU32(table, o + 4, endian);
        pVaddr = readU32(table, o + 8, endian);
        pFilesz = readU32(table, o + 16, endian);
        pMemsz = readU32(table, o + 20, endian);
        pFlags = readU32(table, o + 24, endian);
      }
      if (pOffset + pFilesz > view.length) {
        throw new AuditInputError("ELF program header points beyond end of file");
      }
      programHeaders.push({ type: pType, offset: pOffset, vaddr: pVaddr, filesz: pFilesz, memsz: pMemsz, flags: pFlags });
    }
  }

  // Section headers (may be absent if stripped aggressively or synthetic).
  const sections = [];
  let sectionNames = Buffer.alloc(0);
  if (eShOff !== 0 && eShNum > 0) {
    if (eShentSize < expectedShEnt) throw new AuditInputError("invalid ELF section header entry size");
    if (eShOff + eShNum * eShentSize > view.length) {
      throw new AuditInputError("truncated ELF section header table");
    }
    let table = view.read(eShOff, eShNum * eShentSize, "ELF section headers");
    const raw = [];
    for (let i = 0; i < eShNum; i++) {
      const o = i * eShentSize;
      let shName;
      let shType;
      let shFlags;
      let shAddr;
      let shOffset;
      let shSize;
      let shLink;
      let shInfo;
      let shAddralign;
      let shEntsize;
      if (is64) {
        shName = readU32(table, o, endian);
        shType = readU32(table, o + 4, endian);
        shFlags = readU64(table, o + 8, endian);
        shAddr = readU64(table, o + 16, endian);
        shOffset = readU64(table, o + 24, endian);
        shSize = readU64(table, o + 32, endian);
        shLink = readU32(table, o + 40, endian);
        shInfo = readU32(table, o + 44, endian);
        shAddralign = readU64(table, o + 48, endian);
        shEntsize = readU64(table, o + 56, endian);
      } else {
        shName = readU32(table, o, endian);
        shType = readU32(table, o + 4, endian);
        shFlags = readU32(table, o + 8, endian);
        shAddr = readU32(table, o + 12, endian);
        shOffset = readU32(table, o + 16, endian);
        shSize = readU32(table, o + 20, endian);
        shLink = readU32(table, o + 24, endian);
        shInfo = readU32(table, o + 28, endian);
        shAddralign = readU32(table, o + 32, endian);
        shEntsize = readU32(table, o + 36, endian);
      }
      if (shType !== 8 && shType !== 0 && shOffset + shSize > view.length) {
        throw new AuditInputError("ELF section points beyond end of file");
      }
      raw.push({
        nameOffset: shName,
        type: shType,
        flags: shFlags,
        addr: shAddr,
        offset: shOffset,
        size: shSize,
        link: shLink,
        info: shInfo,
        entsize: shEntsize,
      });
    }
    if (eShStrNdx < raw.length) {
      const strSec = raw[eShStrNdx];
      if (strSec.size > 64 * 1024 * 1024) throw new AuditInputError("ELF section-name table is too large");
      sectionNames = view.read(strSec.offset, strSec.size, "ELF section-name table");
    }
    for (const section of raw) {
      let name = "";
      if (section.nameOffset < sectionNames.length) {
        name = cStringFromBuffer(sectionNames, section.nameOffset, "ELF section name");
      }
      sections.push({ ...section, name });
    }
  }
  // SHT_SYMTAB is 2, SHT_DYNSYM is 11 (ELF gABI).
  const hasSymtab = sections.some((section) => section.type === 2 || section.name === ".symtab");
  const stripped = !hasSymtab;

  const vaddrToOffset = (address, label) => {
    for (const ph of programHeaders) {
      if (ph.type !== 1) continue;
      if (address >= ph.vaddr && address < ph.vaddr + ph.filesz) {
        return ph.offset + (address - ph.vaddr);
      }
    }
    throw new AuditInputError(`cannot map ${label} virtual address 0x${address.toString(16)} to file offset`);
  };

  // Dynamic section: collect DT_NEEDED strings from PT_DYNAMIC or .dynamic.
  const dynamicEntries = [];
  const dynamicSection = sections.find((section) => section.name === ".dynamic");
  const dynamicHeader = programHeaders.find((ph) => ph.type === 2);
  let dynamicOffset = null;
  let dynamicSize = 0;
  if (dynamicHeader) {
    dynamicOffset = dynamicHeader.offset;
    dynamicSize = dynamicHeader.filesz;
  } else if (dynamicSection) {
    dynamicOffset = dynamicSection.offset;
    dynamicSize = dynamicSection.size;
  }
  if (dynamicOffset !== null) {
    if (dynamicSize > 64 * 1024 * 1024) throw new AuditInputError("ELF dynamic section is too large");
    const entrySize = is64 ? 16 : 8;
    const bytes = view.read(dynamicOffset, dynamicSize - (dynamicSize % entrySize), "ELF dynamic section");
    for (let o = 0; o + entrySize <= bytes.length; o += entrySize) {
      let tag;
      let value;
      if (is64) {
        tag = readU64(bytes, o, endian);
        value = readU64(bytes, o + 8, endian);
      } else {
        tag = readU32(bytes, o, endian);
        value = readU32(bytes, o + 4, endian);
      }
      if (tag === 0) break;
      dynamicEntries.push({ tag, value });
    }
  }

  const libraries = [];
  const needed = dynamicEntries.filter((entry) => entry.tag === 1).map((entry) => entry.value);
  if (needed.length > 0) {
    const strtabEntry = dynamicEntries.find((entry) => entry.tag === 5);
    const strszEntry = dynamicEntries.find((entry) => entry.tag === 10);
    if (!strtabEntry) throw new AuditInputError("ELF dynamic section has DT_NEEDED without DT_STRTAB");
    let strtabOffset;
    let strtabSize;
    if (strszEntry) {
      strtabSize = strszEntry.value;
      if (strtabSize > 64 * 1024 * 1024) throw new AuditInputError("ELF dynamic string table is too large");
      strtabOffset = vaddrToOffset(strtabEntry.value, "DT_STRTAB");
      if (strtabOffset + strtabSize > view.length) {
        throw new AuditInputError("ELF dynamic string table extends beyond end of file");
      }
    } else {
      strtabOffset = vaddrToOffset(strtabEntry.value, "DT_STRTAB");
      strtabSize = Math.min(64 * 1024 * 1024, view.length - strtabOffset);
      const load = programHeaders.find(
        (ph) => ph.type === 1 && strtabEntry.value >= ph.vaddr && strtabEntry.value < ph.vaddr + ph.filesz,
      );
      if (load) strtabSize = Math.min(strtabSize, load.offset + load.filesz - strtabOffset);
    }
    const strtab = view.read(strtabOffset, strtabSize, "ELF dynamic string table");
    for (const offset of needed) {
      if (offset >= strtab.length) throw new AuditInputError("DT_NEEDED offset outside ELF dynamic string table");
      libraries.push(cStringFromBuffer(strtab, offset, "DT_NEEDED name"));
    }
  }

  // Undefined dynamic symbols are imports. Read .dynsym when section headers
  // survive; marker and library scans still cover aggressively stripped files.
  const importedSymbols = [];
  const dynsymSection = sections.find((section) => section.type === 11 || section.name === ".dynsym");
  if (dynsymSection && dynsymSection.link < sections.length) {
    const strSection = sections[dynsymSection.link];
    if (strSection.size > 128 * 1024 * 1024 || dynsymSection.size > 128 * 1024 * 1024) {
      throw new AuditInputError("ELF dynamic symbol tables are too large");
    }
    const strtab = view.read(strSection.offset, strSection.size, "ELF dynamic symbol strings");
    const entsize = dynsymSection.entsize || (is64 ? 24 : 16);
    const minimum = is64 ? 24 : 16;
    if (entsize < minimum) throw new AuditInputError("invalid ELF dynamic symbol entry size");
    const count = Math.floor(dynsymSection.size / entsize);
    if (count > 2_000_000) throw new AuditInputError("ELF dynamic symbol count is unreasonable");
    const table = view.read(dynsymSection.offset, count * entsize, "ELF dynamic symbols");
    for (let i = 0; i < count; i++) {
      const o = i * entsize;
      let stName;
      let stShndx;
      if (is64) {
        stName = readU32(table, o, endian);
        stShndx = readU16(table, o + 6, endian);
      } else {
        stName = readU32(table, o, endian);
        stShndx = readU16(table, o + 14, endian);
      }
      if (stShndx !== 0 || stName === 0 || stName >= strtab.length) continue;
      const symbol = cStringFromBuffer(strtab, stName, "ELF dynamic symbol name");
      if (symbol) importedSymbols.push(symbol);
    }
  }

  const archNames = new Map([
    [3, "x86"],
    [6, "x86_64"],
    [40, "arm"],
    [62, "x86_64"],
    [183, "aarch64"],
    [243, "riscv"],
  ]);
  let arch = archNames.get(eMachine) ?? `elf-machine-${eMachine}`;
  if (eMachine === 40 || eMachine === 183) arch = eMachine === 183 ? "aarch64" : "arm";
  return {
    format: "elf",
    architecture: arch,
    bits: is64 ? 64 : 32,
    endian,
    stripped,
    executableType: eType,
    flags: eFlags,
    libraries: uniqueSorted(libraries),
    importedSymbols,
    debug: { hasDynamic: dynamicOffset !== null, hasSymtab, sectionCount: sections.length },
  };
}

function uniqueSorted(values) {
  return [...new Set(values)].sort();
}

// ---------------------------------------------------------------------------
// PE/COFF parsing (Windows)

function parsePe(view) {
  if (view.length < 64) throw new AuditInputError("truncated PE/DOS header");
  const dos = view.read(0, 64, "PE DOS header");
  if (dos[0] !== 0x4d || dos[1] !== 0x5a) throw new AuditInputError("not a PE file (missing MZ)");
  const peOffset = readU32(dos, 0x3c, "le");
  if (peOffset + 24 > view.length) throw new AuditInputError("PE header offset is outside the file");
  if (view.read(peOffset, 4, "PE signature").toString("latin1") !== "PE\0\0") {
    throw new AuditInputError("not a PE file (missing PE signature)");
  }
  const coff = view.read(peOffset + 4, 20, "PE COFF header");
  const machine = readU16(coff, 0, "le");
  const numberOfSections = readU16(coff, 2, "le");
  const pointerToSymbolTable = readU32(coff, 8, "le");
  const numberOfSymbols = readU32(coff, 12, "le");
  const sizeOfOptionalHeader = readU16(coff, 16, "le");
  if (sizeOfOptionalHeader < 2) throw new AuditInputError("PE optional header is missing");
  const optOffset = peOffset + 24;
  if (optOffset + sizeOfOptionalHeader > view.length) {
    throw new AuditInputError("PE optional header extends beyond end of file");
  }
  const optional = view.read(optOffset, sizeOfOptionalHeader, "PE optional header");
  const magic = readU16(optional, 0, "le");
  let is64;
  if (magic === 0x10b) is64 = false;
  else if (magic === 0x20b) is64 = true;
  else throw new AuditInputError(`unsupported PE optional header magic 0x${magic.toString(16)}`);
  let dataDirCount;
  let dataDirOffset;
  let imageBase;
  if (is64) {
    if (sizeOfOptionalHeader < 112) throw new AuditInputError("truncated PE32+ optional header");
    imageBase = readU64(optional, 24, "le");
    dataDirCount = readU32(optional, 108, "le");
    dataDirOffset = 112;
  } else {
    if (sizeOfOptionalHeader < 96) throw new AuditInputError("truncated PE32 optional header");
    imageBase = readU32(optional, 28, "le");
    dataDirCount = readU32(optional, 92, "le");
    dataDirOffset = 96;
  }
  if (dataDirOffset + dataDirCount * 8 > sizeOfOptionalHeader) {
    throw new AuditInputError("PE data directory table extends beyond optional header");
  }
  if (dataDirCount > 64) throw new AuditInputError("PE data directory count is unreasonable");
  const dataDirs = [];
  for (let i = 0; i < dataDirCount; i++) {
    dataDirs.push({
      rva: readU32(optional, dataDirOffset + i * 8, "le"),
      size: readU32(optional, dataDirOffset + i * 8 + 4, "le"),
    });
  }
  const dataDirectory = (index) => (index < dataDirs.length ? dataDirs[index] : { rva: 0, size: 19 });

  if (numberOfSections > 4096) throw new AuditInputError("PE section count is unreasonable");
  const sectionTableOffset = optOffset + sizeOfOptionalHeader;
  if (sectionTableOffset + numberOfSections * 40 > view.length) {
    throw new AuditInputError("truncated PE section table");
  }
  const sectionBytes = view.read(sectionTableOffset, numberOfSections * 40, "PE section table");
  const sections = [];
  for (let i = 0; i < numberOfSections; i++) {
    const o = i * 40;
    const name = sectionBytes.subarray(o, o + 8).toString("latin1").replace(/\0.*$/, "");
    const virtualSize = readU32(sectionBytes, o + 8, "le");
    const virtualAddress = readU32(sectionBytes, o + 12, "le");
    const sizeOfRawData = readU32(sectionBytes, o + 16, "le");
    const pointerToRawData = readU32(sectionBytes, o + 20, "le");
    if (sizeOfRawData > 0 && pointerToRawData + sizeOfRawData > view.length) {
      throw new AuditInputError(`PE section ${name || i} extends beyond end of file`);
    }
    sections.push({ name, virtualSize, virtualAddress, sizeOfRawData, pointerToRawData });
  }
  const rvaToOffset = (rva, label) => {
    for (const section of sections) {
      const span = Math.max(section.virtualSize, section.sizeOfRawData);
      if (rva >= section.virtualAddress && rva < section.virtualAddress + span) {
        const delta = rva - section.virtualAddress;
        if (delta >= section.sizeOfRawData) {
          throw new AuditInputError(`${label} RVA 0x${rva.toString(16)} is not backed by file data`);
        }
        const offset = section.pointerToRawData + delta;
        if (offset >= view.length) throw new AuditInputError(`${label} lies beyond end of file`);
        return offset;
      }
    }
    throw new AuditInputError(`cannot map ${label} RVA 0x${rva.toString(16)} to a PE section`);
  };
  const readRvaCString = (rva, label, maxLength = 1024) =>
    view.readCString(rvaToOffset(rva, label), label, maxLength);

  const libraries = [];
  const importedSymbols = [];
  const importDir = dataDirectory(1);
  const ptrSize = is64 ? 8 : 4;
  const readThunk = (offset, label) => {
    // The top bit selects an ordinal. Inspect it before converting to a
    // Number because PE32+ ordinals exceed Number.MAX_SAFE_INTEGER.
    const bytes = view.read(offset, ptrSize, label);
    if (bytes[ptrSize - 1] & 0x80) return null;
    return is64 ? readU64(bytes, 0, "le") : readU32(bytes, 0, "le");
  };
  const parseImportTable = (dir, label) => {
    if (!dir || dir.rva === 0) return;
    const base = rvaToOffset(dir.rva, `${label} directory`);
    for (let index = 0; index < 8192; index++) {
      const offset = base + index * 20;
      if (offset + 20 > view.length) throw new AuditInputError(`truncated PE ${label} descriptor`);
      const descriptor = view.read(offset, 20, `${label} descriptor`);
      const originalFirstThunk = readU32(descriptor, 0, "le");
      const nameRva = readU32(descriptor, 12, "le");
      const firstThunk = readU32(descriptor, 16, "le");
      if (originalFirstThunk === 0 && nameRva === 0 && firstThunk === 0) break;
      if (nameRva === 0) throw new AuditInputError(`PE ${label} descriptor has no DLL name`);
      const dllName = readRvaCString(nameRva, `${label} DLL name`);
      if (!dllName) throw new AuditInputError(`PE ${label} DLL name is empty`);
      libraries.push(dllName);
      const thunkRva = originalFirstThunk || firstThunk;
      if (thunkRva === 0) continue;
      const thunkOffset = rvaToOffset(thunkRva, `${label} thunk table`);
      for (let t = 0; t < 1_000_000; t++) {
        const thunk = readThunk(thunkOffset + t * ptrSize, `${label} thunk`);
        if (thunk === 0) break;
        if (thunk === null) continue;
        if (thunk > 0xffffffff) throw new AuditInputError(`PE ${label} import thunk is out of range`);
        const hintNameRva = thunk;
        const hintNameOffset = rvaToOffset(hintNameRva, `${label} import name`);
        if (hintNameOffset + 2 > view.length) throw new AuditInputError(`PE ${label} import name is truncated`);
        const symbol = view.readCString(hintNameOffset + 2, `${label} import symbol`, 2048);
        if (symbol) importedSymbols.push(symbol);
      }
    }
  };
  parseImportTable(importDir, "PE import");

  // Delay-load imports (data directory 13) use a 32-byte descriptor.
  const delayDir = dataDirectory(13);
  if (delayDir && delayDir.rva !== 0) {
    const base = rvaToOffset(delayDir.rva, "PE delay-import directory");
    const toRva = (value, attributes) => {
      if (attributes & 1) return value;
      if (value < imageBase) throw new AuditInputError("PE delay-import VA is below image base");
      return value - imageBase;
    };
    for (let index = 0; index < 1024; index++) {
      const offset = base + index * 32;
      if (offset + 32 > view.length) throw new AuditInputError("truncated PE delay-import descriptor");
      const descriptor = view.read(offset, 32, "PE delay-import descriptor");
      const attributes = readU32(descriptor, 0, "le");
      const nameValue = readU32(descriptor, 4, "le");
      // Offset 12 holds the address table, which can contain bound VAs.
      // The import name table at offset 16 contains the lookup entries.
      const intValue = readU32(descriptor, 16, "le");
      if (attributes === 0 && nameValue === 0 && intValue === 0) break;
      if (nameValue === 0) continue;
      const nameRva = toRva(nameValue, attributes);
      const dllName = readRvaCString(nameRva, "PE delay-import DLL name");
      if (!dllName) continue;
      libraries.push(dllName);
      if (intValue === 0) continue;
      const intRva = toRva(intValue, attributes);
      const intOffset = rvaToOffset(intRva, "PE delay-import thunk table");
      for (let t = 0; t < 1_000_000; t++) {
        const thunk = readThunk(intOffset + t * ptrSize, "PE delay-import thunk");
        if (thunk === 0) break;
        if (thunk === null) continue;
        if (thunk > 0xffffffff) throw new AuditInputError("PE delay-import thunk is out of range");
        const hintNameOffset = rvaToOffset(toRva(thunk, attributes), "PE delay-import name");
        if (hintNameOffset + 2 > view.length) throw new AuditInputError("PE delay-import name is truncated");
        const symbol = view.readCString(hintNameOffset + 2, "PE delay-import symbol", 2048);
        if (symbol) importedSymbols.push(symbol);
      }
    }
  }

  const archByMachine = new Map([
    [0x14c, "x86"],
    [0x8664, "x86_64"],
    [0xaa64, "aarch64"],
    [0x1c4, "arm"],
  ]);
  return {
    format: "pe",
    architecture: archByMachine.get(machine) ?? `pe-machine-0x${machine.toString(16)}`,
    bits: is64 ? 64 : 32,
    endian: "le",
    stripped: pointerToSymbolTable === 0 || numberOfSymbols === 0,
    libraries: uniqueSorted(libraries),
    importedSymbols,
    debug: { hasCOFFSymbols: pointerToSymbolTable !== 0 && numberOfSymbols > 0 },
  };
}

// ---------------------------------------------------------------------------
// Mach-O parsing (macOS)

const MACHO_MAGIC_RAW = {
  "cefaedfe": { bits: 32, endian: "le" },
  "feedface": { bits: 32, endian: "be" },
  "cffaedfe": { bits: 64, endian: "le" },
  "feedfacf": { bits: 64, endian: "be" },
};
const MACHO_FAT_MAGIC_RAW = {
  cafebabe: { bits: 32, endian: "be" },
  bebafeca: { bits: 32, endian: "le" },
  cafebabf: { bits: 64, endian: "be" },
  bfbafeca: { bits: 64, endian: "le" },
};

function parseMachOSlice(view) {
  if (view.length < 28) throw new AuditInputError("truncated Mach-O header");
  const magicBytes = view.read(0, 4, "Mach-O magic");
  const key = magicBytes.toString("hex");
  const magicInfo = MACHO_MAGIC_RAW[key];
  if (!magicInfo) throw new AuditInputError(`unsupported Mach-O magic ${key}`);
  const { bits, endian } = magicInfo;
  if (bits === 64 && view.length < 32) throw new AuditInputError("truncated 64-bit Mach-O header");
  const headerSize = bits === 64 ? 32 : 28;
  const header = view.read(0, headerSize, "Mach-O header");
  const cpuType = readU32(header, 4, endian);
  const fileType = readU32(header, 12, endian);
  const ncmds = readU32(header, 16, endian);
  const sizeofcmds = readU32(header, 20, endian);
  if (ncmds > 65535) throw new AuditInputError("Mach-O load command count is unreasonable");
  if (headerSize + sizeofcmds > view.length) throw new AuditInputError("truncated Mach-O load commands");
  const commands = view.read(headerSize, sizeofcmds, "Mach-O load commands");
  const libraries = [];
  const importedSymbols = [];
  let symtab = null;
  let hasSymtab = false;
  let cursor = 0;
  for (let i = 0; i < ncmds; i++) {
    if (cursor + 8 > commands.length) throw new AuditInputError("truncated Mach-O load command");
    const cmd = readU32(commands, cursor, endian);
    const cmdsize = readU32(commands, cursor + 4, endian);
    if (cmdsize < 8 || cursor + cmdsize > commands.length) {
      throw new AuditInputError("invalid Mach-O load command size");
    }
    const dylibCommands = new Map([
      [0x0c, "LC_LOAD_DYLIB"],
      [0x80000018, "LC_LOAD_WEAK_DYLIB"],
      [0x8000001f, "LC_REEXPORT_DYLIB"],
      [0x20, "LC_LAZY_LOAD_DYLIB"],
      [0x80000023, "LC_LOAD_UPWARD_DYLIB"],
    ]);
    if (dylibCommands.has(cmd)) {
      if (cmdsize < 24) throw new AuditInputError("truncated Mach-O dylib load command");
      const nameOffset = readU32(commands, cursor + 8, endian);
      if (nameOffset < 24 || nameOffset >= cmdsize) {
        throw new AuditInputError("invalid Mach-O dylib name offset");
      }
      const end = cursor + cmdsize;
      const nul = commands.indexOf(0, cursor + nameOffset);
      if (nul === -1 || nul >= end) {
        throw new AuditInputError("unterminated Mach-O dylib name");
      }
      const name = commands.subarray(cursor + nameOffset, nul).toString("latin1");
      if (name) libraries.push(name);
    } else if (cmd === 0x02) {
      if (cmdsize < 24) throw new AuditInputError("truncated Mach-O LC_SYMTAB");
      const symoff = readU32(commands, cursor + 8, endian);
      const nsyms = readU32(commands, cursor + 12, endian);
      const stroff = readU32(commands, cursor + 16, endian);
      const strsize = readU32(commands, cursor + 20, endian);
      hasSymtab = true;
      symtab = { symoff, nsyms, stroff, strsize };
    }
    cursor += cmdsize;
  }
  if (symtab) {
    const entrySize = bits === 64 ? 16 : 12;
    if (symtab.nsyms > 5_000_000) throw new AuditInputError("Mach-O symbol count is unreasonable");
    if (symtab.stroff + symtab.strsize > view.length) {
      throw new AuditInputError("Mach-O string table extends beyond end of file");
    }
    if (symtab.symoff + symtab.nsyms * entrySize > view.length) {
      throw new AuditInputError("Mach-O symbol table extends beyond end of file");
    }
    if (symtab.strsize > 128 * 1024 * 1024 || symtab.nsyms * entrySize > 128 * 1024 * 1024) {
      throw new AuditInputError("Mach-O symbol tables are too large");
    }
    const strtab = view.read(symtab.stroff, symtab.strsize, "Mach-O string table");
    const table = view.read(symtab.symoff, symtab.nsyms * entrySize, "Mach-O symbol table");
    for (let i = 0; i < symtab.nsyms; i++) {
      const o = i * entrySize;
      const nStrx = readU32(table, o, endian);
      const nType = table[o + 4];
      const nSect = table[o + 5];
      // Undefined external symbols (imports): N_TYPE == N_UNDF, N_EXT set.
      const isUndefined = (nType & 0x0e) === 0 && (nType & 0x01) !== 0 && nSect === 0;
      if (!isUndefined || nStrx === 0 || nStrx >= strtab.length) continue;
      const symbol = cStringFromBuffer(strtab, nStrx, "Mach-O symbol name");
      if (symbol) importedSymbols.push(symbol);
    }
  }
  const archNames = new Map([
    [7, "x86"],
    [0x01000007, "x86_64"],
    [12, "arm"],
    [0x0100000c, "aarch64"],
  ]);
  return {
    format: "macho",
    architecture: archNames.get(cpuType) ?? `macho-cpu-0x${(cpuType >>> 0).toString(16)}`,
    bits,
    endian,
    stripped: !hasSymtab,
    executableType: fileType,
    libraries: uniqueSorted(libraries),
    importedSymbols,
    debug: { hasSymtab },
  };
}

function parseMachO(view) {
  if (view.length < 8) throw new AuditInputError("truncated Mach-O header");
  const magic = view.read(0, 4, "Mach-O magic");
  const key = magic.toString("hex");
  if (MACHO_MAGIC_RAW[key]) return parseMachOSlice(view);
  const fat = MACHO_FAT_MAGIC_RAW[key];
  if (!fat) throw new AuditInputError(`unsupported Mach-O magic ${key}`);
  const header = view.read(0, 8, "fat Mach-O header");
  const nfat = readU32(header, 4, fat.endian);
  if (nfat === 0 || nfat > 64) throw new AuditInputError("fat Mach-O architecture count is unreasonable");
  const entrySize = fat.bits === 64 ? 32 : 20;
  if (8 + nfat * entrySize > view.length) throw new AuditInputError("truncated fat Mach-O architecture table");
  const table = view.read(8, nfat * entrySize, "fat Mach-O architecture table");
  const libraries = [];
  const importedSymbols = [];
  const architectures = [];
  let allStripped = true;
  for (let i = 0; i < nfat; i++) {
    const o = i * entrySize;
    let offset;
    let size;
    if (fat.bits === 64) {
      offset = readU64(table, o + 8, fat.endian);
      size = readU64(table, o + 16, fat.endian);
    } else {
      offset = readU32(table, o + 8, fat.endian);
      size = readU32(table, o + 12, fat.endian);
    }
    if (offset + size > view.length) throw new AuditInputError("fat Mach-O slice extends beyond end of file");
    const slice = parseMachOSlice(view.slice(offset, size, "fat Mach-O slice"));
    architectures.push(slice.architecture);
    libraries.push(...slice.libraries);
    importedSymbols.push(...slice.importedSymbols);
    allStripped = allStripped && slice.stripped;
  }
  return {
    format: "macho",
    architecture: architectures.join(","),
    bits: fat.bits,
    endian: fat.endian,
    stripped: allStripped,
    executableType: 0,
    libraries: uniqueSorted(libraries),
    importedSymbols,
    debug: { fat: true, sliceCount: nfat },
  };
}

// ---------------------------------------------------------------------------
// Binary marker scan + inspection

function sanitizeContext(buffer, matchIndex, matchLength) {
  const start = Math.max(0, matchIndex - 32);
  const end = Math.min(buffer.length, matchIndex + matchLength + 48);
  const raw = buffer.subarray(start, end).toString("latin1");
  return raw.replace(/[^\x20-\x7e]/g, ".").slice(0, 120);
}

function scanBinaryMarkers(view, filePath) {
  const maxFindings = 16;
  const findings = [];
  const seenMarkers = new Set();
  const hash = crypto.createHash("sha256");
  const chunkSize = 4 * 1024 * 1024;
  const overlap = Math.max(...V8_BINARY_MARKERS.map((marker) => marker.length)) - 1;
  let carry = Buffer.alloc(0);
  let position = 0;
  let complete = true;
  while (position < view.length) {
    const length = Math.min(chunkSize, view.length - position);
    const chunk = view.read(position, length, "binary marker scan");
    hash.update(chunk);
    const combined = carry.length > 0 ? Buffer.concat([carry, chunk]) : chunk;
    const combinedStart = position - carry.length;
    const previousBoundary = position; // bytes <= previousBoundary were scanned previously
    const text = combined.toString("latin1");
    V8_MARKER_RE.lastIndex = 0;
    let match;
    while ((match = V8_MARKER_RE.exec(text)) !== null) {
      const globalOffset = combinedStart + match.index;
      const endOffset = globalOffset + match[0].length;
      // Skip matches wholly inside the already-scanned overlap; accept matches
      // that cross the chunk boundary (they could not have matched earlier).
      if (endOffset <= previousBoundary) continue;
      if (seenMarkers.has(match[0])) continue;
      seenMarkers.add(match[0]);
      findings.push({
        source: "binary-marker",
        marker: match[0],
        offset: globalOffset,
        context: sanitizeContext(combined, match.index, match[0].length),
      });
      if (findings.length >= maxFindings) break;
    }
    if (findings.length > 0) {
      // One strong marker is enough to fail; retain the matches found in this
      // chunk and stop scanning to keep auditing large debug binaries quick.
      complete = false;
      break;
    }
    carry = combined.subarray(Math.max(0, combined.length - overlap));
    position += length;
  }
  return {
    scanComplete: complete,
    bytesScanned: complete ? view.length : position + Math.min(chunkSize, view.length - position),
    sha256: complete ? hash.digest("hex") : null,
    findings,
  };
}

export function inspectBinaryFile(filePath, options = {}) {
  const { fd, size } = openExisting(filePath, "binary artifact");
  try {
    if (size < 4) throw new AuditInputError(`binary artifact is too small to identify: ${filePath}`);
    const view = new FileView(fd, 0, size, size);
    const magic = view.read(0, Math.min(64, size), "binary magic");
    let parsed;
    if (magic.length >= 4 && magic[0] === 0x7f && magic[1] === 0x45 && magic[2] === 0x4c && magic[3] === 0x46) {
      parsed = parseElf(view);
    } else if (magic.length >= 2 && magic[0] === 0x4d && magic[1] === 0x5a) {
      parsed = parsePe(view);
    } else if (magic.length >= 4) {
      const key = magic.subarray(0, 4).toString("hex");
      if (MACHO_MAGIC_RAW[key] || MACHO_FAT_MAGIC_RAW[key]) parsed = parseMachO(view);
      else {
        throw new AuditInputError(
          `unrecognised binary format for ${filePath} (expected ELF, PE or Mach-O)`,
          "unrecognized-binary",
        );
      }
    } else {
      throw new AuditInputError(`unrecognised binary format for ${filePath}`, "unrecognized-binary");
    }
    const markerScan = options.scanMarkers === false
      ? { scanComplete: true, bytesScanned: 0, sha256: null, findings: [] }
      : scanBinaryMarkers(view, filePath);

    const v8Libraries = [];
    const v8Symbols = [];
    for (const library of parsed.libraries) {
      const reason = v8LibraryName(library);
      if (reason) v8Libraries.push({ name: library, reason });
    }
    let symbolsScanned = 0;
    for (const symbol of parsed.importedSymbols) {
      symbolsScanned++;
      const reason = v8SymbolName(symbol);
      if (reason) {
        if (v8Symbols.length < 64) v8Symbols.push({ name: symbol, reason });
        else v8Symbols.length = 64;
      }
    }
    const v8Findings = [
      ...markerScan.findings,
      ...v8Libraries.map((entry) => ({ source: "import-library", ...entry })),
      ...v8Symbols.map((entry) => ({ source: "import-symbol", ...entry })),
    ];
    return {
      path: path.resolve(filePath),
      canonicalPath: canonicalPath(filePath),
      format: parsed.format,
      architecture: parsed.architecture,
      bits: parsed.bits,
      endian: parsed.endian,
      stripped: parsed.stripped,
      sizeBytes: size,
      sha256: markerScan.sha256,
      imports: {
        libraries: parsed.libraries,
        symbolsScanned,
        v8Libraries: v8Libraries.slice(0, 64),
        v8Symbols: v8Symbols.slice(0, 64),
      },
      markerScan: {
        complete: markerScan.scanComplete,
        bytesScanned: markerScan.bytesScanned,
        findings: markerScan.findings.slice(0, 16),
      },
      v8Detected: v8Findings.length > 0,
      v8Findings: v8Findings.slice(0, 96),
      parseDebug: parsed.debug ?? null,
    };
  } finally {
    fs.closeSync(fd);
  }
}

// ---------------------------------------------------------------------------
// Cargo metadata (actual resolved Rust graph)

function normalizeFeatureList(value) {
  if (value === undefined || value === null) return [];
  const input = Array.isArray(value) ? value : [value];
  const out = [];
  for (const item of input) {
    if (typeof item !== "string") throw new AuditInputError("feature name must be a string");
    for (const part of item.split(",")) {
      const trimmed = part.trim();
      if (!trimmed) continue;
      if (!/^[A-Za-z0-9_.+-]+$/.test(trimmed)) {
        throw new AuditInputError(`invalid feature name ${JSON.stringify(trimmed)}`);
      }
      if (!out.includes(trimmed)) out.push(trimmed);
    }
  }
  return out.sort();
}

// Production feature closure for the audited package. Cargo metadata already
// resolves features for the selected build, but a passing audit must establish
// that the metadata matches the claimed production profile (for example
// --no-default-features for the window-only compact image) and that the
// resolved optional-dependency edges agree with the active feature closure.
export function computeFeatureClosure(rootPackage, rootNode, packagesById, packageName, options = {}) {
  const featureDefinitions = rootPackage.features && typeof rootPackage.features === "object" && !Array.isArray(rootPackage.features)
    ? rootPackage.features
    : {};
  for (const [name, values] of Object.entries(featureDefinitions)) {
    if (!Array.isArray(values) || values.some((entry) => typeof entry !== "string")) {
      throw new AuditInputError(`cargo metadata feature ${name} of ${packageName} is malformed`);
    }
  }
  if (rootNode.features !== undefined && !Array.isArray(rootNode.features)) {
    throw new AuditInputError(`cargo metadata resolve node for ${packageName} has malformed features`);
  }
  const activeFeatures = [...new Set(Array.isArray(rootNode.features) ? rootNode.features : [])];
  const activeSet = new Set(activeFeatures);
  const declaredFeatures = Object.keys(featureDefinitions).sort();
  const requestedFeatures = normalizeFeatureList(options.features);
  const forbiddenFeatures = normalizeFeatureList(options.forbidFeatures ?? options.forbiddenFeatures);
  const noDefaultFeatures = options.noDefaultFeatures === true || options.no_default_features === true;

  const directDependencies = Array.isArray(rootPackage.dependencies) ? rootPackage.dependencies : [];
  const optionalDependencies = [];
  const depKeyToOptionalId = new Map();
  for (const dep of directDependencies) {
    if (!dep || typeof dep.name !== "string") continue;
    if (dep.optional !== true) continue;
    const id = typeof dep.rename === "string" && dep.rename ? dep.rename : dep.name;
    const variants = new Set([
      id,
      id.replace(/-/g, "_"),
      dep.name,
      dep.name.replace(/-/g, "_"),
    ]);
    const entry = {
      id,
      name: dep.name,
      target: typeof dep.target === "string" ? dep.target : null,
      present: false,
      activated: false,
      variants,
    };
    optionalDependencies.push(entry);
    for (const variant of variants) {
      depKeyToOptionalId.set(variant, id);
      depKeyToOptionalId.set(variant.replace(/-/g, "_"), id);
    }
  }

  const closureFor = (startFeatures) => {
    const features = new Set();
    const deps = new Set();
    const queue = [];
    const addFeature = (feature) => {
      if (!features.has(feature)) {
        features.add(feature);
        queue.push(feature);
      }
    };
    const markDep = (name) => {
      const normalized = name.replace(/-/g, "_");
      const id = depKeyToOptionalId.get(name) ?? depKeyToOptionalId.get(normalized);
      if (id) deps.add(id);
    };
    for (const feature of startFeatures) {
      addFeature(feature);
      if (!Object.hasOwn(featureDefinitions, feature)) markDep(feature);
    }
    while (queue.length > 0) {
      const feature = queue.shift();
      const values = featureDefinitions[feature];
      if (!Array.isArray(values)) continue;
      for (const entry of values) {
        if (entry.startsWith("dep:")) {
          markDep(entry.slice(4));
          continue;
        }
        const slash = entry.indexOf("/");
        if (slash > 0) {
          markDep(entry.slice(0, slash).replace(/\?$/, ""));
          continue;
        }
        if (Object.hasOwn(featureDefinitions, entry)) addFeature(entry);
        else markDep(entry);
      }
    }
    return { features, deps };
  };

  const activeClosure = closureFor(activeFeatures);
  for (const edge of Array.isArray(rootNode.deps) ? rootNode.deps : []) {
    if (!edge || typeof edge.pkg !== "string") continue;
    const targetPackage = packagesById.get(edge.pkg);
    const edgeNames = new Set();
    for (const value of [edge.name, targetPackage?.name]) {
      if (typeof value !== "string" || !value) continue;
      edgeNames.add(value);
      edgeNames.add(value.replace(/-/g, "_"));
    }
    for (const optional of optionalDependencies) {
      for (const variant of optional.variants) {
        if (edgeNames.has(variant) || edgeNames.has(variant.replace(/-/g, "_"))) {
          optional.present = true;
          break;
        }
      }
    }
  }
  for (const optional of optionalDependencies) {
    optional.activated = activeClosure.deps.has(optional.id);
  }

  const violations = [];
  const addViolation = (code, message, details = {}) => {
    violations.push({ code, message, ...(Object.keys(details).length ? { details } : {}) });
  };
  const defaultDefined = Object.hasOwn(featureDefinitions, "default") ? featureDefinitions.default : null;
  const defaultActive = activeSet.has("default");

  for (const feature of activeFeatures) {
    if (feature === "default") continue;
    if (!Object.hasOwn(featureDefinitions, feature) && !depKeyToOptionalId.has(feature) && !depKeyToOptionalId.has(feature.replace(/-/g, "_"))) {
      addViolation("unknown-active-feature", `active feature '${feature}' is not declared by ${packageName}`);
    }
  }
  if (noDefaultFeatures) {
    if (defaultActive) {
      addViolation("default-feature-active", `default feature is active despite --no-default-features for ${packageName}`);
    }
    const expected = closureFor(requestedFeatures).features;
    for (const feature of activeFeatures) {
      if (feature === "default") continue;
      if (!expected.has(feature)) {
        addViolation("unexpected-active-feature", `feature '${feature}' is active but not in the --no-default-features closure (${[...expected].sort().join(",") || "empty"})`);
      }
    }
    for (const feature of expected) {
      if (feature === "default") continue;
      if (!activeSet.has(feature)) {
        addViolation("requested-feature-inactive", `requested feature '${feature}' is not active in cargo metadata`);
      }
    }
    for (const feature of requestedFeatures) {
      if (!Object.hasOwn(featureDefinitions, feature) && !depKeyToOptionalId.has(feature) && !depKeyToOptionalId.has(feature.replace(/-/g, "_"))) {
        addViolation("unknown-feature", `requested feature '${feature}' is not declared by ${packageName}`);
      }
    }
  } else {
    for (const feature of requestedFeatures) {
      if (!Object.hasOwn(featureDefinitions, feature) && !depKeyToOptionalId.has(feature) && !depKeyToOptionalId.has(feature.replace(/-/g, "_"))) {
        addViolation("unknown-feature", `requested feature '${feature}' is not declared by ${packageName}`);
      } else if (!activeSet.has(feature) && !activeClosure.features.has(feature)) {
        addViolation("requested-feature-inactive", `requested feature '${feature}' is not active in cargo metadata`);
      }
    }
  }
  for (const feature of forbiddenFeatures) {
    if (activeSet.has(feature) || activeClosure.features.has(feature)) {
      addViolation("forbidden-feature-active", `forbidden feature '${feature}' is active for ${packageName}`);
    }
  }
  for (const optional of optionalDependencies) {
    if (optional.present && !optional.activated) {
      addViolation(
        "optional-dependency-without-feature",
        `optional dependency ${optional.id} is present in the resolve graph but is not enabled by the active feature closure`,
        { dependency: optional.id },
      );
    }
    if (!optional.present && optional.activated) {
      addViolation(
        "optional-dependency-missing",
        `optional dependency ${optional.id} is enabled by the active feature closure but is absent from the resolve graph`,
        { dependency: optional.id },
      );
    }
  }

  return {
    requested: {
      noDefaultFeatures,
      features: requestedFeatures,
      forbiddenFeatures,
    },
    declaredFeatures,
    activeFeatures: [...activeFeatures].sort(),
    defaultActive,
    defaultDefined,
    expectedActiveFeatures: noDefaultFeatures ? [...closureFor(requestedFeatures).features].filter((item) => item !== "default").sort() : null,
    activatedOptionalDependencies: [...activeClosure.deps].sort(),
    optionalDependencies: optionalDependencies
      .map((optional) => ({ name: optional.id, target: optional.target, present: optional.present, activated: optional.activated }))
      .sort((a, b) => a.name.localeCompare(b.name)),
    verified: violations.length === 0,
    violations,
  };
}

export function parseCargoMetadata(metadataPath, packageName, options = {}) {
  const text = readFileText(metadataPath, "cargo metadata");
  let data;
  try {
    data = JSON.parse(text);
  } catch (error) {
    throw new AuditInputError(`cargo metadata is not valid JSON: ${error.message}`);
  }
  if (!data || typeof data !== "object" || !Array.isArray(data.packages) || !data.resolve || !Array.isArray(data.resolve.nodes)) {
    throw new AuditInputError("cargo metadata lacks packages or resolve.nodes (run cargo metadata --format-version 1)");
  }
  const packagesById = new Map();
  for (const pkg of data.packages) {
    if (!pkg || typeof pkg.id !== "string" || typeof pkg.name !== "string") {
      throw new AuditInputError("cargo metadata contains a malformed package entry");
    }
    packagesById.set(pkg.id, pkg);
  }
  const nodesById = new Map();
  for (const node of data.resolve.nodes) {
    if (!node || typeof node.id !== "string" || !packagesById.has(node.id)) {
      throw new AuditInputError("cargo metadata resolve node does not match a package");
    }
    nodesById.set(node.id, node);
  }
  if (typeof packageName !== "string" || !packageName) {
    throw new AuditInputError("package name is required");
  }
  const workspaceMembers = new Set(Array.isArray(data.workspace_members) ? data.workspace_members : []);
  const matches = data.packages.filter((pkg) => pkg.name === packageName);
  let rootPackage;
  if (matches.length === 1) {
    rootPackage = matches[0];
  } else if (matches.length > 1) {
    const workspaceMatches = matches.filter((pkg) => workspaceMembers.has(pkg.id));
    if (workspaceMatches.length !== 1) {
      throw new AuditInputError(`package ${packageName} is ambiguous in cargo metadata`);
    }
    rootPackage = workspaceMatches[0];
  } else {
    throw new AuditInputError(`package ${packageName} is not present in cargo metadata`, "missing-package");
  }
  if (!nodesById.has(rootPackage.id)) {
    throw new AuditInputError(`cargo metadata has no resolved node for ${rootPackage.name}`);
  }
  const rootNode = nodesById.get(rootPackage.id);
  const featureClosure = computeFeatureClosure(rootPackage, rootNode, packagesById, packageName, options);
  const parent = new Map();
  const reachable = new Set([rootPackage.id]);
  const queue = [rootPackage.id];
  let edgesScanned = 0;
  while (queue.length > 0) {
    const id = queue.shift();
    const node = nodesById.get(id);
    const deps = Array.isArray(node.deps) ? node.deps : [];
    for (const edge of deps) {
      edgesScanned++;
      if (!edge || typeof edge.pkg !== "string") {
        throw new AuditInputError("cargo metadata resolve edge is malformed");
      }
      const kinds = Array.isArray(edge.dep_kinds) && edge.dep_kinds.length > 0
        ? edge.dep_kinds
        : [{ kind: null, target: null }];
      const production = kinds.some((kind) => !kind || kind.kind !== "dev");
      if (!production) continue;
      if (!packagesById.has(edge.pkg) || !nodesById.has(edge.pkg)) {
        throw new AuditInputError("cargo metadata resolve edge references an unknown package or node");
      }
      if (!reachable.has(edge.pkg)) {
        reachable.add(edge.pkg);
        parent.set(edge.pkg, id);
        queue.push(edge.pkg);
      }
    }
  }
  const chainFor = (id) => {
    const names = [];
    let current = id;
    const seen = new Set();
    while (current !== undefined && !seen.has(current)) {
      seen.add(current);
      const pkg = packagesById.get(current);
      names.push(pkg ? `${pkg.name}@${pkg.version ?? "?"}` : current);
      if (current === rootPackage.id) break;
      current = parent.get(current);
    }
    return names.reverse();
  };
  const reachablePackages = [...reachable]
    .map((id) => packagesById.get(id))
    .map((pkg) => ({
      id: pkg.id,
      name: pkg.name,
      version: typeof pkg.version === "string" ? pkg.version : null,
      path: pkg.manifest_path ? path.dirname(pkg.manifest_path) : null,
    }))
    .sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
  const v8Crates = [];
  const v8Sources = [];
  for (const pkg of reachablePackages) {
    const crateReason = isV8CrateName(pkg.name);
    if (crateReason) {
      v8Crates.push({
        name: pkg.name,
        version: pkg.version,
        id: pkg.id,
        reason: crateReason,
        chain: chainFor(pkg.id),
      });
    }
    if (pkg.path) {
      const segments = pkg.path.split(path.sep);
      if (segments.some((segment) => segment.toLowerCase() === "rusty_v8")) {
        v8Sources.push({ name: pkg.name, path: pkg.path });
      }
    }
  }
  return {
    package: packageName,
    root: {
      name: rootPackage.name,
      version: typeof rootPackage.version === "string" ? rootPackage.version : null,
      id: rootPackage.id,
    },
    reachableCount: reachablePackages.length,
    edgesScanned,
    packages: reachablePackages.map((pkg) => `${pkg.name}@${pkg.version ?? "?"}`),
    v8Crates,
    v8Detected: v8Crates.length > 0 || v8Sources.length > 0,
    v8Sources,
    featureClosure,
  };
}

// ---------------------------------------------------------------------------
// Linker maps (lld/GNU ld text maps, MSVC map, Apple ld text map)

export function parseLinkMap(mapPath) {
  let fd;
  try {
    fd = fs.openSync(mapPath, "r");
  } catch (error) {
    if (error?.code === "ENOENT") {
      throw new AuditInputError(`missing link map: ${mapPath}`, "missing-file");
    }
    throw new AuditInputError(`cannot open link map ${mapPath}: ${error.message}`, "unreadable-evidence");
  }
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile()) throw new AuditInputError(`link map is not a regular file: ${mapPath}`);
    const decoder = new StringDecoder("utf8");
    const buffer = Buffer.allocUnsafe(1024 * 1024);
    let carry = "";
    let lineNumber = 0;
    let format = null;
    let entries = 0;
    let mappedInputs = 0;
    let headerSeen = false;
    const findings = [];
    const maxFindings = 64;
    let stopped = false;
    let totalBytes = 0;

    const processLine = (rawLine) => {
      const line = rawLine.replace(/\r$/, "");
      lineNumber++;
      if (!format) {
        if (/^\s*VMA\s+LMA\s+Size\s+Align\s+Out\s+In\s+Symbol\s*$/i.test(line)) {
          format = "lld";
        } else if (/^\s*Address\s+Publics by Value\b/i.test(line) || /Rva\+Base\s+Lib:Object/i.test(line) || /^\s*Static symbols\b/i.test(line)) {
          format = "msvc";
        } else if (/Linker script and memory map/i.test(line) || /Archive member included/i.test(line) || /Allocating common symbols/i.test(line)) {
          format = "gnu";
        } else if (/^\s*#\s*(?:Path|Arch):/i.test(line)) {
          format = "apple";
        }
      }
      if (/^\s*VMA\s+LMA\s+Size\s+Align\s+Out\s+In\s+Symbol\s*$/i.test(line)) headerSeen = true;
      if (line.trim() !== "") {
        const hexCols = /^\s*[0-9a-fA-F]+\s+[0-9a-fA-F]+\s+[0-9a-fA-F]+\s+\d+\s+/.test(line);
        const gnuAddress = /^\s*(?:0x)?[0-9a-fA-F]+\s+/.test(line) && /0x[0-9a-fA-F]+/.test(line);
        const msvcLine = /^\s*[0-9a-fA-F]{4}:[0-9a-fA-F]{8}\s+[0-9a-fA-F]{8,16}\s+/.test(line);
        const appleInput = /^\s*0x[0-9a-fA-F]+\s+0x[0-9a-fA-F]+\s+\S+/.test(line);
        if (hexCols || gnuAddress || msvcLine || appleInput) entries++;
        if (
          /\.(?:o|obj|rlib|lib|a|so|dylib|dll)(?:\b|\(|:)/i.test(line) &&
          /(?:^|\s)[^\s]*(?:\.(?:o|obj|rlib|lib|a|so|dylib|dll)(?:\(|:|$))/i.test(line)
        ) {
          mappedInputs++;
        }
        const artifact = v8MapArtifactPattern(line);
        if (artifact) {
          findings.push({ kind: "map-input", line: lineNumber, match: artifact.slice(0, 200), lineText: line.trim().slice(0, 240) });
        } else {
          const symbol = v8MapSymbolPattern(line);
          if (symbol) {
            findings.push({ kind: "map-symbol", line: lineNumber, match: symbol.slice(0, 200), lineText: line.trim().slice(0, 240) });
          }
        }
        if (findings.length >= maxFindings) return false;
      }
      return true;
    };

    outer: while (true) {
      const n = fs.readSync(fd, buffer, 0, buffer.length, null);
      if (n === 0) break;
      totalBytes += n;
      const text = carry + decoder.write(buffer.subarray(0, n));
      let start = 0;
      while (true) {
        const newline = text.indexOf("\n", start);
        if (newline === -1) break;
        const line = text.slice(start, newline);
        if (processLine(line) === false) {
          stopped = true;
          break outer;
        }
        start = newline + 1;
      }
      carry = text.slice(start);
      if (carry.length > 32 * 1024 * 1024) {
        throw new AuditInputError("link map contains an unreasonably long line");
      }
    }
    if (!stopped) {
      const tail = carry + decoder.end();
      if (tail.length > 0) processLine(tail);
    }
    if (!format) {
      throw new AuditInputError(
        `unrecognised link map format in ${mapPath} (expected lld/GNU ld/MSVC/Apple text map)`,
        "unrecognized-link-map",
      );
    }
    if (entries === 0 && mappedInputs === 0) {
      throw new AuditInputError(`link map contains no mapped sections or inputs: ${mapPath}`);
    }
    if (format === "lld" && !headerSeen) {
      throw new AuditInputError(`lld link map is missing its VMA/LMA header: ${mapPath}`);
    }
    return {
      format,
      bytesScanned: totalBytes,
      lines: lineNumber,
      entries,
      mappedInputs,
      scanComplete: !stopped,
      findings: findings.slice(0, maxFindings),
      v8Detected: findings.length > 0,
    };
  } finally {
    fs.closeSync(fd);
  }
}

// ---------------------------------------------------------------------------
// Normalized runtime load trace (cross-platform JSON)

export const TRACE_SCHEMA = "oxreact-audit-trace/1";
export const TRACE_RAW_FORMATS = Object.freeze({
  linux: "strace",
  macos: "dyld-log",
  windows: "windows-capture",
});
export const TRACE_COLLECTORS = Object.freeze({
  linux: Object.freeze({
    name: "loads-linux",
    mechanism: "strace",
    helperAccounting: "strace-follow-forks",
  }),
  macos: Object.freeze({
    name: "loads-macos",
    mechanism: "dyld-print-libraries+ps-process-poll",
    helperAccounting: "process-tree-poll",
  }),
  windows: Object.freeze({
    name: "loads-windows",
    mechanism: "powershell-cim-module-poll",
    helperAccounting: "process-tree-poll",
  }),
});
export const TRACE_PLATFORMS = Object.freeze(Object.keys(TRACE_COLLECTORS));
export const TRACE_HOST_ARCHES = Object.freeze([
  "x86_64", "aarch64", "x86", "arm", "riscv64", "powerpc64", "s390x", "loongarch64",
]);
const SHA256_DIGEST_RE = /^[0-9a-f]{64}$/;

function requireDigest(value, label) {
  if (typeof value !== "string" || !SHA256_DIGEST_RE.test(value.toLowerCase())) {
    throw new AuditInputError(
      `runtime load trace lacks a verifiable SHA-256 digest for ${label}`,
      "unverifiable-trace",
    );
  }
  return value.toLowerCase();
}

export function parseRuntimeTrace(tracePath) {
  const text = readFileText(tracePath, "runtime load trace");
  let data;
  try {
    data = JSON.parse(text);
  } catch (error) {
    throw new AuditInputError(`runtime load trace is not valid JSON: ${error.message}`);
  }
  if (!data || typeof data !== "object" || Array.isArray(data)) {
    throw new AuditInputError("runtime load trace must be a JSON object");
  }
  if (data.schema !== TRACE_SCHEMA) {
    throw new AuditInputError(
      `runtime load trace schema must be ${TRACE_SCHEMA} (got ${String(data.schema)})`,
      "invalid-trace-schema",
    );
  }
  if (data.complete !== true) {
    throw new AuditInputError(
      "runtime load trace does not assert complete process/helper capture (complete must be true)",
      "incomplete-trace",
    );
  }
  if (typeof data.platform !== "string" || !data.platform) {
    throw new AuditInputError("runtime load trace lacks a platform", "incomplete-trace");
  }
  const expectedCollector = TRACE_COLLECTORS[data.platform];
  if (!expectedCollector) {
    throw new AuditInputError(
      `runtime load trace has unknown platform ${JSON.stringify(data.platform)} (expected ${TRACE_PLATFORMS.join(", ")})`,
      "unverifiable-trace",
    );
  }
  if (data.target !== undefined && data.target !== null && (typeof data.target !== "string" || !data.target.trim())) {
    throw new AuditInputError("runtime load trace target must be null or a non-empty string", "unverifiable-trace");
  }
  const collector = data.collector;
  if (!collector || typeof collector !== "object" || Array.isArray(collector)) {
    throw new AuditInputError(
      "runtime load trace lacks collector provenance (collector object from a supported loads-* collector)",
      "unverifiable-trace",
    );
  }
  const requireCollectorField = (condition, message) => {
    if (!condition) throw new AuditInputError(`runtime load trace collector provenance is invalid: ${message}`, "unverifiable-trace");
  };
  requireCollectorField(collector.name === expectedCollector.name, `name must be ${expectedCollector.name} for ${data.platform}`);
  requireCollectorField(collector.mechanism === expectedCollector.mechanism, `mechanism must be ${expectedCollector.mechanism} for ${data.platform}`);
  requireCollectorField(collector.helperAccounting === expectedCollector.helperAccounting, `helperAccounting must be ${expectedCollector.helperAccounting} for ${data.platform}`);
  requireCollectorField(
    collector.version === "1" || collector.version === "2",
    "version must be a supported collector version (1 or 2)",
  );
  requireCollectorField(collector.hostPlatform === data.platform, `hostPlatform must match trace platform ${data.platform}`);
  requireCollectorField(TRACE_HOST_ARCHES.includes(collector.hostArch), `hostArch must be one of ${TRACE_HOST_ARCHES.join(", ")}`);
  requireCollectorField(typeof collector.capturedAt === "string" && !Number.isNaN(Date.parse(collector.capturedAt)), "capturedAt must be an ISO timestamp");
  requireCollectorField(
    Array.isArray(collector.command) && Boolean(collector.command[0]) &&
      collector.command.every((item) => typeof item === "string" && !item.includes("\0")),
    "command must start with an executable and contain only NUL-free strings",
  );
  requireCollectorField(Number.isSafeInteger(collector.exitCode), "exitCode must be an integer");
  requireCollectorField(collector.timedOut === false, "timedOut must be false (a timed-out capture is not a complete trace)");
  if (collector.version === "2") {
    const raw = collector.rawCapture;
    requireCollectorField(raw && typeof raw === "object" && !Array.isArray(raw), "version 2 requires a rawCapture binding");
    requireCollectorField(
      raw.format === TRACE_RAW_FORMATS[data.platform],
      `rawCapture.format must be ${TRACE_RAW_FORMATS[data.platform]} for ${data.platform}`,
    );
    requireCollectorField(
      typeof raw.file === "string" && raw.file.length > 0 && raw.file !== "." && raw.file !== ".." &&
        !/[\\/\0]/.test(raw.file),
      "rawCapture.file must be a plain file name in the trace directory",
    );
    requireCollectorField(
      typeof raw.sha256 === "string" && /^[0-9a-f]{64}$/i.test(raw.sha256),
      "rawCapture.sha256 must be a SHA-256 digest",
    );
    requireCollectorField(Number.isSafeInteger(raw.bytes) && raw.bytes > 0, "rawCapture.bytes must be a positive integer");
    const accounting = collector.accounting;
    requireCollectorField(
      accounting && typeof accounting === "object" && !Array.isArray(accounting),
      "version 2 requires an accounting summary",
    );
    for (const key of ["processes", "helpers", "modules"]) {
      requireCollectorField(
        Number.isSafeInteger(accounting[key]) && accounting[key] >= 0,
        `accounting.${key} must be a non-negative integer`,
      );
    }
    for (const [key, value] of Object.entries(accounting)) {
      requireCollectorField(
        value === null || ["string", "number", "boolean"].includes(typeof value),
        `accounting.${key} must be a scalar`,
      );
    }
    if (data.platform === "linux") {
      requireCollectorField(Number.isSafeInteger(accounting.syscalls) && accounting.syscalls > 0, "linux accounting.syscalls must be positive");
      requireCollectorField(Number.isSafeInteger(accounting.threads) && accounting.threads >= 0, "linux accounting.threads must be non-negative");
      requireCollectorField(accounting.straceFollowForks === true, "linux accounting.straceFollowForks must be true");
    } else if (data.platform === "macos") {
      requireCollectorField(Number.isFinite(accounting.pollIntervalMs) && accounting.pollIntervalMs > 0, "macos accounting.pollIntervalMs must be positive");
      requireCollectorField(Number.isSafeInteger(accounting.snapshots) && accounting.snapshots > 0, "macos accounting.snapshots must be positive");
    } else if (data.platform === "windows") {
      requireCollectorField(Number.isFinite(accounting.pollIntervalMs) && accounting.pollIntervalMs > 0, "windows accounting.pollIntervalMs must be positive");
      requireCollectorField(accounting.moduleListsComplete === true, "windows accounting.moduleListsComplete must be true");
    }
  }
  if (!Number.isSafeInteger(data.rootPid) || data.rootPid <= 0) {
    throw new AuditInputError("runtime load trace lacks a valid rootPid", "incomplete-trace");
  }
  if (!Array.isArray(data.processes) || data.processes.length === 0) {
    throw new AuditInputError("runtime load trace contains no processes", "incomplete-trace");
  }
  const traceDir = path.dirname(path.resolve(tracePath));
  const resolveTracePath = (value) => (path.isAbsolute(value) ? value : path.resolve(traceDir, value));
  const processes = [];
  const seenPids = new Set();
  const allowedKinds = new Set(["library", "executable", "module", "data"]);
  if (data.platform === "macos") allowedKinds.add("dyld-cache");
  for (const [index, proc] of data.processes.entries()) {
    if (!proc || typeof proc !== "object" || Array.isArray(proc)) {
      throw new AuditInputError(`runtime load trace process #${index} is malformed`);
    }
    if (!Number.isSafeInteger(proc.pid) || proc.pid <= 0) {
      throw new AuditInputError(`runtime load trace process #${index} has an invalid pid`);
    }
    if (seenPids.has(proc.pid)) {
      throw new AuditInputError(`runtime load trace contains duplicate pid ${proc.pid}`);
    }
    seenPids.add(proc.pid);
    if (!Number.isSafeInteger(proc.ppid) || proc.ppid < 0) {
      throw new AuditInputError(`runtime load trace process ${proc.pid} has an invalid ppid`);
    }
    if (proc.pid !== data.rootPid && proc.ppid === proc.pid) {
      throw new AuditInputError(`runtime load trace process ${proc.pid} is its own parent`, "incomplete-trace");
    }
    if (typeof proc.exe !== "string" || !proc.exe.trim()) {
      throw new AuditInputError(`runtime load trace process ${proc.pid} lacks exe`, "incomplete-trace");
    }
    if (proc.state !== "exited") {
      throw new AuditInputError(
        `runtime load trace process ${proc.pid} is not in a final exited state (state=${String(proc.state)}); the capture is unverifiable`,
        "unverifiable-trace",
      );
    }
    if (!Object.hasOwn(proc, "exitCode") || (proc.exitCode !== null && !Number.isSafeInteger(proc.exitCode))) {
      throw new AuditInputError(`runtime load trace process ${proc.pid} lacks a valid exitCode field`, "unverifiable-trace");
    }
    const sha256 = requireDigest(proc.sha256, `process ${proc.pid} executable ${proc.exe}`);
    if (proc.loadedComplete !== true) {
      throw new AuditInputError(
        `runtime load trace process ${proc.pid} does not assert complete loaded-module capture (loadedComplete must be true)`,
        "incomplete-trace",
      );
    }
    if (!Array.isArray(proc.loaded)) {
      throw new AuditInputError(`runtime load trace process ${proc.pid} lacks a loaded array`, "incomplete-trace");
    }
    const loaded = [];
    const loadedPaths = new Set();
    for (const [loadedIndex, entry] of proc.loaded.entries()) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        throw new AuditInputError(`runtime load trace process ${proc.pid} loaded entry #${loadedIndex} is malformed`);
      }
      if (typeof entry.path !== "string" || !entry.path.trim()) {
        throw new AuditInputError(`runtime load trace process ${proc.pid} loaded entry #${loadedIndex} lacks a path`, "incomplete-trace");
      }
      const kind = entry.kind === undefined ? "library" : entry.kind;
      if (typeof kind !== "string" || !allowedKinds.has(kind)) {
        throw new AuditInputError(
          `runtime load trace process ${proc.pid} loaded entry ${entry.path} has unsupported kind ${String(kind)}`,
        );
      }
      const resolvedPath = resolveTracePath(entry.path);
      if (loadedPaths.has(resolvedPath)) {
        throw new AuditInputError(
          `runtime load trace process ${proc.pid} lists loaded path more than once: ${entry.path}`,
          "unverifiable-trace",
        );
      }
      loadedPaths.add(resolvedPath);
      let entryDigest = null;
      if (kind === "data") {
        if (entry.sha256 !== undefined && entry.sha256 !== null) {
          entryDigest = requireDigest(entry.sha256, `data ${entry.path}`);
        }
      } else {
        entryDigest = requireDigest(entry.sha256, `loaded module ${entry.path}`);
      }
      if (kind === "dyld-cache") {
        if (typeof entry.uuid !== "string" || !/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(entry.uuid)) {
          throw new AuditInputError(`runtime load trace process ${proc.pid} dyld-cache entry ${entry.path} lacks a valid UUID`, "unverifiable-trace");
        }
      }
      loaded.push({
        path: entry.path,
        resolvedPath,
        kind,
        sha256: entryDigest,
        ...(kind === "dyld-cache" ? { uuid: entry.uuid } : {}),
      });
    }
    if (proc.argv !== undefined && (!Array.isArray(proc.argv) || proc.argv.some((item) => typeof item !== "string"))) {
      throw new AuditInputError(`runtime load trace process ${proc.pid} has malformed argv`, "unverifiable-trace");
    }
    const argv = Array.isArray(proc.argv) ? [...proc.argv] : [];
    processes.push({
      pid: proc.pid,
      ppid: proc.ppid,
      exe: proc.exe,
      resolvedExe: resolveTracePath(proc.exe),
      state: proc.state,
      role: proc.pid !== data.rootPid ? "helper" : "main",
      loadedComplete: true,
      loaded,
      argv,
      exitCode: proc.exitCode,
      sha256,
    });
  }
  if (!seenPids.has(data.rootPid)) {
    throw new AuditInputError(`runtime load trace rootPid ${data.rootPid} is not in processes`, "incomplete-trace");
  }
  const byPid = new Map(processes.map((proc) => [proc.pid, proc]));
  const rootProcess = byPid.get(data.rootPid);
  if (!Number.isSafeInteger(rootProcess.exitCode)) {
    throw new AuditInputError("runtime load trace root process lacks an integer exitCode", "unverifiable-trace");
  }
  for (const proc of processes) {
    if (proc.pid === data.rootPid) continue;
    if (!seenPids.has(proc.ppid)) {
      throw new AuditInputError(
        `runtime load trace process ${proc.pid} names missing parent ppid ${proc.ppid} (incomplete process tree)`,
        "incomplete-trace",
      );
    }
  }
  // Detect parent cycles and ensure every process is reachable from rootPid.
  const children = new Map();
  for (const proc of processes) {
    if (proc.pid === data.rootPid) continue;
    if (!children.has(proc.ppid)) children.set(proc.ppid, []);
    children.get(proc.ppid).push(proc.pid);
  }
  const reachable = new Set();
  const queue = [data.rootPid];
  while (queue.length > 0) {
    const pid = queue.shift();
    if (reachable.has(pid)) throw new AuditInputError(`runtime load trace process tree contains a cycle at pid ${pid}`);
    reachable.add(pid);
    for (const child of children.get(pid) ?? []) queue.push(child);
  }
  if (reachable.size !== processes.length) {
    const orphan = processes.find((proc) => !reachable.has(proc.pid));
    throw new AuditInputError(
      `runtime load trace process tree is not connected to rootPid (unreachable pid ${orphan.pid})`,
      "incomplete-trace",
    );
  }
  if (collector.version === "2") {
    const counts = {
      processes: processes.length,
      helpers: processes.length - 1,
      modules: processes.reduce((sum, proc) => sum + proc.loaded.length, 0),
    };
    for (const [key, expected] of Object.entries(counts)) {
      if (collector.accounting[key] !== expected) {
        throw new AuditInputError(
          `runtime load trace collector accounting.${key}=${collector.accounting[key]} does not match trace ${key}=${expected}`,
          "unverifiable-trace",
        );
      }
    }
  }
  return {
    schema: data.schema,
    platform: data.platform,
    target: data.target ?? null,
    complete: true,
    collector: {
      ...collector,
      resolvedCommand0: resolveTracePath(collector.command[0]),
    },
    rootPid: data.rootPid,
    processes,
    rootProcess,
  };
}

// ---------------------------------------------------------------------------
// Generic file digest (used only where evidence explicitly supplies one)

export function fileSha256(filePath) {
  const { fd, size } = openExisting(filePath, "file");
  try {
    const view = new FileView(fd, 0, size, size);
    const hash = crypto.createHash("sha256");
    const chunkSize = 4 * 1024 * 1024;
    for (let position = 0; position < size; position += chunkSize) {
      const length = Math.min(chunkSize, size - position);
      hash.update(view.read(position, length, "digest"));
    }
    return hash.digest("hex");
  } finally {
    fs.closeSync(fd);
  }
}
