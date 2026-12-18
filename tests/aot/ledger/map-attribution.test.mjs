// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { CATEGORIES, LedgerError } from "../../../scripts/aot/ledger-common.mjs";
import {
  attributeLldMapFile,
  attributeLldMapText,
  categorizeInput,
  extractOwner,
  parseContainer,
  parseElfContainer,
  parseMachOContainer,
  parsePeContainer,
} from "../../../scripts/aot/ledger-map.mjs";
import {
  assertCliError,
  lldMap,
  makeMachOBuffer,
  makePeBuffer,
  makeTempDir,
  runLedger,
} from "./helpers.mjs";

const V8_INPUT = "/home/u/project/target/dist/deps/rustc/libv8-223c9338c98797b2.rlib(foo.o):(.text)";
const ICU_INPUT = "/home/u/project/target/dist/deps/rustc/libv8-223c9338c98797b2.rlib(icudtl_dat.o):(.rodata)";
const RUST_DEP = (crate) =>
  `/home/u/project/target/dist/deps/oxreact_runtime-58c126482f2ad8a8.${crate}-0123456789abcdef.${crate}.abcdef0123456789-cgu.0.rcgu.o.rcgu.o:(.text)`;
const REGISTRY = (crate) =>
  `/home/u/.cargo/registry/src/index.crates.io-abc/${crate}-1.2.3/src/lib.rs`;

function categoryMap(attribution) {
  assert.deepEqual(Object.keys(attribution.categories), CATEGORIES);
  const sum = Object.values(attribution.categories).reduce((total, value) => total + value, 0);
  assert.equal(sum, attribution.totalBytes);
  return attribution.categories;
}

test("owner extraction and category rules cover every attribution bucket", () => {
  assert.deepEqual(extractOwner(V8_INPUT), { owner: "v8", internal: false, kind: "rlib", member: "foo.o" });
  assert.equal(extractOwner(ICU_INPUT).owner, "icu");
  assert.equal(extractOwner(RUST_DEP("oxreact_host")).owner, "oxreact_host");
  assert.equal(extractOwner(REGISTRY("selectors")).owner, "selectors");
  assert.equal(extractOwner("/usr/lib/gcc/x86_64-linux-gnu/16/crti.o:(.init)").owner, "system-crt");
  assert.equal(extractOwner("<internal>:(.rodata.str1.1)").internal, true);

  const expectations = [
    [RUST_DEP("oxreact_js"), "host-bindings"],
    [RUST_DEP("oxreact_layout"), "layout"],
    [RUST_DEP("parley_engine"), "text"],
    [RUST_DEP("wgpu_core"), "gpu"],
    [RUST_DEP("oxreact_assets"), "assets"],
    [RUST_DEP("rav1d"), "codecs"],
    [RUST_DEP("oxreact_host"), "platform"],
    [RUST_DEP("clap_builder"), "dev-tooling"],
    [RUST_DEP("std"), "shared"],
    [RUST_DEP("mystery_crate"), "unknown"],
    [REGISTRY("selectors"), "style"],
    [RUST_DEP("icu_calendar"), "icu"],
  ];
  for (const [raw, category] of expectations) {
    assert.equal(categorizeInput(raw, ".text").category, category, raw);
  }
  // Internal linker metadata and merged constants are distinguishable.
  assert.equal(categorizeInput("<internal>:(.rela.dyn)", ".rela.dyn").category, "platform");
  assert.deepEqual(categorizeInput("<internal>:(.rodata.str1.1)", ".rodata"), {
    owner: "internal:merged-constants", category: "unknown", reason: "internal-merged-constants",
  });
  assert.deepEqual(categorizeInput("<internal>:(.comment)", ".comment"), {
    owner: "internal:non-alloc", category: "unknown", reason: "non-alloc-metadata",
  });
});

