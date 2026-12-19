// SPDX-License-Identifier: MIT
// Logical payloads issued by Oxreact from latch through presentation. This
// excludes row padding, GPU copies, readback and writes internal to Vello.
// Retain [count, bytes] in frame order so evaluate can check the report again.

import { isDeepStrictEqual } from "node:util";
import { attributeInputs } from "../../tests/excalidraw/src/typing.mjs";
import { summarizeDistribution } from "./benchmark-stats.mjs";

export const UPLOAD_SCOPE = "oxreact-wgpu-frame-payload-v1";

function validPair(pair) {
  if (!Array.isArray(pair) || pair.length !== 2) return false;
  const [count, bytes] = pair;
  return Number.isSafeInteger(count) && Number.isSafeInteger(bytes)
    && count >= 0 && bytes >= count && (count > 0 || bytes === 0);
}

function missing(reason) {
  return {
    scope: UPLOAD_SCOPE,
    explicitCountersAvailable: false,
    reason: `GPU upload evidence unavailable (${reason})`,
    uploadCountTotal: null,
    uploadBytesTotal: null,
    perFrameUploadCount: null,
    perFrameUploadBytes: null,
  };
}

function summarize(runs) {
  if (!runs.length || runs.some((run) => !Array.isArray(run) || !run.length || !run.every(validPair))) {
    return missing("expected count and bytes on every active frame");
  }
  const frames = runs.flat();
  const counts = frames.map(([count]) => count);
  const bytes = frames.map(([, size]) => size);
  const sum = (values) => values.reduce((a, b) => a + b, 0);
  const uploadCountTotal = sum(counts);
  const uploadBytesTotal = sum(bytes);
  if (!validPair([uploadCountTotal, uploadBytesTotal])) return missing("unsafe totals");
  return {
    scope: UPLOAD_SCOPE,
    explicitCountersAvailable: true,
    frameCount: frames.length,
    uploadCountTotal,
    uploadBytesTotal,
    perFrameUploadCount: summarizeDistribution(counts, { digits: 2 }),
    perFrameUploadBytes: summarizeDistribution(bytes, { digits: 0 }),
    runs,
  };
}

export function frameUploads(frames, dropped = 0) {
  if (dropped !== 0) return missing("timeline dropped samples");
  const pairs = frames.map((frame) => {
    if (!frame || typeof frame !== "object") return null;
    const flat = "gpuUploadCount" in frame || "gpuUploadBytes" in frame;
    const pair = flat ? [frame.gpuUploadCount, frame.gpuUploadBytes]
      : [frame.gpuUploads?.count, frame.gpuUploads?.bytes];
    if (flat && frame.gpuUploads !== undefined &&
        (frame.gpuUploads?.count !== pair[0] || frame.gpuUploads?.bytes !== pair[1])) return null;
    return pair;
  });
  return summarize([pairs]);
}

// One sample per distinct presented frame attributed to a keydown, even
// when the document processed several keys in the same tick. Exclude setup.
export function typingUploads(timeline, keys) {
  if (!Array.isArray(timeline?.frames) || !Array.isArray(timeline.inputs)
      || !timeline.frames.every((f) => f && Number.isSafeInteger(f.sequence))
      || !timeline.inputs.every((i) => i && typeof i.kind === "string")) {
    return missing("missing or malformed typing timeline");
  }
  const samples = attributeInputs(timeline);
  if (!samples.length || samples.length !== keys || samples.some((s) => !s.frame?.rendered)) {
    return missing("incomplete typing frame attribution");
  }
  const sequences = new Set(samples.map((s) => s.frame.sequence));
  const frames = timeline.frames.filter((f) => f.submitNs != null && sequences.has(f.sequence));
  if (frames.length !== sequences.size) return missing("ambiguous typing frame sequence");
  return frameUploads(frames, timeline.dropped);
}

// A missing driver field is allowed for older drivers. When supplied, it
// must match the runtime timeline independently read by the benchmark.
export function checkDriverUploads(measured, reported) {
  return reported === undefined || isDeepStrictEqual(measured, reported)
    ? measured : missing("driver summary disagrees with frame timeline");
}

export function poolUploads(samples) {
  if (samples.some((s) => !s.valid || !s.gpuUploads?.explicitCountersAvailable)) {
    return missing("one or more runs invalid or incomplete");
  }
  return summarize(samples.map((s) => s.gpuUploads.runs[0]));
}

export function validUploadReport(metrics, expectedRuns) {
  if (!metrics?.explicitCountersAvailable || !Array.isArray(metrics.runs)
      || metrics.runs.length !== expectedRuns) return false;
  return isDeepStrictEqual(metrics, summarize(metrics.runs));
}
