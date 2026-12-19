// SPDX-License-Identifier: MIT
// Negative compatibility and safety verification suite for M3/M8:
// - Wrong-runtime substitution rejections (V8 as compact, compact as V8,
//   SHA-256 mismatch, missing binary, bad descriptor engine/arch/schema)
// - Pack & trailer corruption rejections (truncated .oxpak, bad magic,
//   corrupted OXPACK trailer CRC32, corrupted document.bin)
// - Compact AOT manifest/bytecode rejections (mismatched engineBuild,
//   unsupported schema, wrong architecture, truncated .qbc bytecode,
//   stale source digest, missing manifest)
// - CLI --runtime compact wrong-runtime rejection when supported.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import {
  AOT_MANIFEST_PATH,
  AOT_PREFIX,
  DOCUMENT_PATH,
  appendPackWithTrailer,
  mutateOxpakEntries,
  parseOxpak,
  sha256Hex,
  validatePackAotStructure,
} from "./matrix-pack.mjs";
import {
  COMPACT_ABI_MARKER_PREFIX,
  REPO_ROOT,
  expectedRustArch,
  expectedRustOs,
  inspectOxreactCli,
  inspectRuntimeBinary,
  resolveDefaultOxreactBin,
  resolveDefaultRuntimeBin,
  runCommand,
  verifySelectedRuntime,
} from "./matrix-runtime.mjs";

const SYNTHETIC_COMPACT_DESCRIPTOR = Object.freeze({
  schema: 1,
  runtime: "compact",
  engine: "quickjs-ng",
  engineBuild: "quickjs-ng/0.18.0+rquickjs/0.15.0+synthetic-matrix-probe",
  compilerBuild: "oxreact-bytecode/0.6.1/1",
  bytecodeFormat: 29,
  arch: expectedRustArch(),
  os: expectedRustOs(),
  abi: process.platform === "win32" ? "msvc" : process.platform === "darwin" ? "apple" : "gnu",
  endian: "little",
  pointerBits: 64,
  jsValueBytes: 16,
  parser: true,
});

function writeMockRuntimeScript(dir, name, { descriptor = null, abiMarker = null, v8Marker = null, version = null } = {}) {
  const filePath = path.join(dir, name);
  const lines = [
    "// SPDX-License-Identifier: MIT",
    abiMarker ? `const _ABI = ${JSON.stringify(abiMarker)};` : "",
    v8Marker ? `const _V8 = ${JSON.stringify(v8Marker)};` : "",
    "const args = process.argv.slice(2);",
    descriptor !== null
      ? `if (args.includes("--aot-descriptor")) { console.log(${JSON.stringify(JSON.stringify(descriptor))}); process.exit(0); }`
      : `if (args.includes("--aot-descriptor")) { console.error("unknown flag --aot-descriptor"); process.exit(2); }`,
    version
      ? `if (args.includes("--version")) { console.log(${JSON.stringify(version)}); process.exit(0); }`
      : "",
    `if (args.includes("--help")) { console.log(${JSON.stringify(descriptor ? "--aot-descriptor --headless --trace --pack" : "--test-control --headless --screenshot")}); process.exit(0); }`,
    "process.exit(1);",
  ].filter(Boolean);
  fs.writeFileSync(filePath, `${lines.join("\n")}\n`, "utf8");
  return filePath;
}

/**
 * Runs the wrong-runtime substitution negative suite.
 */