test("map attribution is non-overlapping, classifies all categories and explains unknown bytes", () => {
  const sections = [
    { name: ".text", vma: 0x1000, size: 0x200, inputs: [
      { vma: 0x1000, size: 0x20, raw: V8_INPUT, symbols: [{ vma: 0x1000, size: 0x10, name: "v8::Foo::bar() const" }] },
      { vma: 0x1020, size: 0x20, raw: ICU_INPUT, symbols: [{ vma: 0x1020, size: 0x20, name: "icudt78_dat" }] },
      { vma: 0x1040, size: 0x20, raw: RUST_DEP("oxreact_js") },
      { vma: 0x1060, size: 0x20, raw: RUST_DEP("style") },
      { vma: 0x1080, size: 0x20, raw: RUST_DEP("oxreact_layout") },
      { vma: 0x10a0, size: 0x20, raw: RUST_DEP("parley_engine") },
      { vma: 0x10c0, size: 0x20, raw: RUST_DEP("wgpu_core") },
      { vma: 0x10e0, size: 0x20, raw: RUST_DEP("oxreact_assets") },
      { vma: 0x1100, size: 0x20, raw: RUST_DEP("rav1d") },
      { vma: 0x1120, size: 0x20, raw: RUST_DEP("oxreact_host") },
      { vma: 0x1140, size: 0x20, raw: RUST_DEP("clap_builder") },
      { vma: 0x1160, size: 0x20, raw: RUST_DEP("std") },
      { vma: 0x1180, size: 0x20, raw: RUST_DEP("mystery_crate") },
      { vma: 0x11a0, size: 0x20, raw: REGISTRY("selectors") },
      { vma: 0x11c0, size: 0x20, raw: RUST_DEP("icu_calendar") },
    ] },
    { name: ".rela.dyn", vma: 0x2000, size: 0x40, inputs: [
      { vma: 0x2000, size: 0x40, raw: "<internal>:(.rela.dyn)" },
    ] },
    { name: ".rodata", vma: 0x3000, size: 0x30, inputs: [
      { vma: 0x3000, size: 0x30, raw: "<internal>:(.rodata.str1.1)" },
    ] },
    { name: ".comment", vma: 0x0, size: 0x10, inputs: [
      { vma: 0x0, size: 0x10, raw: "<internal>:(.comment)" },
    ] },
  ];
  const attribution = attributeLldMapText(lldMap(sections));
  assert.equal(attribution.format, "lld");
  assert.equal(attribution.addressSpaceOnly, true);
  const categories = categoryMap(attribution);
  // Each of the 13 crate/object samples plus two ICU samples and internal metadata.
  const samples = 13; // 14 - duplicate icu? V8 + ICU + 12 others = 14 samples total below
  void samples;
  assert.equal(categories.v8, 0x20);
  assert.equal(categories.icu, 0x40);
  assert.equal(categories["host-bindings"], 0x20);
  assert.equal(categories.style, 0x40); // style crate + selectors
  assert.equal(categories.layout, 0x20);
  assert.equal(categories.text, 0x20);
  assert.equal(categories.gpu, 0x20);
  assert.equal(categories.assets, 0x20);
  assert.equal(categories.codecs, 0x20);
  assert.equal(categories.platform, 0x60); // host + .rela.dyn 0x40
  assert.equal(categories["dev-tooling"], 0x20);
  assert.equal(categories.shared, 0x20);
  assert.equal(categories.unknown, 0x20 + 0x30 + 0x10 + 0x20); // mystery + merged constants + comment + section gap
  assert.equal(attribution.diagnostics.unknown.reasons["internal-merged-constants"], 0x30);
  assert.equal(attribution.diagnostics.unknown.reasons["non-alloc-metadata"], 0x10);
  assert.equal(attribution.diagnostics.unknown.reasons["uncategorized-crate"], 0x20);
  assert.equal(attribution.diagnostics.unknown.reasons["section-gap"], 0x20);
  // .text covers 0x11e0 of its 0x200 bytes; the 0x20 tail is a section gap.
  assert.equal(attribution.totalBytes, 0x200 + 0x40 + 0x30 + 0x10);
  const v8Owner = attribution.owners.find((owner) => owner.owner === "v8");
  assert.equal(v8Owner.symbolBytes, 0x10);
  assert.equal(v8Owner.inputOnlyBytes, 0x10);
  assert.equal(attribution.diagnostics.symbolAttributedBytes, 0x10 + 0x20);
  assert.equal(attribution.sections.length, 4);
});

