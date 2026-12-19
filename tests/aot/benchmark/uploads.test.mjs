// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { frameUploads, poolUploads, typingUploads, validUploadReport } from "../../../scripts/aot/benchmark-uploads.mjs";
import { extractFrameMetricsFromTimeline, runInterleavedPan, runInterleavedTyping } from "../../../scripts/aot/benchmark-workloads.mjs";

const pair = (gpuUploadCount, gpuUploadBytes) => ({ gpuUploadCount, gpuUploadBytes });

test("missing, partial, dropped, malformed and unsafe counters never become a measured zero", () => {
  const zero = frameUploads([pair(0, 0)]);
  assert.equal(zero.explicitCountersAvailable, true);
  assert.equal(zero.uploadCountTotal, 0);
  assert.equal(zero.uploadBytesTotal, 0);
  assert.equal(frameUploads([{ gpuUploads: { count: 2, bytes: 16 } }]).uploadBytesTotal, 16);
  const good = pair(1, 16);
  for (const invalid of [
    {}, null, pair(1), pair(undefined, 8), pair("2", 5), pair(0, 7), pair(1, 0), pair(3, 2),
    pair(1.5, 10), pair(1, -1), pair(-1, 0), pair(1, 1.5), pair(1, NaN), pair(1, Infinity),
    pair(1, Number.MAX_SAFE_INTEGER + 1), pair(1, Number.MAX_SAFE_INTEGER),
    { ...good, gpuUploads: { count: 1, bytes: 2 } }, { gpuUploadCount: 1, gpuUploads: { bytes: 8 } },
  ]) {
    const metrics = frameUploads([good, invalid]);
    assert.equal(metrics.explicitCountersAvailable, false);
    assert.equal(metrics.uploadCountTotal, null);
    assert.equal(metrics.uploadBytesTotal, null);
  }
  assert.equal(frameUploads([]).explicitCountersAvailable, false);
  assert.equal(frameUploads([good], 1).explicitCountersAvailable, false);
  const partial = poolUploads([{ valid: true, gpuUploads: zero }, { valid: true }]);
  assert.equal(partial.explicitCountersAvailable, false);
  assert.equal(validUploadReport(partial, 2), false);
});

function typingTrace() {
  return {
    inputs: [1, 2, 5].map((receivedNs) => ({
      kind: "keydown", receivedNs, dispatchedNs: receivedNs, afterTick: receivedNs < 5 ? 1 : 3,
    })),
    frames: [1, 2, 3, 4].map((sequence) => ({
      sequence, commitSequence: sequence, submitNs: sequence * 2, rendered: true, epoch: 1,
      ...pair(sequence, sequence * 8),
    })),
    dropped: 0,
  };
}

test("typing counts distinct attributed frames once and rejects missing evidence", () => {
  const timeline = typingTrace();
  assert.deepEqual(typingUploads(timeline, 3).runs, [[[2, 16], [4, 32]]]);
  assert.equal(typingUploads(timeline, 2).explicitCountersAvailable, false);
  assert.equal(typingUploads(null, 3).explicitCountersAvailable, false);
  assert.equal(typingUploads({ ...timeline, dropped: 2 }, 3).explicitCountersAvailable, false);
  timeline.frames[3].gpuUploadBytes = null;
  assert.equal(typingUploads(timeline, 3).explicitCountersAvailable, false);
  timeline.frames.pop();
  assert.equal(typingUploads(timeline, 3).explicitCountersAvailable, false);
});

test("pan counts attempts in the wheel window even without present and rejects inconsistent summaries", () => {
  const timeline = {
    wheelNs: [1],
    frames: [
      { vsyncNs: 0 },
      { vsyncNs: 1, submitNs: null, ...pair(3, 123) },
      { vsyncNs: 4_999_999_999, ...pair(0, 0) },
      { vsyncNs: 5_000_000_001 },
    ],
  };
  const metrics = extractFrameMetricsFromTimeline(timeline);
  assert.deepEqual(metrics.gpuUploads.runs, [[[3, 123], [0, 0]]]);
  const invalid = extractFrameMetricsFromTimeline(timeline, { valid: true, gpuUploads: frameUploads([pair(1, 1)]) });
  assert.equal(invalid.gpuUploads.explicitCountersAvailable, false);
  assert.match(invalid.missingEvidence[0], /disagrees/);
});

test("interleaved workloads pool every run, separate roles and report partial telemetry", async (t) => {
  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-uploads-"));
  t.after(() => fs.rmSync(workDir, { recursive: true, force: true }));
  const artifacts = { baseline: { resolvedPath: "v8" }, candidate: { resolvedPath: "compact" } };
  const options = { artifacts, workDir, runs: 2 };
  const record = (runDir, timeline, summary) => {
    fs.mkdirSync(runDir, { recursive: true });
    const timelinePath = path.join(runDir, "timeline.json");
    fs.writeFileSync(timelinePath, JSON.stringify(timeline));
    return { summary: { valid: true, ...summary }, timelinePath };
  };
  const pan = await runInterleavedPan({
    ...options, panHz: 180,
    driverRunner: async (cmd, { runDir }) => {
      const n = runDir.endsWith("2-candidate") ? 9 : 1;
      const frames = [{ vsyncNs: 1, ...pair(0, 0) }, { vsyncNs: 4e9, ...pair(n, n * 64) }];
      return record(runDir, { frames, wheelNs: [1] }, { targetHz: 60, slots: 300, gpuUploads: frameUploads(frames) });
    },
  });
  assert.deepEqual(pan.missingEvidence, []);
  assert.equal(pan.candidate.gpuUploads.uploadCountTotal, 10);
  assert.equal(pan.candidate.gpuUploads.uploadBytesTotal, 640);
  assert.equal(pan.candidate.gpuUploads.perFrameUploadCount.n, 4);
  assert.equal(pan.baseline.gpuUploads.uploadCountTotal, 2);
  const typing = await runInterleavedTyping({
    ...options, textareaPackPath: "unused",
    driverRunner: async (cmd, { runDir }) => {
      const timeline = typingTrace();
      const gpuUploads = typingUploads(timeline, 3);
      if (cmd[2] === "textarea" && runDir.endsWith("2-candidate")) timeline.dropped = 1;
      return record(runDir, timeline, { gpuUploads, count: 3, latenciesMs: [3, 2, 3] });
    },
  });
  assert.equal(typing.candidate.targets.excalidraw.gpuUploads.uploadBytesTotal, 96);
  assert.equal(typing.baseline.targets.textarea.gpuUploads.uploadCountTotal, 12);
  assert.equal(typing.candidate.targets.textarea.gpuUploads.explicitCountersAvailable, false);
  assert.match(typing.missingEvidence.join(" "), /textarea candidate run 2/);
});
