// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  AuditInputError,
  inspectBinaryFile,
  isV8CrateName,
  parseCargoMetadata,
  parseLinkMap,
  parseRuntimeTrace,
  v8LibraryName,
  v8SymbolName,
} from "../../../scripts/aot/audit-parse.mjs";
import { AUDIT_SCHEMA, MILESTONES, runAudit } from "../../../scripts/aot/audit.mjs";
import {
  makeCleanCandidate,
  makeTempDir,
  writeElf,
  writeGnuMap,
  writeLldMap,
  writeMachO,
  writeMetadata,
  writeMsvcMap,
  writePe,
  writeText,
  writeTrace,
} from "./fixtures.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const auditScript = path.join(repoRoot, "scripts/aot/audit.mjs");

function temp(t, prefix) {
  const dir = makeTempDir(prefix);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function expectThrowCode(fn, code) {
  assert.throws(fn, (error) => error instanceof AuditInputError && (!code || error.code === code));
}

function layersFor(result) {
  return result.evidence.rustGraph && result.evidence.imports && result.evidence.linkMap && result.evidence.runtimeTrace;
}

test("V8 matchers are specific and do not flag ordinary names", () => {
  assert.ok(isV8CrateName("v8"));
  assert.ok(isV8CrateName("rusty_v8"));
  assert.ok(isV8CrateName("v8-sys"));
  assert.equal(isV8CrateName("rquickjs"), null);
  assert.equal(isV8CrateName("wav8"), null);

  assert.ok(v8LibraryName("libv8.so.158"));
  assert.ok(v8LibraryName("v8_monolith.lib"));
  assert.ok(v8LibraryName("C:\\Program Files\\app\\v8.dll"));
  assert.ok(v8LibraryName("@rpath/V8.framework"));
  assert.ok(v8LibraryName("libnode.so.1"));
  assert.equal(v8LibraryName("libc.so.6"), null);
  assert.equal(v8LibraryName("libav8.so"), null);
  assert.equal(v8LibraryName("myv8helper.dll"), null);

  assert.ok(v8SymbolName("v8::internal::Isolate"));
  assert.ok(v8SymbolName("_ZN2v8internal8IsolateC1Ev"));
  assert.ok(v8SymbolName("?Foo@v8@@YAXXZ"));
  assert.equal(v8SymbolName("main"), null);
  assert.equal(v8SymbolName("myv8::Thing"), null);
});

test("ELF inspection separates stripped clean binaries from hidden V8 markers and imports", (t) => {
  const dir = temp(t);
  const clean = writeElf(path.join(dir, "clean"), {
    libraries: ["libc.so.6"],
    symbols: ["malloc", "free"],
    stripped: true,
  });
  const cleanInfo = inspectBinaryFile(clean);
  assert.equal(cleanInfo.format, "elf");
  assert.equal(cleanInfo.stripped, true);
  assert.equal(cleanInfo.v8Detected, false);
  assert.deepEqual(cleanInfo.imports.libraries, ["libc.so.6"]);
  assert.equal(cleanInfo.imports.symbolsScanned, 2);
  assert.match(cleanInfo.sha256, /^[0-9a-f]{64}$/);
  assert.equal(cleanInfo.markerScan.complete, true);

  const unstripped = writeElf(path.join(dir, "unstripped"), { stripped: false });
  assert.equal(inspectBinaryFile(unstripped).stripped, false);

  const hidden = writeElf(path.join(dir, "hidden-v8"), {
    markers: ["v8::internal::Isolate"],
    libraries: ["libc.so.6"],
    stripped: true,
  });
  const hiddenInfo = inspectBinaryFile(hidden);
  assert.equal(hiddenInfo.format, "elf");
  assert.equal(hiddenInfo.stripped, true);
  assert.equal(hiddenInfo.v8Detected, true);
  assert.equal(hiddenInfo.markerScan.findings[0].source, "binary-marker");
  assert.equal(hiddenInfo.markerScan.findings[0].marker, "v8::internal::");
  assert.equal(hiddenInfo.markerScan.complete, false);
  assert.equal(hiddenInfo.sha256, null);

  const v8Imports = writeElf(path.join(dir, "v8-imports"), {
    libraries: ["libc.so.6", "libv8.so.158"],
    symbols: ["_ZN2v8internal8IsolateC1Ev", "malloc"],
  });
  const importInfo = inspectBinaryFile(v8Imports);
  assert.ok(importInfo.imports.v8Libraries.some((entry) => entry.name === "libv8.so.158"));
  assert.ok(importInfo.imports.v8Symbols.some((entry) => entry.name === "_ZN2v8internal8IsolateC1Ev"));
  assert.equal(importInfo.v8Detected, true);
});

test("PE32+ imports preserve names after ordinal entries and ignore bound addresses", (t) => {
  const dir = temp(t);
  for (const delayed of [false, true]) {
    const pe = writePe(path.join(dir, `imports-${delayed}.exe`), {
      delayed,
      dlls: [{ name: "host.dll", symbols: ["#1", "?Foo@v8@@YAXXZ"] }],
    });
    const { imports } = inspectBinaryFile(pe);
    assert.deepEqual(imports.libraries, ["host.dll"]);
    assert.equal(imports.symbolsScanned, 1);
    assert.ok(imports.v8Symbols.some(entry => entry.name === "?Foo@v8@@YAXXZ"));
  }
});

test("PE and Mach-O binaries are inspected cross-platform without executing them", (t) => {
  const dir = temp(t);
  const peClean = writePe(path.join(dir, "clean.exe"), {
    dlls: [{ name: "KERNEL32.dll", symbols: ["ExitProcess"] }],
  });
  const peInfo = inspectBinaryFile(peClean);
  assert.equal(peInfo.format, "pe");
  assert.equal(peInfo.stripped, true);
  assert.deepEqual(peInfo.imports.libraries, ["KERNEL32.dll"]);
  assert.equal(peInfo.v8Detected, false);
  assert.equal(peInfo.imports.symbolsScanned, 1);

  const peV8 = writePe(path.join(dir, "v8.exe"), {
    dlls: [{ name: "v8.dll", symbols: ["?Foo@v8@@YAXXZ"] }],
  });
  const peV8Info = inspectBinaryFile(peV8);
  assert.ok(peV8Info.imports.v8Libraries.some((entry) => entry.name === "v8.dll"));
  assert.ok(peV8Info.imports.v8Symbols.some((entry) => entry.name === "?Foo@v8@@YAXXZ"));

  const peHidden = writePe(path.join(dir, "hidden.exe"), {
    markers: ["v8::internal::Isolate"],
    stripped: true,
  });
  const peHiddenInfo = inspectBinaryFile(peHidden);
  assert.equal(peHiddenInfo.stripped, true);
  assert.equal(peHiddenInfo.v8Detected, true);
  assert.equal(peHiddenInfo.markerScan.findings[0].marker, "v8::internal::");

  const machoClean = writeMachO(path.join(dir, "clean-macho"), {
    dylibs: ["/usr/lib/libSystem.B.dylib"],
  });
  const machoInfo = inspectBinaryFile(machoClean);
  assert.equal(machoInfo.format, "macho");
  assert.deepEqual(machoInfo.imports.libraries, ["/usr/lib/libSystem.B.dylib"]);
  assert.equal(machoInfo.v8Detected, false);

  const machoV8 = writeMachO(path.join(dir, "v8-macho"), {
    dylibs: ["@rpath/libv8.dylib"],
    markers: ["v8_monolith"],
  });
  const machoV8Info = inspectBinaryFile(machoV8);
  assert.ok(machoV8Info.imports.v8Libraries.some((entry) => entry.name === "@rpath/libv8.dylib"));
  assert.equal(machoV8Info.v8Detected, true);
});

test("invalid binary evidence fails closed", (t) => {
  const dir = temp(t);
  const random = writeText(path.join(dir, "random.bin"), "not an executable at all\n");
  expectThrowCode(() => inspectBinaryFile(random), "unrecognized-binary");
  const truncated = path.join(dir, "truncated");
  fs.writeFileSync(truncated, Buffer.from([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1]));
  expectThrowCode(() => inspectBinaryFile(truncated));
  expectThrowCode(() => inspectBinaryFile(path.join(dir, "missing")), "missing-file");
  const truncatedPe = path.join(dir, "truncated.exe");
  fs.writeFileSync(truncatedPe, Buffer.from("MZ" + "\0".repeat(62)));
  expectThrowCode(() => inspectBinaryFile(truncatedPe));
});

test("Cargo metadata audits the actual resolved Rust graph, not just direct dependencies", (t) => {
  const dir = temp(t);
  const clean = writeMetadata(path.join(dir, "clean.json"), {
    root: "oxreact-compact",
    rootDeps: [{ name: "rquickjs" }, { name: "oxreact-journal" }],
    packages: [
      { name: "rquickjs", deps: [] },
      { name: "oxreact-journal", deps: [{ name: "serde" }] },
      { name: "serde", deps: [] },
    ],
  });
  const cleanGraph = parseCargoMetadata(clean, "oxreact-compact");
  assert.equal(cleanGraph.v8Detected, false);
  assert.equal(cleanGraph.reachableCount, 4);

  const transitive = writeMetadata(path.join(dir, "transitive.json"), {
    root: "oxreact-compact",
    rootDeps: [{ name: "adapter" }],
    packages: [
      { name: "adapter", deps: [{ name: "engine" }] },
      { name: "engine", deps: [{ name: "v8" }] },
      { name: "v8", version: "158.0.0", deps: [] },
    ],
  });
  const graph = parseCargoMetadata(transitive, "oxreact-compact");
  assert.equal(graph.v8Detected, true);
  assert.equal(graph.v8Crates.length, 1);
  assert.equal(graph.v8Crates[0].name, "v8");
  assert.deepEqual(
    graph.v8Crates[0].chain.map((entry) => entry.split("@")[0]),
    ["oxreact-compact", "adapter", "engine", "v8"],
  );

  const dev = writeMetadata(path.join(dir, "dev.json"), {
    root: "oxreact-compact",
    rootDeps: [],
    packages: [
      { name: "rquickjs", deps: [] },
      { name: "v8", version: "158.0.0", deps: [] },
    ],
  });
  // Explicit dev edge is excluded from the production binary graph.
  const devData = JSON.parse(fs.readFileSync(dev, "utf8"));
  const rootNode = devData.resolve.nodes.find((node) => node.id.includes("oxreact-compact"));
  const v8Node = devData.resolve.nodes.find((node) => node.id.includes("fixture/v8#"));
  rootNode.deps = [
    { name: "v8", pkg: v8Node.id, dep_kinds: [{ kind: "dev", target: null }] },
  ];
  fs.writeFileSync(dev, JSON.stringify(devData));
  assert.equal(parseCargoMetadata(dev, "oxreact-compact").v8Detected, false);

  const build = writeMetadata(path.join(dir, "build.json"), {
    root: "oxreact-compact",
    rootDeps: [],
    packages: [
      { name: "host-tool", deps: [{ name: "v8-sys", kind: "build" }] },
      { name: "v8-sys", deps: [] },
    ],
  });
  const buildData = JSON.parse(fs.readFileSync(build, "utf8"));
  const buildRoot = buildData.resolve.nodes.find((node) => node.id.includes("oxreact-compact"));
  const hostToolId = buildData.packages.find((pkg) => pkg.name === "host-tool").id;
  buildRoot.deps = [{ name: "host_tool", pkg: hostToolId, dep_kinds: [{ kind: "build", target: null }] }];
  fs.writeFileSync(build, JSON.stringify(buildData));
  assert.equal(parseCargoMetadata(build, "oxreact-compact").v8Detected, true);

  expectThrowCode(() => parseCargoMetadata(clean, "missing-package"), "missing-package");
  expectThrowCode(() => parseCargoMetadata(path.join(dir, "missing.json"), "oxreact-compact"), "missing-file");
  const badJson = writeText(path.join(dir, "bad.json"), "{");
  expectThrowCode(() => parseCargoMetadata(badJson, "oxreact-compact"));
});

test("linker map parsing covers lld, GNU ld, MSVC and Apple text maps and detects V8 inputs/symbols", (t) => {
  const dir = temp(t);
  const lld = writeLldMap(path.join(dir, "clean-lld.map"), {
    inputs: ["/tmp/oxreact-audit/main.o"],
    symbols: ["main"],
  });
  const lldInfo = parseLinkMap(lld);
  assert.equal(lldInfo.format, "lld");
  assert.equal(lldInfo.v8Detected, false);
  assert.ok(lldInfo.entries > 0);
  assert.ok(lldInfo.mappedInputs > 0);

  const lldInput = writeLldMap(path.join(dir, "v8-input.map"), {
    inputs: ["/home/dev/target/deps/libv8-223c9338c98797b2.rlib(binding.o)"],
  });
  const lldInputInfo = parseLinkMap(lldInput);
  assert.equal(lldInputInfo.v8Detected, true);
  assert.equal(lldInputInfo.findings[0].kind, "map-input");

  const lldSymbol = writeLldMap(path.join(dir, "v8-symbol.map"), {
    symbols: ["v8::internal::Isolate::Initialize()"],
  });
  const lldSymbolInfo = parseLinkMap(lldSymbol);
  assert.equal(lldSymbolInfo.v8Detected, true);
  assert.equal(lldSymbolInfo.findings[0].kind, "map-symbol");

  const gnu = writeGnuMap(path.join(dir, "clean-gnu.map"));
  assert.equal(parseLinkMap(gnu).format, "gnu");
  assert.equal(parseLinkMap(gnu).v8Detected, false);
  const gnuV8 = writeGnuMap(path.join(dir, "v8-gnu.map"), {
    inputs: ["/usr/lib/libv8.a"],
    symbols: ["v8::Isolate::New"],
  });
  assert.equal(parseLinkMap(gnuV8).v8Detected, true);

  const msvc = writeMsvcMap(path.join(dir, "clean-msvc.map"));
  assert.equal(parseLinkMap(msvc).format, "msvc");
  assert.equal(parseLinkMap(msvc).v8Detected, false);
  const msvcV8 = writeMsvcMap(path.join(dir, "v8-msvc.map"), {
    inputs: ["C:\\deps\\v8_monolith.lib"],
  });
  const msvcV8Info = parseLinkMap(msvcV8);
  assert.equal(msvcV8Info.v8Detected, true);
  assert.equal(msvcV8Info.findings[0].kind, "map-input");

  const apple = writeText(
    path.join(dir, "apple.map"),
    "# Path: /tmp/app\n# Arch: arm64\n0x0000000100000000\t0x0000000000000010\t__TEXT\t/tmp/main.o\n",
  );
  const appleInfo = parseLinkMap(apple);
  assert.equal(appleInfo.format, "apple");
  assert.equal(appleInfo.v8Detected, false);

  const garbage = writeText(path.join(dir, "garbage.map"), "hello world\nnot a map\n");
  expectThrowCode(() => parseLinkMap(garbage), "unrecognized-link-map");
  const empty = writeText(path.join(dir, "empty.map"), "");
  expectThrowCode(() => parseLinkMap(empty));
  expectThrowCode(() => parseLinkMap(path.join(dir, "missing.map")), "missing-file");
});

test("runtime trace parser requires complete process/helper/module capture and a connected tree", (t) => {
  const dir = temp(t);
  const exe = writeElf(path.join(dir, "exe"));
  const helper = writeElf(path.join(dir, "helper"));
  const good = writeTrace(path.join(dir, "good.json"), {
    processes: [
      {
        pid: 100,
        ppid: 25,
        exe: "exe",
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: "exe", kind: "executable" }],
      },
      {
        pid: 101,
        ppid: 100,
        exe: helper,
        state: "exited",
        loadedComplete: true,
        loaded: [],
      },
    ],
  });
  const trace = parseRuntimeTrace(good);
  assert.equal(trace.complete, true);
  assert.equal(trace.rootProcess.pid, 100);
  assert.equal(trace.processes[0].role, "main");
  assert.equal(trace.processes[1].role, "helper");
  assert.equal(trace.processes[0].resolvedExe, path.resolve(dir, "exe"));

  const incomplete = writeTrace(path.join(dir, "incomplete.json"), {
    complete: false,
    processes: [
      { pid: 100, ppid: 1, exe, state: "exited", loadedComplete: true, loaded: [] },
    ],
  });
  expectThrowCode(() => parseRuntimeTrace(incomplete), "incomplete-trace");

  const partialLoaded = writeTrace(path.join(dir, "partial-loaded.json"), {
    processes: [
      { pid: 100, ppid: 1, exe, state: "exited", loadedComplete: false, loaded: [] },
    ],
  });
  expectThrowCode(() => parseRuntimeTrace(partialLoaded), "incomplete-trace");

  const orphan = writeTrace(path.join(dir, "orphan.json"), {
    processes: [
      { pid: 100, ppid: 1, exe, state: "exited", loadedComplete: true, loaded: [] },
      { pid: 101, ppid: 999, exe, state: "exited", loadedComplete: true, loaded: [] },
    ],
  });
  expectThrowCode(() => parseRuntimeTrace(orphan), "incomplete-trace");

  const cycle = writeTrace(path.join(dir, "cycle.json"), {
    processes: [
      { pid: 100, ppid: 1, exe, state: "exited", loadedComplete: true, loaded: [] },
      { pid: 101, ppid: 102, exe, state: "exited", loadedComplete: true, loaded: [] },
      { pid: 102, ppid: 101, exe, state: "exited", loadedComplete: true, loaded: [] },
    ],
  });
  expectThrowCode(() => parseRuntimeTrace(cycle), "incomplete-trace");

  const badSchema = writeText(path.join(dir, "bad-schema.json"), JSON.stringify({ schema: "other", complete: true }));
  expectThrowCode(() => parseRuntimeTrace(badSchema), "invalid-trace-schema");
  expectThrowCode(() => parseRuntimeTrace(path.join(dir, "missing.json")), "missing-file");
});

