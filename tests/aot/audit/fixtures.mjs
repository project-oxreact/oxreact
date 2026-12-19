// SPDX-License-Identifier: MIT
// Synthetic, data-only evidence fixtures for tests/aot/audit.

import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { TRACE_COLLECTORS } from "../../../scripts/aot/audit-parse.mjs";

function u16(value) {
  const b = Buffer.alloc(2);
  b.writeUInt16LE(value);
  return b;
}
function u32(value) {
  const b = Buffer.alloc(4);
  b.writeUInt32LE(value >>> 0);
  return b;
}
function u64(value) {
  const b = Buffer.alloc(8);
  b.writeBigUInt64LE(BigInt(value));
  return b;
}
function align(value, alignment) {
  return Math.ceil(value / alignment) * alignment;
}
function cstr(value) {
  return Buffer.from(`${value}\0`, "latin1");
}

export function writeElf(
  filePath,
  { markers = [], libraries = [], symbols = [], stripped = true, arch = 62 } = {},
) {
  const shstrNames = [null, ".shstrtab", ".dynstr", ".dynsym", ".dynamic", ".rodata"];
  if (!stripped) shstrNames.push(".symtab");
  let shstr = Buffer.from([0]);
  const shstrOffsets = new Map();
  for (const name of shstrNames) {
    if (name === null) continue;
    shstrOffsets.set(name, shstr.length);
    shstr = Buffer.concat([shstr, cstr(name)]);
  }

  let dynstr = Buffer.from([0]);
  const libOffsets = [];
  for (const library of libraries) {
    libOffsets.push(dynstr.length);
    dynstr = Buffer.concat([dynstr, cstr(library)]);
  }
  const symbolOffsets = [];
  for (const symbol of symbols) {
    symbolOffsets.push(dynstr.length);
    dynstr = Buffer.concat([dynstr, cstr(symbol)]);
  }

  const dynsymEntries = [Buffer.alloc(24)];
  for (const offset of symbolOffsets) {
    const entry = Buffer.alloc(24);
    entry.writeUInt32LE(offset, 0);
    entry[4] = 0x10; // STB_GLOBAL | STT_FUNC
    entry[5] = 0;
    entry.writeUInt16LE(0, 6); // SHN_UNDEF: imported symbol
    entry.writeBigUInt64LE(0n, 8);
    entry.writeBigUInt64LE(0n, 16);
    dynsymEntries.push(entry);
  }
  const dynsym = Buffer.concat(dynsymEntries);

  // PT_DYNAMIC needs dynstr's file offset; first assign section offsets.
  const programCount = 2; // PT_LOAD + PT_DYNAMIC
  const phoff = 64;
  const phsize = 56 * programCount;
  let cursor = align(phoff + phsize, 8);
  const sectionOffset = new Map();
  const place = (name, buffer) => {
    sectionOffset.set(name, { offset: cursor, size: buffer.length });
    cursor = align(cursor + Math.max(1, buffer.length), 8);
    return buffer;
  };
  place(".shstrtab", shstr);
  place(".dynstr", dynstr);
  place(".dynsym", dynsym);
  const markerBody = markers.length > 0 ? Buffer.from(`${markers.join("\0")}\0`, "latin1") : Buffer.from("clean", "latin1");
  place(".rodata", markerBody);
  // Dynamic section placeholder; compute exact content after knowing offsets.
  const dynamicCount = 2 + libraries.length + 1;
  const dynamicBuffer = Buffer.alloc(dynamicCount * 16);
  let dynamicOffset = cursor;
  dynamicBuffer.writeBigUInt64LE(5n, 0); // DT_STRTAB
  dynamicBuffer.writeBigUInt64LE(BigInt(0x400000 + sectionOffset.get(".dynstr").offset), 8);
  dynamicBuffer.writeBigUInt64LE(10n, 16); // DT_STRSZ
  dynamicBuffer.writeBigUInt64LE(BigInt(dynstr.length), 24);
  let dynPos = 32;
  for (const offset of libOffsets) {
    dynamicBuffer.writeBigUInt64LE(1n, dynPos); // DT_NEEDED
    dynamicBuffer.writeBigUInt64LE(BigInt(offset), dynPos + 8);
    dynPos += 16;
  }
  // Final entry is already zero (DT_NULL).
  place(".dynamic", dynamicBuffer);
  if (!stripped) place(".symtab", Buffer.alloc(0));

  const sections = [];
  const addSection = (name, type, offset, size, link = 0, entsize = 0) => {
    sections.push({ name, type, offset, size, link, entsize });
  };
  addSection(null, 0, 0, 0);
  addSection(".shstrtab", 3, sectionOffset.get(".shstrtab").offset, sectionOffset.get(".shstrtab").size);
  const dynstrIndex = sections.length;
  addSection(".dynstr", 3, sectionOffset.get(".dynstr").offset, sectionOffset.get(".dynstr").size);
  addSection(".dynsym", 11, sectionOffset.get(".dynsym").offset, sectionOffset.get(".dynsym").size, dynstrIndex, 24);
  addSection(".dynamic", 6, sectionOffset.get(".dynamic").offset, sectionOffset.get(".dynamic").size);
  addSection(".rodata", 1, sectionOffset.get(".rodata").offset, sectionOffset.get(".rodata").size);
  if (!stripped) {
    addSection(".symtab", 2, 0, 0, 0, 24);
  }

  const shoff = align(cursor, 8);
  const total = shoff + sections.length * 64;
  const file = Buffer.alloc(total);

  // ELF64 header.
  file.write("\x7fELF", 0, "latin1");
  file[4] = 2; // ELFCLASS64
  file[5] = 1; // little endian
  file[6] = 1; // EV_CURRENT
  file.writeUInt16LE(3, 16); // ET_DYN
  file.writeUInt16LE(arch, 18);
  file.writeUInt32LE(1, 20);
  file.writeBigUInt64LE(0x400000n, 24); // e_entry
  file.writeBigUInt64LE(BigInt(phoff), 32);
  file.writeBigUInt64LE(BigInt(shoff), 40);
  file.writeUInt32LE(0, 48);
  file.writeUInt16LE(64, 52);
  file.writeUInt16LE(56, 54);
  file.writeUInt16LE(programCount, 56);
  file.writeUInt16LE(64, 58);
  file.writeUInt16LE(sections.length, 60);
  file.writeUInt16LE(1, 62);

  // Program headers.
  const ph = phoff;
  file.writeUInt32LE(1, ph); // PT_LOAD
  file.writeUInt32LE(5, ph + 4);
  file.writeBigUInt64LE(0n, ph + 8);
  file.writeBigUInt64LE(0x400000n, ph + 16);
  file.writeBigUInt64LE(0x400000n, ph + 24);
  file.writeBigUInt64LE(BigInt(total), ph + 32);
  file.writeBigUInt64LE(BigInt(total), ph + 40);
  file.writeBigUInt64LE(0x1000n, ph + 48);

  const dynPh = phoff + 56;
  file.writeUInt32LE(2, dynPh); // PT_DYNAMIC
  file.writeUInt32LE(6, dynPh + 4);
  file.writeBigUInt64LE(BigInt(dynamicOffset), dynPh + 8);
  file.writeBigUInt64LE(BigInt(0x400000 + dynamicOffset), dynPh + 16);
  file.writeBigUInt64LE(BigInt(0x400000 + dynamicOffset), dynPh + 24);
  file.writeBigUInt64LE(BigInt(dynamicBuffer.length), dynPh + 32);
  file.writeBigUInt64LE(BigInt(dynamicBuffer.length), dynPh + 40);
  file.writeBigUInt64LE(8n, dynPh + 48);

  // Section contents.
  const copyAt = (name, buffer) => {
    const offset = sectionOffset.get(name).offset;
    buffer.copy(file, offset);
  };
  copyAt(".shstrtab", shstr);
  copyAt(".dynstr", dynstr);
  copyAt(".dynsym", dynsym);
  copyAt(".dynamic", dynamicBuffer);
  copyAt(".rodata", markerBody);

  // Section headers.
  for (let i = 0; i < sections.length; i++) {
    const section = sections[i];
    const o = shoff + i * 64;
    if (section.name !== null) {
      file.writeUInt32LE(shstrOffsets.get(section.name), o);
    }
    file.writeUInt32LE(section.type, o + 4);
    file.writeBigUInt64LE(0n, o + 8); // flags
    file.writeBigUInt64LE(0n, o + 16); // addr
    file.writeBigUInt64LE(BigInt(section.offset), o + 24);
    file.writeBigUInt64LE(BigInt(section.size), o + 32);
    file.writeUInt32LE(section.link, o + 40);
    file.writeUInt32LE(0, o + 44);
    file.writeBigUInt64LE(8n, o + 48);
    file.writeBigUInt64LE(BigInt(section.entsize), o + 56);
  }

  fs.writeFileSync(filePath, file);
  return filePath;
}