export async function runWrongRuntimeNegatives({
  outDir,
  v8RuntimeBin = null,
  compactRuntimeBin = null,
  timeoutMs = 15_000,
} = {}) {
  const workDir = path.join(outDir, "wrong-runtime");
  fs.mkdirSync(workDir, { recursive: true });
  const cases = [];

  // Create synthetic compact and V8 stand-ins only when real binaries aren't supplied.
  const syntheticCompact = writeMockRuntimeScript(workDir, "mock-compact.mjs", {
    descriptor: SYNTHETIC_COMPACT_DESCRIPTOR,
    abiMarker: `${COMPACT_ABI_MARKER_PREFIX}${SYNTHETIC_COMPACT_DESCRIPTOR.engineBuild}`,
  });
  const syntheticV8 = writeMockRuntimeScript(workDir, "mock-v8.mjs", {
    descriptor: null,
    v8Marker: "v8::Isolate",
    version: "oxreact-runtime 0.6.1",
  });
  const badEngineDescriptor = writeMockRuntimeScript(workDir, "mock-bad-engine.mjs", {
    descriptor: { ...SYNTHETIC_COMPACT_DESCRIPTOR, engine: "v8", arch: "mips64", schema: 99 },
    abiMarker: `${COMPACT_ABI_MARKER_PREFIX}bad`,
  });

  const realV8Exists = v8RuntimeBin && fs.existsSync(v8RuntimeBin);
  const realCompactExists = compactRuntimeBin && fs.existsSync(compactRuntimeBin);

  // 1. V8 runtime supplied when compact is requested.
  {
    const targetPath = realV8Exists ? v8RuntimeBin : syntheticV8;
    const insp = await inspectRuntimeBinary(targetPath, { timeoutMs });
    const ver = verifySelectedRuntime(insp, { runtimeKind: "compact", variant: "C" });
    cases.push({
      id: "wrong-runtime-v8-as-compact",
      category: "wrong-runtime",
      source: realV8Exists ? "real-binary" : "synthetic-stand-in",
      binaryPath: targetPath,
      expectedRejected: true,
      actualRejected: !ver.valid,
      pass: !ver.valid && ver.errors.length > 0,
      errors: ver.errors,
      detectedKind: insp.detectedKind,
      detectedEngine: insp.detectedEngine,
      sha256: insp.sha256,
    });
  }

  // 2. Compact runtime supplied when V8 reference is requested.
  {
    const targetPath = realCompactExists ? compactRuntimeBin : syntheticCompact;
    const insp = await inspectRuntimeBinary(targetPath, { timeoutMs });
    const ver = verifySelectedRuntime(insp, { runtimeKind: "v8", variant: "A" });
    cases.push({
      id: "wrong-runtime-compact-as-v8",
      category: "wrong-runtime",
      source: realCompactExists ? "real-binary" : "synthetic-stand-in",
      binaryPath: targetPath,
      expectedRejected: true,
      actualRejected: !ver.valid,
      pass: !ver.valid && ver.errors.length > 0,
      errors: ver.errors,
      detectedKind: insp.detectedKind,
      detectedEngine: insp.detectedEngine,
      sha256: insp.sha256,
    });
  }

  // 3. Expected SHA-256 digest mismatch.
  {
    const targetPath = realV8Exists ? v8RuntimeBin : syntheticV8;
    const insp = await inspectRuntimeBinary(targetPath, { timeoutMs });
    const wrongDigest = "0".repeat(64);
    const ver = verifySelectedRuntime(insp, {
      runtimeKind: "v8",
      variant: "A",
      expectedRuntimeSha256: wrongDigest,
    });
    cases.push({
      id: "wrong-runtime-sha256-mismatch",
      category: "wrong-runtime",
      source: realV8Exists ? "real-binary" : "synthetic-stand-in",
      binaryPath: targetPath,
      expectedRejected: true,
      actualRejected: !ver.valid,
      pass: !ver.valid && ver.errors.some((e) => e.includes("SHA-256 mismatch")),
      errors: ver.errors,
      expectedSha256: wrongDigest,
      actualSha256: insp.sha256,
    });
  }

  // 4. Missing runtime binary.
  {
    const missingPath = path.join(workDir, "nonexistent-runtime-binary");
    const insp = await inspectRuntimeBinary(missingPath, { timeoutMs });
    const ver = verifySelectedRuntime(insp, { runtimeKind: "compact", variant: "C" });
    cases.push({
      id: "wrong-runtime-missing-binary",
      category: "wrong-runtime",
      source: "filesystem",
      binaryPath: missingPath,
      expectedRejected: true,
      actualRejected: !ver.valid,
      pass: !ver.valid && ver.errors.some((e) => e.includes("does not exist")),
      errors: ver.errors,
    });
  }

  // 5. Compact descriptor with wrong engine, schema, and architecture.
  {
    const insp = await inspectRuntimeBinary(badEngineDescriptor, { timeoutMs });
    const ver = verifySelectedRuntime(insp, { runtimeKind: "compact", variant: "C" });
    cases.push({
      id: "wrong-runtime-bad-descriptor",
      category: "wrong-runtime",
      source: "synthetic-stand-in",
      binaryPath: badEngineDescriptor,
      expectedRejected: true,
      actualRejected: !ver.valid,
      pass:
        !ver.valid &&
        ver.errors.some((e) => e.includes("schema")) &&
        ver.errors.some((e) => e.includes("Wrong engine")) &&
        ver.errors.some((e) => e.includes("Wrong architecture")),
      errors: ver.errors,
    });
  }

  // 6. Variant/runtimeKind contradiction (variant A with compact, variant C with v8).
  {
    const targetPath = realV8Exists ? v8RuntimeBin : syntheticV8;
    const insp = await inspectRuntimeBinary(targetPath, { timeoutMs });
    const ver = verifySelectedRuntime(insp, { runtimeKind: "v8", variant: "C" });
    cases.push({
      id: "wrong-runtime-variant-contradiction",
      category: "wrong-runtime",
      source: realV8Exists ? "real-binary" : "synthetic-stand-in",
      binaryPath: targetPath,
      expectedRejected: true,
      actualRejected: !ver.valid,
      pass: !ver.valid && ver.errors.some((e) => e.includes("Variant C requires")),
      errors: ver.errors,
    });
  }

  return cases;
}