test("complete V8-free evidence bundle passes every M2-M8 milestone gate", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);
  for (const milestone of MILESTONES) {
    const report = runAudit({
      milestone,
      packageName: "oxreact-compact",
      binary: candidate.binary,
      metadata: candidate.metadata,
      map: candidate.map,
      trace: candidate.trace,
    });
    assert.equal(report.schema, AUDIT_SCHEMA);
    assert.equal(report.milestone, milestone);
    assert.equal(report.verdict, "pass", `${milestone}: ${JSON.stringify(report.violations)} ${JSON.stringify(report.errors)}`);
    assert.equal(report.passed, true);
    assert.deepEqual(report.missingEvidence, []);
    assert.deepEqual(report.violations, []);
    assert.deepEqual(report.errors, []);
    assert.ok(layersFor(report));
    assert.equal(report.evidence.rustGraph.status, "pass");
    assert.equal(report.evidence.binary.status, "pass");
    assert.equal(report.evidence.imports.status, "pass");
    assert.equal(report.evidence.linkMap.status, "pass");
    assert.equal(report.evidence.runtimeTrace.status, "pass");
    assert.equal(report.evidence.runtimeTrace.complete, true);
    assert.equal(report.summary.helperProcesses, 1);
    assert.equal(report.summary.checkedProcesses, 2);
    assert.ok(report.summary.checkedModules >= 3);
  }
  assert.throws(
    () => runAudit({ milestone: "M9", binary: candidate.binary, metadata: candidate.metadata, map: candidate.map, trace: candidate.trace }),
    /unsupported milestone/,
  );
});