export function writePe(
  filePath,
  { markers = [], dlls = [], delayed = false, stripped = true, machine = 0x8664 } = {},
) {
  // dlls: [{ name, symbols: [...] }]
  const ptrSize = 8;
  const sections = [];
  const textRva = 0x1000;
  const textRaw = 0x200;
  const textRawSize = 0x200;
  const body =
    markers.length > 0 ? Buffer.from(`${markers.join("\0")}\0`, "latin1") : Buffer.from("clean", "latin1");
  if (body.length > textRawSize) throw new Error("PE test fixture marker body is too large");
  sections.push({
    name: ".text",
    virtualAddress: textRva,
    virtualSize: body.length,
    rawSize: textRawSize,
    rawPtr: textRaw,
    data: body,
  });

  let importDirRva = 0;
  let importDirSize = 0;
  if (dlls.length > 0) {
    // Build the .idata contents with section-relative offsets first.
    const descriptorSize = delayed ? 32 : 20;
    const descriptorsSize = (dlls.length + 1) * descriptorSize;
    const thunkOffsets = [];
    const hintNameOffsets = [];
    let offset = descriptorsSize;
    for (const dll of dlls) {
      thunkOffsets.push(offset);
      offset += (dll.symbols.length + 1) * ptrSize;
    }
    const hintEntries = [];
    for (const dll of dlls) {
      const entries = [];
      for (const symbol of dll.symbols) {
        hintNameOffsets.push(offset);
        const entry = Buffer.concat([Buffer.alloc(2), cstr(symbol)]);
        entries.push({ offset, buf: entry });
        offset += entry.length;
      }
      hintEntries.push(entries);
    }
    const dllNameOffsets = [];
    for (const dll of dlls) {
      dllNameOffsets.push(offset);
      offset += cstr(dll.name).length;
    }
    const bound = offset;
    const idata = Buffer.alloc(align(offset + (delayed ? 16 : 0), 16));
    if (delayed) idata.writeBigUInt64LE(0x140001000n, bound);
    const idataRvaBase = 0x2000;
    const rva = (sectionOffset) => idataRvaBase + sectionOffset;
    for (let i = 0; i < dlls.length; i++) {
      const d = i * descriptorSize;
      if (delayed) {
        idata.writeUInt32LE(1, d);
        idata.writeUInt32LE(rva(dllNameOffsets[i]), d + 4);
        idata.writeUInt32LE(rva(bound), d + 12);
      } else {
        idata.writeUInt32LE(rva(thunkOffsets[i]), d);
        idata.writeUInt32LE(rva(dllNameOffsets[i]), d + 12);
      }
      idata.writeUInt32LE(rva(thunkOffsets[i]), d + 16);
      const thunkBase = thunkOffsets[i];
      for (let j = 0; j < dlls[i].symbols.length; j++) {
        const thunk = dlls[i].symbols[j] === "#1" ? 0x8000000000000001n : BigInt(rva(hintEntries[i][j].offset));
        idata.writeBigUInt64LE(thunk, thunkBase + j * ptrSize);
      }
      idata.writeBigUInt64LE(0n, thunkBase + dlls[i].symbols.length * ptrSize);
      for (const entry of hintEntries[i]) {
        entry.buf.copy(idata, entry.offset);
      }
      cstr(dlls[i].name).copy(idata, dllNameOffsets[i]);
    }
    const idataRaw = 0x400;
    sections.push({
      name: ".idata",
      virtualAddress: idataRvaBase,
      virtualSize: offset,
      rawSize: idata.length,
      rawPtr: idataRaw,
      data: idata,
    });
    importDirRva = idataRvaBase;
    importDirSize = descriptorsSize;
  }

  const peOffset = 0x40;
  const coffOffset = peOffset + 4;
  const optOffset = coffOffset + 20;
  const optSize = 240;
  const sectionTableOffset = optOffset + optSize;
  const headersSize = align(sectionTableOffset + sections.length * 40, 0x200);
  const total = Math.max(
    headersSize,
    ...sections.map((section) => section.rawPtr + section.rawSize),
  );
  const file = Buffer.alloc(total);
  file.write("MZ", 0, "latin1");
  file.writeUInt32LE(peOffset, 0x3c);
  file.write("PE\0\0", peOffset, "latin1");
  file.writeUInt16LE(machine, coffOffset);
  file.writeUInt16LE(sections.length, coffOffset + 2);
  file.writeUInt32LE(0, coffOffset + 4);
  file.writeUInt32LE(stripped ? 0 : 0x1000, coffOffset + 8);
  file.writeUInt32LE(stripped ? 0 : 4, coffOffset + 12);
  file.writeUInt16LE(optSize, coffOffset + 16);
  file.writeUInt16LE(0x22, coffOffset + 18);

  file.writeUInt16LE(0x20b, optOffset); // PE32+
  file.writeUInt32LE(textRva, optOffset + 16); // entry
  file.writeBigUInt64LE(0x140000000n, optOffset + 24);
  file.writeUInt32LE(0x1000, optOffset + 32);
  file.writeUInt32LE(0x200, optOffset + 36);
  file.writeUInt32LE(total, optOffset + 56);
  file.writeUInt32LE(headersSize, optOffset + 60);
  file.writeUInt16LE(3, optOffset + 68);
  file.writeUInt32LE(16, optOffset + 108); // NumberOfRvaAndSizes
  const importDirOffset = optOffset + 112 + (delayed ? 13 : 1) * 8;
  file.writeUInt32LE(importDirRva, importDirOffset);
  file.writeUInt32LE(importDirSize, importDirOffset + 4);

  for (let i = 0; i < sections.length; i++) {
    const s = sections[i];
    const o = sectionTableOffset + i * 40;
    file.write(s.name.slice(0, 8).padEnd(8, "\0"), o, "latin1");
    file.writeUInt32LE(s.virtualSize, o + 8);
    file.writeUInt32LE(s.virtualAddress, o + 12);
    file.writeUInt32LE(s.rawSize, o + 16);
    file.writeUInt32LE(s.rawPtr, o + 20);
    file.writeUInt32LE(0, o + 24);
    file.writeUInt32LE(0, o + 28);
    s.data.copy(file, s.rawPtr);
  }
  fs.writeFileSync(filePath, file);
  return filePath;
}