test("folded symbols, duplicate rows, clipped symbols and TLS-relative symbols count once", () => {
  const map = lldMap([
    { name: ".text", vma: 0x1000, size: 0x40, inputs: [{
      vma: 0x1000, size: 0x40, raw: V8_INPUT,
      symbols: [
        { vma: 0x1000, size: 0x10, name: "v8::AliasOne()" },
        { vma: 0x1000, size: 0x10, name: "v8::AliasOne()" },
        { vma: 0x1000, size: 0x10, name: "v8::AliasTwo()" },
        { vma: 0x1038, size: 0x20, name: "v8::OutOfBounds()" },
      ],
    }] },
    { name: ".tdata", vma: 0x3000, size: 0x10, inputs: [{
      vma: 0x3000, size: 0x10, raw: V8_INPUT,
      symbols: [{ vma: 0, size: 0x10, name: "v8::Tls()" }],
    }] },
  ]);
  const attribution = attributeLldMapText(map);
  const categories = categoryMap(attribution);
  assert.equal(categories.v8, 0x40 + 0x10, "folded aliases must not double count input bytes");
  assert.equal(attribution.diagnostics.folded.ranges, 1);
  assert.equal(attribution.diagnostics.folded.bytes, 0x10, "folded bytes are counted once");
  assert.ok(attribution.diagnostics.folded.duplicateRows >= 2);
  assert.equal(attribution.diagnostics.symbolAttributedBytes, 0x10 + 0x8 + 0x10);
  assert.equal(attribution.diagnostics.inputAttributedBytes, 0x28);
  assert.ok(attribution.diagnostics.clippedSymbolBytes > 0);
  assert.ok(attribution.diagnostics.warnings.some((warning) => warning.message.includes("outside its input section")));
  assert.equal(attribution.diagnostics.tlsRelativeSymbols, 1);
});

test("overlapping inputs become shared when owners differ and count once when equal", () => {
  const sharedMap = lldMap([
    { name: ".text", vma: 0x2000, size: 0x40, inputs: [
      { vma: 0x2000, size: 0x30, raw: V8_INPUT },
      { vma: 0x2010, size: 0x20, raw: REGISTRY("selectors") },
    ] },
  ]);
  const shared = attributeLldMapText(sharedMap);
  const categories = categoryMap(shared);
  assert.equal(categories.v8, 0x10);
  assert.equal(categories.shared, 0x20);
  assert.equal(categories.style, 0);
  assert.equal(categories.unknown, 0x10, "uncovered section tail is a section gap");
  assert.equal(shared.diagnostics.shared.bytes, 0x20);
  assert.ok(shared.diagnostics.shared.examples.length >= 1);

  const sameMap = lldMap([
    { name: ".text", vma: 0x2000, size: 0x40, inputs: [
      { vma: 0x2000, size: 0x30, raw: V8_INPUT },
      { vma: 0x2010, size: 0x20, raw: V8_INPUT },
    ] },
  ]);
  const same = attributeLldMapText(sameMap);
  assert.equal(categoryMap(same).v8, 0x30);
  assert.equal(categoryMap(same).shared, 0);
  assert.equal(categoryMap(same).unknown, 0x10);
  assert.equal(same.diagnostics.shared.bytes, 0);
});

