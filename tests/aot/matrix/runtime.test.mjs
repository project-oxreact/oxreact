// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  COMPACT_ABI_MARKER_PREFIX,
  REPO_ROOT,
  buildHarnessEnv,
  expectedRustArch,
  expectedRustOs,
  inspectRuntimeBinary,
  resolveDefaultRuntimeBin,
  verifySelectedRuntime,
} from "../../../scripts/aot/matrix-runtime.mjs";

function makeMock(dir, name, body) {
  const file = path.join(dir, name);
  fs.writeFileSync(file, `// SPDX-License-Identifier: MIT\n${body}\n`, "utf8");
  return file;
}

test("inspectRuntimeBinary and verifySelectedRuntime accept valid compact and reject wrong runtimes", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-rt-"));
  try {
    const desc = {
      schema: 1,
      runtime: "compact",
      engine: "quickjs-ng",
      engineBuild: "quickjs-ng/0.18.0+mock",
      arch: expectedRustArch(),
      os: expectedRustOs(),
      parser: true,
    };
    const compactMock = makeMock(
      dir,
      "compact.mjs",
      `
      const _abi = ${JSON.stringify(COMPACT_ABI_MARKER_PREFIX + desc.engineBuild)};
      const a = process.argv.slice(2);
      if (a.includes("--aot-descriptor")) { console.log(${JSON.stringify(JSON.stringify(desc))}); process.exit(0); }
      if (a.includes("--help")) { console.log("--aot-descriptor --headless --trace"); process.exit(0); }
      process.exit(1);
      `,
    );
    const v8Mock = makeMock(
      dir,
      "v8.mjs",
      `
      const _v8 = "v8::Isolate v8::internal::";
      const a = process.argv.slice(2);
      if (a.includes("--version")) { console.log("oxreact-runtime 0.6.1"); process.exit(0); }
      if (a.includes("--help")) { console.log("--test-control --headless --screenshot"); process.exit(0); }
      process.exit(2);
      `,
    );
    const contaminatedCompact = makeMock(
      dir,
      "contaminated.mjs",
      `
      const _abi = ${JSON.stringify(COMPACT_ABI_MARKER_PREFIX + desc.engineBuild)};
      const _leak = "v8::Isolate";
      const a = process.argv.slice(2);
      if (a.includes("--aot-descriptor")) { console.log(${JSON.stringify(JSON.stringify(desc))}); process.exit(0); }
      process.exit(1);
      `,
    );

    const compactInsp = await inspectRuntimeBinary(compactMock);
    assert.equal(compactInsp.detectedKind, "compact");
    assert.equal(compactInsp.detectedEngine, "quickjs-ng");
    assert.equal(compactInsp.protocols.aotDescriptor, true);

    const compactOk = verifySelectedRuntime(compactInsp, { runtimeKind: "compact", variant: "C" });
    assert.equal(compactOk.valid, true, compactOk.errors.join("; "));

    // Compact passed as V8 must fail closed.
    const compactAsV8 = verifySelectedRuntime(compactInsp, { runtimeKind: "v8", variant: "A" });
    assert.equal(compactAsV8.valid, false);
    assert.ok(compactAsV8.errors.some((e) => e.includes("Wrong runtime")));

    // V8 valid for V8/A, rejected for compact/C.
    const v8Insp = await inspectRuntimeBinary(v8Mock);
    assert.equal(v8Insp.detectedKind, "v8");
    assert.equal(verifySelectedRuntime(v8Insp, { runtimeKind: "v8", variant: "A" }).valid, true);
    const v8AsCompact = verifySelectedRuntime(v8Insp, { runtimeKind: "compact", variant: "C" });
    assert.equal(v8AsCompact.valid, false);
    assert.ok(v8AsCompact.errors.some((e) => e.includes("V8")));

    // Compact binary with V8 symbol leak must fail closed.
    const leakInsp = await inspectRuntimeBinary(contaminatedCompact);
    const leakVer = verifySelectedRuntime(leakInsp, { runtimeKind: "compact", variant: "C" });
    assert.equal(leakVer.valid, false);
    assert.ok(leakVer.errors.some((e) => e.includes("V8 symbols/markers")));

    // Expected SHA-256 verification.
    assert.equal(
      verifySelectedRuntime(compactInsp, {
        runtimeKind: "compact",
        variant: "C",
        expectedRuntimeSha256: compactInsp.sha256,
      }).valid,
      true,
    );
    const badHash = verifySelectedRuntime(compactInsp, {
      runtimeKind: "compact",
      variant: "C",
      expectedRuntimeSha256: "f".repeat(64),
    });
    assert.equal(badHash.valid, false);
    assert.ok(badHash.errors.some((e) => e.includes("SHA-256 mismatch")));

    // Variant contradiction (variant B with v8).
    const badVariant = verifySelectedRuntime(v8Insp, { runtimeKind: "v8", variant: "B" });
    assert.equal(badVariant.valid, false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("buildHarnessEnv pins output-specific OXREACT_AOT_DIR and prevents V8/compact env cross-leak", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-env-"));
  try {
    const aotDir = path.join(dir, "lane-out", "aot-cache");
    const compactEnv = buildHarnessEnv({
      oxreactBin: "/bin/oxreact",
      runtimeBin: "/bin/oxreact-compact",
      runtimeKind: "compact",
      gpuAdapter: "auto",
      lavapipe: false,
      aotDir,
    });
    assert.equal(compactEnv.OXREACT_AOT_DIR, path.resolve(aotDir));
    assert.equal(fs.existsSync(aotDir), true);
    assert.equal(compactEnv.OXREACT_COMPACT_BIN, path.resolve("/bin/oxreact-compact"));
    assert.equal(compactEnv.OXREACT_RUNTIME_BIN, undefined);
    const direct = buildHarnessEnv({
      runtimeBin: "/bin/oxreact-compact", runtimeKind: "compact", directRuntime: true,
      extra: { OXREACT_RUNTIME_BIN: "/bin/v8", OXREACT_COMPACT_CATALOG: "/some/catalog" },
    });
    assert.equal(direct.OXREACT_RUNTIME_BIN, compactEnv.OXREACT_COMPACT_BIN);
    assert.equal(direct.OXREACT_COMPACT_CATALOG, undefined);
    assert.throws(() => buildHarnessEnv({ runtimeKind: "compact", directRuntime: true }), /explicit runtime/);

    const v8Env = buildHarnessEnv({
      oxreactBin: "/bin/oxreact",
      runtimeBin: "/bin/oxreact-runtime",
      runtimeKind: "v8",
      gpuAdapter: "auto",
      lavapipe: false,
      aotDir,
    });
    assert.equal(v8Env.OXREACT_AOT_DIR, path.resolve(aotDir));
    assert.equal(v8Env.OXREACT_RUNTIME_BIN, path.resolve("/bin/oxreact-runtime"));
    assert.equal(v8Env.OXREACT_COMPACT_BIN, undefined);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("real built runtimes verify truthfully when present", async () => {
  const v8Bin = resolveDefaultRuntimeBin("v8", REPO_ROOT);
  if (fs.existsSync(v8Bin)) {
    const insp = await inspectRuntimeBinary(v8Bin);
    const okV8 = verifySelectedRuntime(insp, { runtimeKind: "v8", variant: "A" });
    assert.equal(okV8.valid, true, okV8.errors.join("; "));
    const rejectCompact = verifySelectedRuntime(insp, { runtimeKind: "compact", variant: "C" });
    assert.equal(rejectCompact.valid, false);
  }
  const compactBin = resolveDefaultRuntimeBin("compact", REPO_ROOT);
  if (fs.existsSync(compactBin)) {
    const insp = await inspectRuntimeBinary(compactBin);
    const okCompact = verifySelectedRuntime(insp, { runtimeKind: "compact", variant: "C" });
    assert.equal(okCompact.valid, true, okCompact.errors.join("; "));
    const rejectV8 = verifySelectedRuntime(insp, { runtimeKind: "v8", variant: "A" });
    assert.equal(rejectV8.valid, false);
  }
});