export function writeMachO(filePath, { markers = [], dylibs = [], cpuType = 0x01000007 } = {}) {
  const commands = [];
  for (const dylib of dylibs) {
    const name = cstr(dylib);
    const cmdsize = align(24 + name.length, 8);
    const cmd = Buffer.alloc(cmdsize);
    cmd.writeUInt32LE(0x0c, 0); // LC_LOAD_DYLIB
    cmd.writeUInt32LE(cmdsize, 4);
    cmd.writeUInt32LE(24, 8); // name offset
    cmd.writeUInt32LE(0, 12);
    cmd.writeUInt32LE(0, 16);
    cmd.writeUInt32LE(0, 20);
    name.copy(cmd, 24);
    commands.push(cmd);
  }
  const commandsBuf = Buffer.concat(commands);
  const headerSize = 32;
  const body =
    markers.length > 0 ? Buffer.from(`${markers.join("\0")}\0`, "latin1") : Buffer.from("clean", "latin1");
  const file = Buffer.alloc(headerSize + commandsBuf.length + body.length);
  // 64-bit little-endian Mach-O magic: cf fa ed fe.
  Buffer.from([0xcf, 0xfa, 0xed, 0xfe]).copy(file, 0);
  file.writeUInt32LE(cpuType, 4); // CPU_TYPE_X86_64 or CPU_TYPE_ARM64
  file.writeUInt32LE(3, 8);
  file.writeUInt32LE(2, 12); // MH_EXECUTE
  file.writeUInt32LE(dylibs.length, 16);
  file.writeUInt32LE(commandsBuf.length, 20);
  file.writeUInt32LE(0, 24);
  file.writeUInt32LE(0, 28);
  commandsBuf.copy(file, headerSize);
  body.copy(file, headerSize + commandsBuf.length);
  fs.writeFileSync(filePath, file);
  return filePath;
}

