// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { runAllNegatives, runWrongRuntimeNegatives } from "../../../scripts/aot/matrix-negatives.mjs";
import { REPO_ROOT, resolveDefaultOxreactBin } from "../../../scripts/aot/matrix-runtime.mjs";

test("wrong-runtime negative suite rejects every substitution case", async () => {
  const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-wr-"));
  try {
    const cases = await runWrongRuntimeNegatives({ outDir });
    assert.ok(cases.length >= 6);
    for (const c of cases) {
      assert.equal(c.expectedRejected, true);
      assert.equal(c.actualRejected, true, `${c.id} was not rejected`);
      assert.equal(c.pass, true, `${c.id} failed: ${JSON.stringify(c)}`);
    }
  } finally {
    fs.rmSync(outDir, { recursive: true, force: true });
  }
});

test("full negative suite passes against real oxreact CLI and available runtimes", { timeout: 60_000 }, async (t) => {
  const oxreactBin = resolveDefaultOxreactBin(REPO_ROOT);
  if (!fs.existsSync(oxreactBin)) {
    t.skip(`oxreact CLI binary not built at ${oxreactBin}`);
    return;
  }
  const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-neg-"));
  try {
    const res = await runAllNegatives({ outDir, oxreactBin, timeoutMs: 25_000 });
    assert.equal(res.status, "passing", `negatives failed: ${JSON.stringify(res.firstDivergence)}`);
    assert.equal(res.failed, 0);
    assert.equal(res.blocked, 0);
    assert.ok(res.passed >= 16, `expected >= 16 negative checks, got ${res.passed}`);
    // Verify key M3/M8 negative IDs exist and pass.
    const ids = new Set(res.cases.map((c) => c.id));
    for (const req of [
      "wrong-runtime-v8-as-compact",
      "wrong-runtime-compact-as-v8",
      "wrong-runtime-sha256-mismatch",
      "corrupt-truncated-oxpak",
      "corrupt-bad-oxpak-magic",
      "corrupt-appended-trailer-crc",
      "corrupt-document-bin",
      "aot-mismatched-engine-build",
      "aot-unsupported-schema",
      "aot-wrong-architecture",
      "aot-truncated-bytecode",
      "aot-stale-source-digest",
      "aot-missing-manifest",
    ]) {
      assert.ok(ids.has(req), `missing negative case ${req}`);
      const found = res.cases.find((c) => c.id === req);
      assert.equal(found.pass, true, `${req} failed: ${JSON.stringify(found)}`);
    }
  } finally {
    fs.rmSync(outDir, { recursive: true, force: true });
  }
});