test("ELF, PE and Mach-O containers translate map VMAs to file offsets", () => {
  const sectionsFor = (name, vma) => [
    { name, vma, size: 0x100, inputs: [{ vma, size: 0x100, raw: V8_INPUT }] },
  ];

  const pe = makePeBuffer();
  const peContainer = parseContainer(pe);
  assert.equal(peContainer.kind, "pe");
  assert.equal(peContainer.imageBase, 0x140000000);
  const peRva = attributeLldMapText(lldMap(sectionsFor(".text", 0x1000)), {
    container: peContainer,
    runtimeBytes: pe.length,
  });
  assert.equal(peRva.totalBytes, 0x400);
  assert.equal(peRva.addressSpaceOnly, false);
  assert.equal(peRva.containerKind, "pe");
  assert.equal(peRva.categories.v8, 0x100);
  assert.equal(peRva.categories.unknown, 0x300);
  assert.equal(peRva.diagnostics.unknown.reasons["unmapped-file"], 0x300);
  assert.equal(peRva.uncoveredBytes, 0x300);

  const peVa = attributeLldMapText(lldMap(sectionsFor(".text", 0x140001000)), {
    container: peContainer,
    runtimeBytes: pe.length,
  });
  assert.equal(peVa.categories.v8, 0x100);
  assert.equal(peVa.totalBytes, pe.length);

  const macho = makeMachOBuffer();
  const machoContainer = parseContainer(macho);
  assert.equal(machoContainer.kind, "macho");
  const machoAttr = attributeLldMapText(lldMap(sectionsFor("__TEXT,__text", 0x100000000)), {
    container: machoContainer,
    runtimeBytes: macho.length,
  });
  assert.equal(machoAttr.totalBytes, 0x400);
  assert.equal(machoAttr.categories.v8, 0x100);
  assert.equal(machoAttr.categories.unknown, 0x300);

  // Malformed and unsupported containers fail closed.
  assert.throws(() => parseContainer(Buffer.from("MZ")), (error) => error instanceof LedgerError && error.code === "BAD_CONTAINER");
  assert.throws(() => parseMachOContainer(Buffer.from([0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])), (error) => error instanceof LedgerError && error.code === "BAD_CONTAINER");
  const fakeElf = Buffer.alloc(64);
  fakeElf[0] = 0x7f; fakeElf[1] = 0x45; fakeElf[2] = 0x4c; fakeElf[3] = 0x46;
  fakeElf[4] = 2; fakeElf[5] = 1;
  assert.throws(() => parseElfContainer(fakeElf), (error) => error instanceof LedgerError && error.code === "BAD_CONTAINER");

  const fakeContainer = {
    kind: "elf", fileBytes: 0x100, imageEnd: 0x100, imageBase: 0,
    sections: [
      { name: ".text", aliases: [".text"], vma: 0x1000, fileOffset: 0x0, size: 0x20, fileSize: 0x20, nobits: false },
      { name: ".data", aliases: [".data"], vma: 0x2000, fileOffset: 0x20, size: 0x20, fileSize: 0x20, nobits: false },
    ],
  };
  assert.throws(() => attributeLldMapText(lldMap(sectionsFor(".missing", 0x1000)), {
    container: fakeContainer, runtimeBytes: 0x100,
  }), (error) => error instanceof LedgerError && error.code === "MAP_CONTAINER_MISMATCH");
  assert.throws(() => attributeLldMapText(lldMap([
    { name: ".text", vma: 0x1000, size: 0x20, inputs: [] },
    { name: ".data", vma: 0x3000, size: 0x20, inputs: [] },
  ]), { container: fakeContainer, runtimeBytes: 0x100 }), (error) => error instanceof LedgerError && error.code === "MAP_CONTAINER_MISMATCH");
  assert.throws(() => attributeLldMapText(lldMap(sectionsFor(".text", 0x1000)), {
    container: { ...fakeContainer, kind: "unknown", sections: [] }, runtimeBytes: 0x100,
  }), (error) => error instanceof LedgerError && error.code === "MAP_REQUIRES_CONTAINER");
});