test("missing or malformed evidence fails closed", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);

  const empty = runAudit({});
  assert.equal(empty.verdict, "fail");
  assert.equal(empty.passed, false);
  for (const layer of ["rustGraph", "imports", "linkMap", "runtimeTrace"]) {
    assert.ok(empty.missingEvidence.some((item) => item.layer === layer), `missing ${layer}`);
  }

  const cases = [
    ["metadata", { ...candidate, metadata: undefined }],
    ["binary", { ...candidate, binary: undefined }],
    ["map", { ...candidate, map: undefined }],
    ["trace", { ...candidate, trace: undefined }],
  ];
  for (const [name, values] of cases) {
    const report = runAudit({
      milestone: "M3",
      packageName: "oxreact-compact",
      binary: values.binary,
      metadata: values.metadata,
      map: values.map,
      trace: values.trace,
    });
    assert.equal(report.verdict, "fail", name);
    assert.ok(report.missingEvidence.length > 0, `${name} should report missing evidence`);
  }

  const nonexistent = runAudit({
    binary: path.join(dir, "nope-binary"),
    metadata: path.join(dir, "nope.json"),
    map: path.join(dir, "nope.map"),
    trace: path.join(dir, "nope-trace.json"),
  });
  assert.equal(nonexistent.verdict, "fail");
  assert.equal(nonexistent.missingEvidence.length >= 4, true);

  const badMap = writeText(path.join(dir, "bad.map"), "random garbage\n");
  const badReport = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: badMap,
    trace: candidate.trace,
  });
  assert.equal(badReport.verdict, "fail");
  assert.equal(badReport.evidence.linkMap.status, "invalid");
});