export function writeLldMap(filePath, { inputs = [], symbols = [], extraLines = [] } = {}) {
  const lines = ["             VMA              LMA     Size Align Out     In      Symbol"];
  if (inputs.length === 0 && symbols.length === 0) {
    inputs = ["/tmp/oxreact-audit/main.o"];
  }
  lines.push("            1000             1000       10     1 .text");
  for (const input of inputs) {
    const value = typeof input === "string" ? input : input.path;
    const section = typeof input === "string" ? ".text" : input.section ?? ".text";
    lines.push(`            1000             1000       10     1         ${value}:(${section})`);
  }
  for (const symbol of symbols) {
    lines.push(`            1000             1000        8     1                 ${symbol}`);
  }
  lines.push(...extraLines);
  fs.writeFileSync(filePath, `${lines.join("\n")}\n`);
  return filePath;
}

export function writeGnuMap(filePath, { inputs = ["/tmp/oxreact-audit/main.o"], symbols = ["main"] } = {}) {
  const lines = ["Archive member included to satisfy reference by file (symbol)", "", "Linker script and memory map"];
  for (const input of inputs) lines.push(`0x0000000000001000 0x10 .text ${input}`);
  for (const symbol of symbols) lines.push(`                0x0000000000001000                ${symbol}`);
  fs.writeFileSync(filePath, `${lines.join("\n")}\n`);
  return filePath;
}

