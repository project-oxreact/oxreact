// SPDX-License-Identifier: MIT
// Scale smoke tests for the real build/pack/runtime pipeline:
// 1. apps/counter: `oxreact build` with real oxreact-runtime + headless screenshot.
// 2. vendor/excalidraw: release build -> `oxreact pack` -> `oxreact inspect` -> headless oxreact-runtime
//    (gated on the vendor/excalidraw submodule being checked out).

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runCounterBuildSmoke } from "./counter-build.mjs";
import { isExcalidrawSubmodulePresent, runExcalidrawPackSmoke } from "./excalidraw-pack.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");
const oxreactBin = process.env.OXREACT_BIN || path.join(repoRoot, "target/debug/oxreact");
const runtimeBin = process.env.OXREACT_RUNTIME_BIN || path.join(repoRoot, "target/debug/oxreact-runtime");
const gpuEnabled = process.env.OXREACT_GPU_TESTS === "1";

test("apps/counter oxreact build end-to-end with real oxreact-runtime", (t) => {
  if (!fs.existsSync(oxreactBin) || !fs.existsSync(runtimeBin)) {
    t.skip("requires built target/debug/oxreact and target/debug/oxreact-runtime");
    return;
  }
  const report = runCounterBuildSmoke({
    oxreactBin,
    runtimeBin,
    skipScreenshot: !gpuEnabled,
  });
  assert.ok(report.binaryBytes > report.packBytes);
  if (gpuEnabled) {
    assert.equal(report.screenshot.width, 800);
    assert.equal(report.screenshot.height, 600);
    assert.ok(report.screenshot.maxDelta <= 2);
  }
});

test("Excalidraw v0.18.1 release build, oxreact pack, oxreact inspect, and headless oxreact-runtime startup", (t) => {
  if (!isExcalidrawSubmodulePresent()) {
    t.skip("vendor/excalidraw submodule is not checked out");
    return;
  }
  if (!fs.existsSync(oxreactBin)) {
    t.skip("requires built target/debug/oxreact");
    return;
  }
  const skipScreenshot = !gpuEnabled || !fs.existsSync(runtimeBin);
  const hasBuiltExcalidraw = fs.existsSync(
    path.join(repoRoot, "vendor/excalidraw/excalidraw-app/build/index.html"),
  );
  const report = runExcalidrawPackSmoke({
    oxreactBin,
    runtimeBin,
    skipAppBuild: hasBuiltExcalidraw && process.env.OXREACT_EXCALIDRAW_REBUILD !== "1",
    skipScreenshot,
  });
  assert.equal(report.skipped, false);
  assert.equal(report.inlineStyles, 2);
  assert.equal(report.scripts, 7);
  assert.ok(report.packBytes > 10 * 1024 * 1024, "expected >10 MiB Excalidraw pack");
  if (!skipScreenshot) {
    assert.equal(report.headless.width, 1280);
    assert.equal(report.headless.height, 800);
  }
});