test("stripped binaries with V8 hidden are rejected in main, helper and loaded library roles", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);
  const run = (overrides = {}) =>
    runAudit({
      milestone: "M2",
      packageName: "oxreact-compact",
      binary: overrides.binary ?? candidate.binary,
      metadata: overrides.metadata ?? candidate.metadata,
      map: overrides.map ?? candidate.map,
      trace: overrides.trace ?? candidate.trace,
    });

  // Main binary: stripped, no symbol table, V8 marker embedded in .rodata.
  const hiddenMain = writeElf(path.join(dir, "hidden-main"), {
    markers: ["v8::internal::Isolate"],
    stripped: true,
  });
  writeTrace(candidate.trace, {
    processes: [
      {
        pid: 100,
        ppid: 1,
        exe: hiddenMain,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: candidate.lib, kind: "library" }],
      },
      {
        pid: 101,
        ppid: 100,
        exe: candidate.helper,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: candidate.lib, kind: "library" }],
      },
    ],
  });
  const mainHidden = run({ binary: hiddenMain });
  assert.equal(mainHidden.verdict, "fail");
  assert.equal(mainHidden.evidence.binary.stripped, true);
  assert.equal(mainHidden.evidence.binary.status, "fail");
  assert.ok(mainHidden.violations.some((v) => v.layer === "binary" && v.kind === "v8-binary-marker"));

  // Restore clean main; hide V8 in the stripped helper executable.
  const candidate2 = makeCleanCandidate(path.join(dir, "case2"));
  const hiddenHelper = writeElf(path.join(candidate2.helper), {
    markers: ["v8::internal::Isolate"],
    stripped: true,
  });
  const helperReport = runAudit({
    milestone: "M5",
    packageName: "oxreact-compact",
    binary: candidate2.binary,
    metadata: candidate2.metadata,
    map: candidate2.map,
    trace: candidate2.trace,
  });
  assert.equal(helperReport.verdict, "fail");
  assert.equal(helperReport.evidence.runtimeTrace.v8Detected, true);
  assert.ok(helperReport.evidence.runtimeTrace.helpers.some((helper) => helper.exeV8Detected));
  assert.ok(helperReport.violations.some((v) => v.layer === "runtimeTrace" && /helper/.test(v.message)));
  assert.ok(fs.existsSync(hiddenHelper));

  // Restore clean helper; hide V8 in a loaded library marked as a library.
  const candidate3 = makeCleanCandidate(path.join(dir, "case3"));
  writeElf(candidate3.lib, { markers: ["v8::internal::Isolate"], stripped: true });
  const libReport = runAudit({
    milestone: "M7",
    packageName: "oxreact-compact",
    binary: candidate3.binary,
    metadata: candidate3.metadata,
    map: candidate3.map,
    trace: candidate3.trace,
  });
  assert.equal(libReport.verdict, "fail");
  assert.ok(libReport.evidence.runtimeTrace.modules.some((m) => m.v8Detected && m.resolvedPath.includes("libc-like")));
});