export function writeMsvcMap(
  filePath,
  { inputs = ["/tmp/oxreact-audit/main.obj"], symbols = ["main"] } = {},
) {
  const lines = ["Address Publics by Value Rva+Base Lib:Object"];
  for (const input of inputs) {
    lines.push(`0001:00001000 0000000140001000       ${symbols[0] ?? "main"}  ${input}`);
  }
  for (const symbol of symbols.slice(1)) {
    lines.push(`0001:00001010 0000000140001010       ${symbol}  ${inputs[0]}`);
  }
  lines.push("Static symbols");
  fs.writeFileSync(filePath, `${lines.join("\n")}\n`);
  return filePath;
}

export function writeMetadata(
  filePath,
  {
    root = "fixture-app",
    rootDeps = [],
    rootFeatures = {},
    rootActiveFeatures = [],
    rootDependencies = [],
    packages = [],
    // packages: [{ name, version?, deps?: [{ name, kind? }], features?, activeFeatures?, dependencies? }]
    workspaceMembers,
  } = {},
) {
  const rootPackage = {
    name: root,
    version: "1.0.0",
    deps: rootDeps,
    features: rootFeatures,
    activeFeatures: rootActiveFeatures,
    dependencies: rootDependencies,
  };
  const all = [rootPackage, ...packages];
  const byName = new Map();
  for (const pkg of all) {
    if (!byName.has(pkg.name)) {
      byName.set(pkg.name, []);
    }
    byName.get(pkg.name).push(pkg);
  }
  const idFor = (pkg) => `path+file:///fixture/${pkg.name}#${pkg.version ?? "1.0.0"}`;
  const entries = all.map((pkg) => ({ pkg, id: idFor(pkg) }));
  const idByPkg = new Map(entries.map((entry) => [entry.pkg, entry.id]));
  const metadata = {
    packages: entries.map(({ pkg, id }) => ({
      id,
      name: pkg.name,
      version: pkg.version ?? "1.0.0",
      source: null,
      manifest_path: `/fixture/${pkg.name}/Cargo.toml`,
      features: pkg.features ?? {},
      dependencies: pkg.dependencies ?? [],
    })),
    workspace_members: workspaceMembers ?? [idByPkg.get(all[0])],
    resolve: {
      nodes: entries.map(({ pkg, id }) => ({
        id,
        deps: (pkg.deps ?? []).map((dep) => {
          const target = byName.get(dep.name)?.[0];
          if (!target) throw new Error(`fixture metadata references unknown package ${dep.name}`);
          return {
            name: dep.name.replace(/-/g, "_"),
            pkg: idByPkg.get(target),
            dep_kinds: [{ kind: dep.kind ?? null, target: null }],
          };
        }),
        features: pkg.activeFeatures ?? [],
      })),
    },
  };
  fs.writeFileSync(filePath, `${JSON.stringify(metadata, null, 2)}\n`);
  return filePath;
}