/**
 * Creates a small isolated web fixture directory and packs it with `oxreact pack`
 * into `<workDir>/valid.oxpak`.
 */
async function createBaselinePack(workDir, oxreactBin, timeoutMs) {
  const webDir = path.join(workDir, "fixture-web");
  fs.mkdirSync(webDir, { recursive: true });
  fs.writeFileSync(
    path.join(webDir, "index.html"),
    '<!doctype html><html><head><meta charset="utf-8"><title>Matrix Negative Fixture</title></head>' +
      '<body><div id="root">ok</div><script type="module" src="/app.js"></script></body></html>\n',
    "utf8",
  );
  fs.writeFileSync(
    path.join(webDir, "app.js"),
    'export const value = 42;\ndocument.getElementById("root").textContent = "ready:" + value;\n',
    "utf8",
  );
  const validPackPath = path.join(workDir, "valid.oxpak");
  const aotDir = path.join(workDir, "aot-cache");
  fs.mkdirSync(aotDir, { recursive: true });
  const packRes = await runCommand(oxreactBin, ["pack", webDir, "--out", validPackPath], {
    timeoutMs,
    env: { ...process.env, OXREACT_AOT_DIR: aotDir },
  });
  if (packRes.code !== 0 || !fs.existsSync(validPackPath)) {
    throw new Error(`oxreact pack failed (exit ${packRes.code}): ${(packRes.stderr || packRes.stdout).trim()}`);
  }
  return { webDir, validPackPath };
}

function canonicalDescriptorOrder(d) {
  return {
    schema: d.schema,
    runtime: d.runtime,
    engine: d.engine,
    engineBuild: d.engineBuild,
    compilerBuild: d.compilerBuild,
    bytecodeFormat: d.bytecodeFormat,
    arch: d.arch,
    os: d.os,
    abi: d.abi,
    endian: d.endian,
    pointerBits: d.pointerBits,
    jsValueBytes: d.jsValueBytes,
    parser: d.parser,
  };
}

function makeAotManifest(descriptor, entryJsPath, sourceBytes, bytecodeBytes, overrides = {}) {
  const id = sha256Hex(Buffer.from(entryJsPath, "utf8"));
  const artifact = `${AOT_PREFIX}${id}.qbc`;
  const sourceSha256 = sha256Hex(sourceBytes);
  const bytecodeSha256 = sha256Hex(bytecodeBytes);
  // Matches crates/oxreact-compact/src/bytecode/format.rs::cache_key field order.
  const ordered = canonicalDescriptorOrder(descriptor);
  const cacheKey = sha256Hex(Buffer.from(JSON.stringify([ordered, entryJsPath, sourceSha256]), "utf8"));
  return {
    artifact,
    manifest: {
      schema: 1,
      descriptor: ordered,
      entryHtml: "/index.html",
      entryModules: [entryJsPath],
      capabilities: ["full-compact"],
      rootOwner: "react",
      fallback: "source-required",
      modules: [
        {
          id,
          url: entryJsPath,
          imports: [],
          artifact,
          sourceBytes: sourceBytes.length,
          sourceSha256,
          bytecodeBytes: bytecodeBytes.length,
          bytecodeSha256,
          cacheKey,
        },
      ],
      ...overrides,
    },
  };
}