test("trace inconsistencies, helper V8, disguised data executables and incomplete captures fail closed", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);

  const mismatchTrace = path.join(dir, "mismatch-trace.json");
  const other = writeElf(path.join(dir, "other"));
  writeTrace(mismatchTrace, {
    processes: [
      { pid: 100, ppid: 1, exe: other, state: "exited", loadedComplete: true, loaded: [] },
    ],
  });
  const mismatch = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: mismatchTrace,
  });
  assert.equal(mismatch.verdict, "fail");
  assert.ok(mismatch.violations.some((v) => v.kind === "trace-main-mismatch"));

  const incompleteTrace = path.join(dir, "incomplete.json");
  writeTrace(incompleteTrace, {
    complete: false,
    processes: [{ pid: 100, ppid: 1, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  const incomplete = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: incompleteTrace,
  });
  assert.equal(incomplete.verdict, "fail");
  assert.equal(incomplete.evidence.runtimeTrace.status, "invalid");

  const missingModuleTrace = path.join(dir, "missing-module.json");
  writeTrace(missingModuleTrace, {
    processes: [
      {
        pid: 100,
        ppid: 1,
        exe: candidate.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: path.join(dir, "gone.so"), kind: "library", sha256: "0".repeat(64) }],
      },
    ],
  });
  const missingModule = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: missingModuleTrace,
  });
  assert.equal(missingModule.verdict, "fail");
  assert.ok(missingModule.missingEvidence.some((item) => item.layer === "runtimeTrace"));

  // Declaring a real .so as data must not bypass inspection.
  const disguisedTrace = path.join(dir, "disguised.json");
  writeTrace(disguisedTrace, {
    processes: [
      {
        pid: 100,
        ppid: 1,
        exe: candidate.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: candidate.lib, kind: "data" }],
      },
    ],
  });
  const disguised = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: disguisedTrace,
  });
  assert.equal(disguised.verdict, "fail");
  assert.ok(disguised.violations.some((v) => v.kind === "loaded-data-is-executable"));

  // A genuine existing non-executable data file remains skippable.
  const dataFile = writeText(path.join(dir, "locale.dat"), "plain data\n");
  const validDataTrace = path.join(dir, "valid-data.json");
  writeTrace(validDataTrace, {
    processes: [
      {
        pid: 100,
        ppid: 1,
        exe: candidate.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: dataFile, kind: "data" }],
      },
    ],
  });
  const validData = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: validDataTrace,
  });
  assert.equal(validData.verdict, "pass");
  assert.equal(validData.evidence.runtimeTrace.modulesSkippedData, 1);
});