function fixtureDigest(filePath) {
  try {
    const stat = fs.statSync(filePath);
    if (!stat.isFile()) return undefined;
    return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
  } catch {
    return undefined;
  }
}

export function writeTrace(
  filePath,
  {
    platform = "linux",
    rootPid = 100,
    complete = true,
    processes = [],
    collector,
    target = null,
    autoFill = true,
    capturedAt = "2026-01-01T00:00:00.000Z",
    hostArch = "x86_64",
  } = {},
) {
  const traceDir = path.dirname(path.resolve(filePath));
  const resolvePath = (value) => (path.isAbsolute(value) ? value : path.resolve(traceDir, value));
  const normalizedProcesses = processes.map((proc) => ({ ...proc }));
  if (autoFill) {
    for (const proc of normalizedProcesses) {
      if (proc.state === undefined) proc.state = "exited";
      if (proc.loadedComplete === undefined) proc.loadedComplete = true;
      if (!Object.hasOwn(proc, "exitCode")) proc.exitCode = proc.pid === rootPid ? 0 : null;
      if (proc.sha256 === undefined && typeof proc.exe === "string" && proc.exe) {
        const digest = fixtureDigest(resolvePath(proc.exe));
        if (digest) proc.sha256 = digest;
      }
      if (Array.isArray(proc.loaded)) {
        proc.loaded = proc.loaded.map((entry) => {
          const copy = { ...entry };
          if (copy.kind === undefined) copy.kind = "library";
          if (copy.sha256 === undefined && copy.kind !== "data" && typeof copy.path === "string" && copy.path) {
            const digest = fixtureDigest(resolvePath(copy.path));
            if (digest) copy.sha256 = digest;
          }
          return copy;
        });
      }
    }
  }
  let finalCollector = collector;
  if (autoFill && finalCollector === undefined) {
    const info = TRACE_COLLECTORS[platform];
    if (info) {
      const rootProcess = normalizedProcesses.find((proc) => proc.pid === rootPid);
      finalCollector = {
        name: info.name,
        version: "1",
        mechanism: info.mechanism,
        helperAccounting: info.helperAccounting,
        hostPlatform: platform,
        hostArch,
        capturedAt,
        command: [rootProcess?.exe ?? "fixture"],
        exitCode: rootProcess?.exitCode ?? 0,
        timedOut: false,
      };
    }
  }
  const trace = {
    schema: "oxreact-audit-trace/1",
    complete,
    platform,
    target,
    rootPid,
    ...(finalCollector !== undefined ? { collector: finalCollector } : {}),
    processes: normalizedProcesses,
  };
  fs.writeFileSync(filePath, `${JSON.stringify(trace, null, 2)}\n`);
  return filePath;
}