/**
 * Runs pack corruption and AOT artifact incompatibility negatives against:
 * - `oxreact inspect --dump-pack --json`
 * - `oxreact-runtime` (V8) when available
 * - `oxreact-compact` (QuickJS-ng) when available
 * - `oxreact build --runtime compact` with wrong binary when supported
 */
export async function runCorruptionNegatives({
  outDir,
  oxreactBin = resolveDefaultOxreactBin(REPO_ROOT),
  v8RuntimeBin = resolveDefaultRuntimeBin("v8", REPO_ROOT),
  compactRuntimeBin = resolveDefaultRuntimeBin("compact", REPO_ROOT),
  gpuAdapter = "auto",
  timeoutMs = 20_000,
} = {}) {
  const workDir = path.join(outDir, "corruption");
  fs.mkdirSync(workDir, { recursive: true });
  const cases = [];

  const cliInfo = await inspectOxreactCli(oxreactBin, { timeoutMs });
  if (!cliInfo.exists) {
    return [
      {
        id: "corruption-suite-prerequisite",
        category: "corruption",
        pass: false,
        status: "blocked",
        reason: `oxreact CLI binary missing at ${oxreactBin}; cannot pack corruption fixtures`,
      },
    ];
  }

  const v8Info = await inspectRuntimeBinary(v8RuntimeBin, { timeoutMs });
  const compactInfo = await inspectRuntimeBinary(compactRuntimeBin, { timeoutMs });
  const hasRealV8 = v8Info.exists && v8Info.detectedKind === "v8";
  const hasRealCompact = compactInfo.exists && compactInfo.detectedKind === "compact";
  const baseDescriptor = compactInfo.descriptor ?? SYNTHETIC_COMPACT_DESCRIPTOR;

  const { webDir, validPackPath } = await createBaselinePack(workDir, oxreactBin, timeoutMs);
  const validPackBytes = fs.readFileSync(validPackPath);
  const parsedValid = parseOxpak(validPackBytes);
  const appJsEntry = parsedValid.entries.find((e) => e.path === "/app.js");
  const appJsBytes = appJsEntry ? appJsEntry.data : Buffer.from("export const value = 42;\n");

  const runInspect = async (filePath) => {
    const res = await runCommand(oxreactBin, ["inspect", "--dump-pack", filePath, "--json"], { timeoutMs });
    let json = null;
    if (res.code === 0 && res.stdout.trim()) {
      try {
        json = JSON.parse(res.stdout);
      } catch {
        // Leave null.
      }
    }
    return {
      code: res.code,
      timedOut: res.timedOut,
      rejected: !res.error && (res.code > 0 || json?.trailer?.crc_valid === false),
      stderr: (res.stderr || res.stdout).trim().slice(0, 400),
      json,
    };
  };

  const runV8RejectCheck = async (filePath) => {
    if (!hasRealV8) return { ran: false, reason: "V8 oxreact-runtime binary unavailable" };
    const shot = path.join(workDir, `${path.basename(filePath)}.v8.png`);
    const v8Args = [filePath, "--screenshot", "--out", shot];
    if (gpuAdapter && gpuAdapter !== "auto") v8Args.push("--gpu-adapter", gpuAdapter);
    const res = await runCommand(v8RuntimeBin, v8Args, {
      timeoutMs: Math.min(timeoutMs, 15_000),
      env: { ...process.env, XDG_DATA_HOME: workDir },
    });
    const diag = `${res.stderr}\n${res.stdout}`.trim();
    const isPackOrDocError = /PackError|DocumentError|invalid pack|CRC32|document header|trailer/i.test(diag);
    return {
      ran: true,
      code: res.code,
      timedOut: res.timedOut,
      rejected: !res.error && res.code > 0 && !fs.existsSync(shot) && isPackOrDocError,
      stderr: diag.slice(0, 400),
    };
  };

  const runCompactRejectCheck = async (filePath, expectedPattern = null) => {
    if (!hasRealCompact) return { ran: false, reason: "oxreact-compact binary unavailable" };
    const res = await runCommand(
      compactRuntimeBin,
      ["--headless", "--pack", filePath, "--eval", "1"],
      { timeoutMs: Math.min(timeoutMs, 15_000), env: { ...process.env, XDG_DATA_HOME: workDir } },
    );
    const diag = `${res.stderr}\n${res.stdout}`.trim();
    const matchesPattern = expectedPattern ? expectedPattern.test(diag) : true;
    return {
      ran: true,
      code: res.code,
      timedOut: res.timedOut,
      rejected: !res.error && res.code > 0 && matchesPattern,
      matchesPattern,
      stderr: diag.slice(0, 400),
    };
  };

  // --- Container corruption negatives ---

  // 1. Truncated .oxpak record
  {
    const badPath = path.join(workDir, "truncated.oxpak");
    fs.writeFileSync(badPath, validPackBytes.subarray(0, Math.max(40, Math.floor(validPackBytes.length / 2))));
    const inspect = await runInspect(badPath);
    const v8 = await runV8RejectCheck(badPath);
    const compact = await runCompactRejectCheck(badPath);
    const runtimeOk = (!v8.ran || v8.rejected) && (!compact.ran || compact.rejected);
    cases.push({
      id: "corrupt-truncated-oxpak",
      category: "corruption",
      artifact: badPath,
      expectedRejected: true,
      inspect,
      v8,
      compact,
      pass: inspect.rejected && runtimeOk,
    });
  }

  // 2. Corrupted .oxpak magic bytes
  {
    const badPath = path.join(workDir, "bad-magic.oxpak");
    const mutated = Buffer.from(validPackBytes);
    mutated[0] = 0x58; // 'X' instead of 'O'
    mutated[1] = 0x58;
    fs.writeFileSync(badPath, mutated);
    const inspect = await runInspect(badPath);
    const v8 = await runV8RejectCheck(badPath);
    const compact = await runCompactRejectCheck(badPath);
    const runtimeOk = (!v8.ran || v8.rejected) && (!compact.ran || compact.rejected);
    cases.push({
      id: "corrupt-bad-oxpak-magic",
      category: "corruption",
      artifact: badPath,
      expectedRejected: true,
      inspect,
      v8,
      compact,
      pass: inspect.rejected && runtimeOk,
    });
  }

  // 3. Corrupted appended binary trailer CRC32
  {
    const badPath = path.join(workDir, "bad-trailer-crc.bin");
    const fakeHost = Buffer.alloc(4096, 0x7f);
    const appended = appendPackWithTrailer(fakeHost, validPackBytes);
    // Flip a byte inside the appended pack payload so the trailer CRC32 mismatches.
    const flipIdx = 4096 + Math.min(validPackBytes.length - 1, 64);
    appended[flipIdx] ^= 0xff;
    fs.writeFileSync(badPath, appended);
    const inspect = await runInspect(badPath);
    const v8 = await runV8RejectCheck(badPath);
    const compact = await runCompactRejectCheck(badPath);
    const runtimeOk = (!v8.ran || v8.rejected) && (!compact.ran || compact.rejected);
    cases.push({
      id: "corrupt-appended-trailer-crc",
      category: "corruption",
      artifact: badPath,
      expectedRejected: true,
      inspect,
      v8,
      compact,
      pass: inspect.rejected && runtimeOk,
    });
  }

  // 4. Truncated / corrupted /__oxreact/document.bin inside a structurally valid .oxpak
  {
    const badPath = path.join(workDir, "corrupt-document-bin.oxpak");
    const mutated = mutateOxpakEntries(validPackBytes, (entries) => {
      entries.set(DOCUMENT_PATH, {
        path: DOCUMENT_PATH,
        mime: "application/octet-stream",
        data: Buffer.from("OXDOC\x00\x99\x99truncated", "binary"),
      });
    });
    fs.writeFileSync(badPath, mutated);
    const inspect = await runInspect(badPath);
    const v8 = await runV8RejectCheck(badPath);
    const compact = await runCompactRejectCheck(badPath);
    const runtimeOk = (!v8.ran || v8.rejected) && (!compact.ran || compact.rejected);
    cases.push({
      id: "corrupt-document-bin",
      category: "corruption",
      artifact: badPath,
      expectedRejected: true,
      inspect,
      v8,
      compact,
      pass: inspect.rejected && runtimeOk,
    });
  }

  // --- Compact AOT manifest & bytecode incompatibility negatives ---
  // Note: outer .oxpak MUST remain structurally valid (verified by `oxreact inspect`),
  // so rejection proves the AOT layer rejected the incompatible manifest/bytecode itself.
  const dummyQbc = Buffer.from([29, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);

  const aotNegativeSpecs = [
    {
      id: "aot-mismatched-engine-build",
      expectedPattern: /incompatible compact descriptor|engine/i,
      build: () => {
        const badDesc = { ...baseDescriptor, engineBuild: `${baseDescriptor.engineBuild}+MISMATCH` };
        const { artifact, manifest } = makeAotManifest(badDesc, "/app.js", appJsBytes, dummyQbc);
        return mutateOxpakEntries(validPackBytes, (entries) => {
          entries.set(AOT_MANIFEST_PATH, {
            path: AOT_MANIFEST_PATH,
            mime: "application/json",
            data: Buffer.from(JSON.stringify(manifest, null, 2)),
          });
          entries.set(artifact, { path: artifact, mime: "application/octet-stream", data: dummyQbc });
        });
      },
    },
    {
      id: "aot-unsupported-schema",
      expectedPattern: /unsupported compact schema|schema/i,
      build: () => {
        const { artifact, manifest } = makeAotManifest(baseDescriptor, "/app.js", appJsBytes, dummyQbc, {
          schema: 99,
        });
        return mutateOxpakEntries(validPackBytes, (entries) => {
          entries.set(AOT_MANIFEST_PATH, {
            path: AOT_MANIFEST_PATH,
            mime: "application/json",
            data: Buffer.from(JSON.stringify(manifest, null, 2)),
          });
          entries.set(artifact, { path: artifact, mime: "application/octet-stream", data: dummyQbc });
        });
      },
    },
    {
      id: "aot-wrong-architecture",
      expectedPattern: /incompatible compact descriptor|arch/i,
      build: () => {
        const wrongArch = baseDescriptor.arch === "x86_64" ? "aarch64" : "x86_64";
        const badDesc = { ...baseDescriptor, arch: wrongArch };
        const { artifact, manifest } = makeAotManifest(badDesc, "/app.js", appJsBytes, dummyQbc);
        return mutateOxpakEntries(validPackBytes, (entries) => {
          entries.set(AOT_MANIFEST_PATH, {
            path: AOT_MANIFEST_PATH,
            mime: "application/json",
            data: Buffer.from(JSON.stringify(manifest, null, 2)),
          });
          entries.set(artifact, { path: artifact, mime: "application/octet-stream", data: dummyQbc });
        });
      },
    },
    {
      id: "aot-truncated-bytecode",
      expectedPattern: /invalid compact bytecode|bytecode/i,
      build: () => {
        const { artifact, manifest } = makeAotManifest(baseDescriptor, "/app.js", appJsBytes, dummyQbc);
        return mutateOxpakEntries(validPackBytes, (entries) => {
          entries.set(AOT_MANIFEST_PATH, {
            path: AOT_MANIFEST_PATH,
            mime: "application/json",
            data: Buffer.from(JSON.stringify(manifest, null, 2)),
          });
          // Store truncated .qbc while manifest declares full bytecodeBytes/sha256.
          entries.set(artifact, { path: artifact, mime: "application/octet-stream", data: dummyQbc.subarray(0, 3) });
        });
      },
    },
    {
      id: "aot-stale-source-digest",
      expectedPattern: /stale compact source|source/i,
      build: () => {
        const { artifact, manifest } = makeAotManifest(baseDescriptor, "/app.js", appJsBytes, dummyQbc);
        return mutateOxpakEntries(validPackBytes, (entries) => {
          entries.set("/app.js", {
            path: "/app.js",
            mime: "text/javascript; charset=utf-8",
            data: Buffer.from('export const value = 999;\ndocument.getElementById("root").textContent = "tampered";\n'),
          });
          entries.set(AOT_MANIFEST_PATH, {
            path: AOT_MANIFEST_PATH,
            mime: "application/json",
            data: Buffer.from(JSON.stringify(manifest, null, 2)),
          });
          entries.set(artifact, { path: artifact, mime: "application/octet-stream", data: dummyQbc });
        });
      },
    },
    {
      id: "aot-missing-manifest",
      expectedPattern: /missing compact manifest/i,
      build: () =>
        mutateOxpakEntries(validPackBytes, (entries) => {
          entries.set(`${AOT_PREFIX}orphan.qbc`, {
            path: `${AOT_PREFIX}orphan.qbc`,
            mime: "application/octet-stream",
            data: dummyQbc,
          });
        }),
    },
  ];

  for (const spec of aotNegativeSpecs) {
    const packPath = path.join(workDir, `${spec.id}.oxpak`);
    const bytes = spec.build();
    fs.writeFileSync(packPath, bytes);
    let containerValid = false;
    try {
      const parsed = parseOxpak(bytes);
      containerValid = parsed.entryCount > 0;
    } catch {
      containerValid = false;
    }
    const inspect = await runInspect(packPath);
    const structural = validatePackAotStructure(bytes, baseDescriptor);
    const compact = await runCompactRejectCheck(packPath, spec.expectedPattern);
    const structuralRejected = !structural.valid && structural.errors.some((e) => spec.expectedPattern.test(e));
    const runtimeVerified = compact.ran ? compact.rejected : null;
    cases.push({
      id: spec.id,
      category: "aot-corruption",
      artifact: packPath,
      expectedRejected: true,
      outerOxpakValid: containerValid,
      inspect,
      structuralValidation: { rejected: !structural.valid, errors: structural.errors },
      compact,
      runtimeExecution: compact.ran ? "executed" : "not-run (oxreact-compact binary unavailable)",
      pass: containerValid && structuralRejected && (runtimeVerified === null || runtimeVerified === true),
    });
  }

  // --- CLI --runtime compact wrong-runtime rejection negative ---
  if (cliInfo.supportsCompactBuild && hasRealV8) {
    const outBin = path.join(workDir, "should-not-build-compact");
    const projectDir = path.join(workDir, "compact-project");
    const aotDir = path.join(workDir, "cli-compact-aot-cache");
    fs.mkdirSync(projectDir, { recursive: true });
    fs.mkdirSync(aotDir, { recursive: true });
    const res = await runCommand(
      oxreactBin,
      [
        "build",
        "--no-installer",
        "--skip-app-build",
        "--dist",
        webDir,
        "--runtime",
        "compact",
        "--out",
        outBin,
        projectDir,
      ],
      {
        timeoutMs,
        env: { ...process.env, OXREACT_COMPACT_BIN: v8RuntimeBin, OXREACT_AOT_DIR: aotDir },
      },
    );
    const diag = `${res.stderr}\n${res.stdout}`.trim();
    const rejected = !res.error && res.code > 0 && ![outBin, `${outBin}.app`, `${outBin}.exe`].some((file) => fs.existsSync(file));
    cases.push({
      id: "cli-compact-build-rejects-v8-runtime",
      category: "wrong-runtime",
      expectedRejected: true,
      actualRejected: rejected,
      code: res.code,
      stderr: diag.slice(0, 400),
      pass: rejected && /incompatible compact runtime|QuickJS-ng ABI/i.test(diag),
    });
  }

  return cases;
}

/**
 * Runs the combined negative verification suite (wrong-runtime + pack/AOT corruption).
 */
export async function runAllNegatives(options) {
  const wrongRuntime = await runWrongRuntimeNegatives(options);
  const corruption = await runCorruptionNegatives(options);
  const cases = [...wrongRuntime, ...corruption];
  const passed = cases.filter((c) => c.pass).length;
  const failed = cases.filter((c) => !c.pass && c.status !== "blocked").length;
  const blocked = cases.filter((c) => c.status === "blocked").length;
  const compactLiveCount = corruption.filter((c) => c.category === "aot-corruption" && c.compact?.ran).length;
  const aotTotal = corruption.filter((c) => c.category === "aot-corruption").length;
  const firstFailure = cases.find((c) => !c.pass) ?? null;

  return {
    lane: "negatives",
    status: blocked > 0 ? "blocked" : failed > 0 ? "failing" : "passing",
    total: cases.length,
    passed,
    failed,
    blocked,
    aotLiveRuntimeChecks: `${compactLiveCount}/${aotTotal}`,
    firstDivergence: firstFailure
      ? {
          lane: "negatives",
          operation: firstFailure.id,
          reason:
            firstFailure.reason ??
            firstFailure.errors?.[0] ??
            firstFailure.compact?.stderr ??
            firstFailure.v8?.stderr ??
            firstFailure.inspect?.stderr ??
            "negative check did not reject as required",
        }
      : null,
    cases,
  };
}