test("binaries are inspected as data and never executed by the auditor", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);
  const marker = path.join(dir, "was-executed");
  const scriptBinary = path.join(dir, "script-runtime");
  writeText(scriptBinary, `#!/bin/sh\ntouch ${JSON.stringify(marker)}\n`);
  fs.chmodSync(scriptBinary, 0o755);
  const report = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: scriptBinary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: candidate.trace,
  });
  assert.equal(report.verdict, "fail");
  assert.equal(fs.existsSync(marker), false);
  // A read-only valid candidate needs no execute permission to be audited.
  fs.chmodSync(candidate.binary, 0o444);
  const clean = runAudit({
    milestone: "M2",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: candidate.trace,
  });
  assert.equal(clean.verdict, "pass");
});

test("CLI exits closed, writes JSON reports, and separates usage errors", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);
  const out = path.join(dir, "out", "report.json");
  const args = [
    auditScript,
    "--package",
    "oxreact-compact",
    "--binary",
    candidate.binary,
    "--metadata",
    candidate.metadata,
    "--map",
    candidate.map,
    "--trace",
    candidate.trace,
    "--milestone",
    "M4",
    "--json",
    "--out",
    out,
  ];
  const ok = spawnSync(process.execPath, args, { encoding: "utf8", timeout: 20000 });
  assert.equal(ok.status, 0, ok.stderr);
  const report = JSON.parse(ok.stdout);
  assert.equal(report.verdict, "pass");
  assert.equal(report.milestone, "M4");
  assert.equal(JSON.parse(fs.readFileSync(out, "utf8")).verdict, "pass");

  const human = spawnSync(
    process.execPath,
    [auditScript, "--package", "oxreact-compact", "--binary", candidate.binary, "--metadata", candidate.metadata, "--map", candidate.map, "--trace", candidate.trace],
    { encoding: "utf8", timeout: 20000 },
  );
  assert.equal(human.status, 0, human.stderr);
  assert.match(human.stdout, /V8 exclusion audit \(M2\).*PASS/);

  const missing = spawnSync(process.execPath, [auditScript, "--json"], { encoding: "utf8", timeout: 20000 });
  assert.equal(missing.status, 1);
  assert.equal(JSON.parse(missing.stdout).verdict, "fail");

  const unknown = spawnSync(process.execPath, [auditScript, "--bogus"], { encoding: "utf8", timeout: 20000 });
  assert.equal(unknown.status, 2);
  const badMilestone = spawnSync(process.execPath, [auditScript, "--milestone", "M1"], { encoding: "utf8", timeout: 20000 });
  assert.equal(badMilestone.status, 2);
});