export function makeTempDir(prefix = "oxreact-audit-") {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

export function writeText(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content);
  return filePath;
}

// Convenience full clean candidate bundle used by positive and negative tests.
export function writeAppleMap(
  filePath,
  { inputs = ["/tmp/oxreact-audit/main.o"], symbols = ["main"] } = {},
) {
  const lines = ["# Path: /tmp/oxreact-audit", "# Arch: x86_64"];
  for (const input of inputs) {
    lines.push(`0x0000000100000000\t0x0000000000000010\t__TEXT\t${input}`);
  }
  for (const symbol of symbols) {
    lines.push(`0x0000000100000010\t0x0000000000000008\t__TEXT\t${symbol}`);
  }
  fs.writeFileSync(filePath, `${lines.join("\n")}\n`);
  return filePath;
}

export function makeCleanCandidate(dir, options = {}) {
  fs.mkdirSync(dir, { recursive: true });
  const format = options.format ?? "elf";
  const platform = options.platform ?? (format === "pe" ? "windows" : format === "macho" ? "macos" : "linux");
  const suffix = format === "pe" ? ".exe" : "";
  const metadata = path.join(dir, "metadata.json");
  const binary = path.join(dir, options.binaryName ?? `oxreact-compact${suffix}`);
  const helper = path.join(dir, options.helperName ?? `oxreact-helper${suffix}`);
  const lib = path.join(dir, options.libName ?? (format === "pe" ? "libc-like.dll" : format === "macho" ? "libc-like.dylib" : "libc-like.so"));
  const map = path.join(dir, "link.map");
  const trace = path.join(dir, "trace.json");
  writeMetadata(metadata, {
    root: "oxreact-compact",
    rootDeps: [{ name: "rquickjs" }],
    packages: [{ name: "rquickjs", version: "0.15.0", deps: [] }],
  });
  if (format === "pe") {
    writePe(binary, { stripped: options.stripped ?? true });
    writePe(helper, { stripped: true });
    writePe(lib, { stripped: true });
    writeMsvcMap(map);
  } else if (format === "macho") {
    const cpuType = options.hostArch === "aarch64" ? 0x0100000c : 0x01000007;
    writeMachO(binary, { cpuType });
    writeMachO(helper, { cpuType });
    writeMachO(lib, { cpuType });
    writeAppleMap(map);
  } else {
    writeElf(binary, { stripped: options.stripped ?? true });
    writeElf(helper, { stripped: true });
    writeElf(lib, { stripped: true });
    writeLldMap(map);
  }
  writeTrace(trace, {
    platform,
    hostArch: options.hostArch ?? "x86_64",
    processes: [
      {
        pid: 100,
        ppid: 1,
        exe: binary,
        state: "exited",
        loadedComplete: true,
        loaded: [
          { path: lib, kind: "library" },
          { path: binary, kind: "executable" },
        ],
      },
      {
        pid: 101,
        ppid: 100,
        exe: helper,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: lib, kind: "library" }],
      },
    ],
  });
  return { metadata, binary, helper, lib, map, trace };
}
