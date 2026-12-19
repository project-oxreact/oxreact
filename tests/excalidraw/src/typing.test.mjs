// SPDX-License-Identifier: MIT
// Unit tests for typing-latency attribution and its report (no window required).

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";

import { typingDriverPath, typingFixtureDir } from "./measure.mjs";
import {
  TYPING_KEYS,
  TYPING_P95_LIMIT_MS,
  attributeInputs,
  formatTypingSeries,
  latencyStats,
  percentile,
  summarizeTypingRun,
  typingSchedule,
  typingText,
} from "./typing.mjs";

const ms = (value) => value * 1e6;

function frame(sequence, { commitSequence = sequence, commitMs, submitMs, rendered = true, epoch = 1 }) {
  return {
    sequence,
    epoch,
    vsyncNs: ms(sequence * 16),
    commitSequence,
    commitNs: commitMs == null ? null : ms(commitMs),
    submitNs: submitMs == null ? null : ms(submitMs),
    rendered,
  };
}

function key(request, { receivedMs, afterTick, kind = "keydown" }) {
  return { request, kind, receivedNs: ms(receivedMs), dispatchedNs: ms(receivedMs + 0.1), afterTick };
}

test("typingText is deterministic lowercase words of the requested length", () => {
  assert.equal(typingText(10), "the quick ");
  assert.equal(typingText().length, TYPING_KEYS);
  assert.match(typingText(), /^[a-z ]+$/);
  assert.equal(typingText(), typingText());
});

test("typingSchedule spreads keys over every phase of a 60 Hz refresh", () => {
  const schedule = typingSchedule();
  assert.equal(schedule.length, TYPING_KEYS);
  assert.equal(schedule[0], 0);
  const gaps = schedule.slice(1).map((at, index) => at - schedule[index]);
  assert.ok(gaps.every((gap) => gap >= 70 && gap <= 130), "every gap is within 70-130 ms");
  const mean = schedule.at(-1) / gaps.length;
  assert.ok(mean > 95 && mean < 105, `mean gap ${mean} ms`);
  assert.deepEqual(typingSchedule(), schedule, "the schedule is deterministic");
  // Each sixth of the frame cycle receives some keys.
  const period = 1000 / 60;
  const phases = new Set(schedule.map((at) => Math.floor(((at % period) / period) * 6)));
  assert.equal(phases.size, 6);
});

test("percentile is nearest-rank", () => {
  const values = Array.from({ length: 100 }, (_, index) => 100 - index);
  assert.equal(percentile(values, 0.5), 50);
  assert.equal(percentile(values, 0.95), 95);
  assert.equal(percentile(values, 1), 100);
  assert.equal(percentile([7], 0.95), 7);
  assert.equal(percentile([], 0.5), null);
  assert.deepEqual(latencyStats([10, 20, 30]), { count: 3, p50Ms: 20, p95Ms: 30, maxMs: 30, meanMs: 20 });
  assert.deepEqual(latencyStats([]), { count: 0, p50Ms: null, p95Ms: null, maxMs: null, meanMs: null });
});

test("attributeInputs pairs each keydown with the first presented frame committed after it", () => {
  const timeline = {
    frames: [
      frame(10, { commitMs: 161, submitMs: 174 }),
      // The key has no document acknowledgement for tick 11.
      frame(11, { commitMs: 177, submitMs: 190 }),
      // A latch that presented nothing.
      frame(12, { commitMs: 193, submitMs: null }),
      frame(13, { commitMs: 209, submitMs: 222 }),
      // The second key's commit landed after its own tick, reusing tick 14.
      frame(15, { commitSequence: 14, commitMs: 226, submitMs: 238 }),
      frame(16, { commitMs: 241, submitMs: 254, rendered: false }),
    ],
    inputs: [
      key(1, { receivedMs: 180, afterTick: 11 }),
      key(2, { receivedMs: 182, afterTick: 11, kind: "keyup" }),
      key(3, { receivedMs: 215, afterTick: 13 }),
      key(5, { receivedMs: 239, afterTick: 15 }),
      key(7, { receivedMs: 260, afterTick: 16 }),
    ],
  };
  const samples = attributeInputs(timeline);
  assert.equal(samples.length, 4, "only keydowns are attributed");
  assert.deepEqual(samples[0].frame, { sequence: 13, commitSequence: 13, epoch: 1, rendered: true });
  assert.equal(samples[0].latencyMs, 42);
  assert.equal(samples[0].queueMs, 0.1);
  assert.equal(samples[0].commitMs, 28.9);
  assert.equal(samples[0].presentMs, 13);
  assert.equal(samples[1].frame.sequence, 15);
  assert.equal(samples[1].latencyMs, 23);
  assert.equal(samples[2].frame.sequence, 16);
  assert.equal(samples[2].frame.rendered, false);
  assert.equal(samples[3].frame, null);
  assert.equal(samples[3].latencyMs, null);
  assert.deepEqual(attributeInputs(null), []);
});