test(
  "current compact candidate artifact is V8-free when present",
  {
    skip:
      !fs.existsSync(path.join(repoRoot, "target/dist/oxreact-compact")) ||
      !fs.existsSync(path.join(repoRoot, "target/aot/compact.map")) ||
      !fs.existsSync(path.join(repoRoot, "target/aot/metadata.json")),
  },
  (t) => {
    const dir = temp(t);
    const binary = path.join(repoRoot, "target/dist/oxreact-compact");
    const trace = path.join(dir, "compact-trace.json");
    writeTrace(trace, {
      rootPid: 100,
      processes: [
        {
          pid: 100,
          ppid: 1,
          exe: binary,
          state: "exited",
          loadedComplete: true,
          loaded: [{ path: binary, kind: "executable" }],
        },
      ],
    });
    const report = runAudit({
      milestone: "M8",
      packageName: "oxreact-compact",
      binary,
      metadata: path.join(repoRoot, "target/aot/metadata.json"),
      map: path.join(repoRoot, "target/aot/compact.map"),
      trace,
    });
    assert.equal(report.verdict, "pass", JSON.stringify({ violations: report.violations, errors: report.errors }));
    assert.equal(report.evidence.binary.stripped, true);
    assert.equal(report.evidence.binary.v8Detected, false);
    assert.equal(report.evidence.linkMap.v8Detected, false);
    assert.equal(report.evidence.rustGraph.v8Detected, false);
  },
);