test("malformed lld maps fail closed with specific errors", () => {
  const valid = lldMap([{ name: ".text", vma: 0x1000, size: 0x10, inputs: [{ vma: 0x1000, size: 0x10, raw: V8_INPUT }] }]);
  assert.ok(attributeLldMapText(valid).totalBytes === 0x10);
  assert.throws(() => attributeLldMapText(""), (error) => error instanceof LedgerError && error.code === "MALFORMED_MAP");
  assert.throws(() => attributeLldMapText("not a map\n"), (error) => error instanceof LedgerError && error.code === "UNSUPPORTED_MAP_FORMAT");
  assert.throws(() => attributeLldMapText("VMA LMA Size Align Out In Symbol\nabc\n"), (error) => error instanceof LedgerError && error.code === "MALFORMED_MAP");
  assert.throws(() => attributeLldMapText("VMA LMA Size Align Out In Symbol\n" + "z".repeat(49) + "\n"), (error) => error instanceof LedgerError && error.code === "MALFORMED_MAP");
  assert.throws(() => attributeLldMapText(
    "VMA LMA Size Align Out In Symbol\n" + valid.split("\n")[1] + "\n" + " ".repeat(49) + "    bad-line\n",
  ), (error) => error instanceof LedgerError && error.code === "MALFORMED_MAP");
  const symbolBeforeInput = [
    "             VMA              LMA     Size Align Out     In      Symbol",
    `${(0x1000).toString(16).padStart(16)} ${(0x1000).toString(16).padStart(16)} ${(0x10).toString(16).padStart(8)}     1 .text`,
    `${(0x1000).toString(16).padStart(16)} ${(0x1000).toString(16).padStart(16)} ${(0x10).toString(16).padStart(8)}     1                 v8::Foo`,
  ].join("\n");
  assert.throws(() => attributeLldMapText(symbolBeforeInput), (error) => error instanceof LedgerError && error.code === "MALFORMED_MAP");
  const badAlign = [
    "             VMA              LMA     Size Align Out     In      Symbol",
    `${(0x1000).toString(16).padStart(16)} ${(0x1000).toString(16).padStart(16)} ${(0x10).toString(16).padStart(8)}   bad .text`,
  ].join("\n");
  assert.throws(() => attributeLldMapText(badAlign), (error) => error instanceof LedgerError && error.code === "MALFORMED_MAP");
});

test("map CLI translates containers and fails closed on mismatch", async () => {
  const dir = makeTempDir();
  try {
    const pe = makePeBuffer();
    const pePath = path.join(dir, "pe.bin");
    fs.writeFileSync(pePath, pe);
    const mapPath = path.join(dir, "pe.map");
    fs.writeFileSync(mapPath, lldMap([
      { name: ".text", vma: 0x1000, size: 0x100, inputs: [{ vma: 0x1000, size: 0x100, raw: V8_INPUT }] },
    ]));
    const result = runLedger(["map", "--map", mapPath, "--runtime", pePath]);
    assert.equal(result.status, 0, result.stderr);
    const parsed = JSON.parse(result.stdout);
    assert.equal(parsed.kind, "ledger-map");
    assert.equal(parsed.attribution.containerKind, "pe");
    assert.equal(parsed.attribution.categories.v8, 0x100);
    assert.equal(parsed.attribution.totalBytes, pe.length);
    const outPath = path.join(dir, "out", "map.json");
    const outResult = runLedger(["map", "--map", mapPath, "--runtime", pePath, "--out", outPath]);
    assert.equal(outResult.status, 0);
    assert.deepEqual(JSON.parse(fs.readFileSync(outPath, "utf8")), JSON.parse(outResult.stdout));

    const badRuntime = path.join(dir, "not-a-container.bin");
    fs.writeFileSync(badRuntime, Buffer.alloc(128, 0x11));
    assertCliError(runLedger(["map", "--map", mapPath, "--runtime", badRuntime]), "MAP_REQUIRES_CONTAINER");
    assertCliError(runLedger(["map", "--map", path.join(dir, "missing.map"), "--runtime", pePath]), "MISSING_FILE");
    const badMap = path.join(dir, "bad.map");
    fs.writeFileSync(badMap, "wrong header\n");
    assertCliError(runLedger(["map", "--map", badMap, "--runtime", pePath]), "UNSUPPORTED_MAP_FORMAT");
    assert.equal(typeof attributeLldMapFile, "function");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