test("only document-confirmed keys may use a commit from the already queued tick", () => {
  const first = key(1, { receivedMs: 100, afterTick: 7 });
  const second = key(2, { receivedMs: 101, afterTick: 7 });
  const frames = [
    frame(8, { commitSequence: 7, commitMs: 105, submitMs: 116 }),
    frame(9, { commitMs: 123, submitMs: 132 }),
  ];
  const times = (includedInTick) => attributeInputs({
    inputs: [{ ...first, includedInTick }, second], frames,
  }).map((s) => s.latencyMs);
  assert.deepEqual(times(undefined), [32, 31]);
  assert.deepEqual(times(6), [32, 31]);
  assert.deepEqual(times(7), [16, 31]);
  frames[0].rendered = false;
  assert.equal(summarizeTypingRun({ inputs: [{ ...first, includedInTick: 7 }], frames },
    { typed: "a", finalText: "a" }).valid, false);
  frames[0].commitNs = ms(99);
  assert.deepEqual(times(7), [32, 31]);
  frames[0].commitNs = null;
  assert.deepEqual(times(7), [32, 31]);
  frames[0].commitNs = ms(105);
  frames[0].submitNs = null;
  assert.deepEqual(times(7), [32, 31]);
});

function cleanTimeline(count, { latencyMs = 20, epoch = () => 1 } = {}) {
  const frames = [];
  const inputs = [];
  for (let index = 0; index < count; index += 1) {
    const at = 1000 + index * 100;
    inputs.push(key(index * 2 + 1, { receivedMs: at, afterTick: index * 10 }));
    inputs.push(key(index * 2 + 2, { receivedMs: at + 35, afterTick: index * 10, kind: "keyup" }));
    frames.push(frame(index * 10 + 1, { commitMs: at + 5, submitMs: at + latencyMs, epoch: epoch(index) }));
  }
  return { adapter: "Test GPU", frames, inputs };
}

test("summarizeTypingRun is valid only when every typed key reached the field and a new frame", () => {
  const typed = typingText(5);
  const run = summarizeTypingRun(cleanTimeline(5), { typed, finalText: typed });
  assert.equal(run.valid, true, run.invalidReasons.join("; "));
  assert.equal(run.keys, 5);
  assert.equal(run.p95Ms, 20);
  assert.equal(run.adapter, "Test GPU");
  assert.equal(run.stages.present.p50Ms, 15);
  assert.equal(run.latenciesMs.length, 5);

  const lost = summarizeTypingRun(cleanTimeline(4), { typed, finalText: typed.slice(0, 4) });
  assert.equal(lost.valid, false);
  assert.deepEqual(lost.invalidReasons, [
    "the host received 4 keydowns, not the 5 typed",
    `the field holds "the ", not the typed text`,
  ]);

  const resized = summarizeTypingRun(cleanTimeline(5, { epoch: (index) => (index < 3 ? 1 : 2) }), {
    typed,
    finalText: typed,
  });
  assert.deepEqual(resized.invalidReasons, ["the viewport changed while typing (epochs 1, 2)"]);

  const stale = cleanTimeline(5);
  stale.frames[4].rendered = false;
  const unrendered = summarizeTypingRun(stale, { typed, finalText: typed });
  assert.deepEqual(unrendered.invalidReasons, ["1 keys were first presented by a frame without new pixels"]);

  const unpresented = cleanTimeline(5);
  unpresented.frames.pop();
  const missing = summarizeTypingRun(unpresented, { typed, finalText: typed });
  assert.deepEqual(missing.invalidReasons, ["1 keys have no presented frame after them"]);
  assert.equal(missing.count, 4);

  assert.equal(summarizeTypingRun(null, { typed, finalText: null }).valid, false);
});

test("formatTypingSeries pools each target's runs and gates every target's p95", () => {
  const typed = typingText(5);
  const fast = summarizeTypingRun(cleanTimeline(5, { latencyMs: 16 }), { typed, finalText: typed });
  const slow = summarizeTypingRun(cleanTimeline(5, { latencyMs: 40 }), { typed, finalText: typed });
  const series = formatTypingSeries({ excalidraw: [fast, slow], textarea: [fast] }, { limitMs: 30 });
  assert.equal(series.status, "measured");
  assert.equal(series.targets.excalidraw.count, 10);
  assert.equal(series.targets.excalidraw.p50Ms, 16);
  assert.equal(series.targets.excalidraw.p95Ms, 40);
  assert.equal(series.targets.excalidraw.passed, false);
  assert.equal(series.targets.textarea.passed, true);
  assert.equal(series.passed, false);
  assert.equal(series.adapter, "Test GPU");
  assert.equal(formatTypingSeries({ textarea: [fast] }).limitP95Ms, TYPING_P95_LIMIT_MS);

  const broken = { ...slow, valid: false, invalidReasons: ["the run failed: timed out"] };
  const invalid = formatTypingSeries({ excalidraw: [fast, broken] }, { limitMs: 100 });
  assert.equal(invalid.valid, false);
  assert.equal(invalid.passed, false);
  assert.deepEqual(invalid.targets.excalidraw.invalidReasons, ["run 2: the run failed: timed out"]);
});

test("the typing driver and its textarea fixture exist", () => {
  assert.equal(fs.existsSync(typingDriverPath), true);
  assert.equal(fs.existsSync(`${typingFixtureDir}/index.html`), true);
});