test(
  "real V8 reference binary and map are positively detected without execution",
  { skip: !fs.existsSync(path.join(repoRoot, "target/debug/oxreact-runtime")) },
  (t) => {
    const dir = temp(t);
    const runtime = path.join(repoRoot, "target/debug/oxreact-runtime");
    const info = inspectBinaryFile(runtime);
    assert.equal(info.format, "elf");
    assert.equal(info.v8Detected, true, "target/debug/oxreact-runtime must be flagged as V8-bearing");
    assert.ok(info.markerScan.findings.length > 0);
    assert.equal(info.markerScan.findings[0].source, "binary-marker");

    const distRuntime = path.join(repoRoot, "target/dist/oxreact-runtime");
    if (fs.existsSync(distRuntime)) {
      const distInfo = inspectBinaryFile(distRuntime);
      assert.equal(distInfo.stripped, true);
      assert.equal(distInfo.v8Detected, true, "stripped V8 runtime must still be detected");
    }

    const realMap = path.join(repoRoot, "target/aot/v8.map");
    if (fs.existsSync(realMap)) {
      const mapInfo = parseLinkMap(realMap);
      assert.equal(mapInfo.format, "lld");
      assert.equal(mapInfo.v8Detected, true);
      assert.ok(mapInfo.findings.length > 0);
    }

    const realMetadata = path.join(repoRoot, "target/aot/metadata.json");
    if (fs.existsSync(realMetadata)) {
      const metadata = JSON.parse(fs.readFileSync(realMetadata, "utf8"));
      if (metadata.packages?.some((pkg) => pkg.name === "oxreact-host")) {
        assert.equal(parseCargoMetadata(realMetadata, "oxreact-host").v8Detected, true);
      }
      if (metadata.packages?.some((pkg) => pkg.name === "oxreact-compact")) {
        assert.equal(parseCargoMetadata(realMetadata, "oxreact-compact").v8Detected, false);
      }
    }

    // End-to-end audit of the V8 reference: all layers must flag V8.
    if (fs.existsSync(realMap) && fs.existsSync(realMetadata)) {
      const trace = path.join(dir, "v8-ref-trace.json");
      writeTrace(trace, {
        rootPid: 500,
        processes: [
          {
            pid: 500,
            ppid: 1,
            exe: runtime,
            state: "exited",
            loadedComplete: true,
            loaded: [{ path: runtime, kind: "executable" }],
          },
        ],
      });
      const report = runAudit({
        milestone: "M8",
        packageName: "oxreact-host",
        binary: runtime,
        metadata: realMetadata,
        map: realMap,
        trace,
      });
      assert.equal(report.verdict, "fail");
      assert.equal(report.evidence.rustGraph.status, "fail");
      assert.equal(report.evidence.binary.status, "fail");
      assert.equal(report.evidence.linkMap.status, "fail");
      assert.equal(report.evidence.runtimeTrace.v8Detected, true);
    }
  },
);
