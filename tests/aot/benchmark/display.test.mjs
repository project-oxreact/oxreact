// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { displayLaunch, nativeRefresh } from "../../../scripts/aot/benchmark-display.mjs";

test("native desktop drivers use inherited pipes only for compact", () => {
  for (const platform of ["darwin", "win32"]) {
    for (const runtime of ["v8", "compact"]) {
      for (const headless of [true, false]) {
        assert.deepEqual(displayLaunch(runtime, headless, platform), {
          direct: true, checkRefresh: !headless, stdio: runtime === "compact",
        });
      }
    }
  }
  assert.deepEqual(displayLaunch("compact", false, "linux"), {
    direct: false, checkRefresh: false, stdio: false,
  });
  assert.equal(displayLaunch("v8", true, "linux").direct, true);
});

test("native comparisons require a measured matching monitor mode", () => {
  const log = "oxreact-display 59940 mHz\r\n";
  assert.equal(nativeRefresh("init\n" + log, 60), 59940);
  assert.equal(nativeRefresh("oxreact-display 144000 mHz\n"), 144000);
  assert.throws(() => nativeRefresh(log, 180), /expected 180 Hz/);
  for (const bad of ["", log + log, "oxreact-display 0 mHz", "oxreact-display nan mHz"]) {
    assert.throws(() => nativeRefresh(bad, 60));
  }
});

test("a native mode change prevents an otherwise successful startup comparison", async () => {
  const { runInterleavedStartup } = await import("../../../scripts/aot/benchmark-workloads.mjs");
  const result = await runInterleavedStartup({
    cacheState: "cold", pairs: 3, order: "ab-ba",
    artifacts: { baseline: { hz: 59940 }, candidate: { hz: 60000 } },
    runner: async ({ artifact }) => ({
      monitorMillihertz: artifact.hz, valid: true, launchAssertionPassed: true, phases: { startup: 100 },
      firstPresentedFrameMs: 100, processMs: 120, peakProcessTreeRssBytes: 4096,
    }),
  });
  assert.deepEqual(result.missingEvidence, ["native monitor refresh changed between startup samples"]);
});
