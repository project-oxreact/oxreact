// SPDX-License-Identifier: MIT
// Input-to-frame latency while typing.
//
// Definition: for each keydown, the time from the main thread's receipt of the
// key event (OS or test control; InputTask::time) to the present of the first
// frame that contains the DOM change the key caused. The end point is the
// render thread's return from the surface present: the last point the runtime
// observes, before the compositor scans the frame out.
//
// Attribution, from the runtime's frame timeline (OXREACT_FRAME_TIMELINE):
// every input records `afterTick`, the last frame tick queued for the
// document before it. Inputs and ticks share the document's queue, so the
// document dispatches the key, its default action and its microtasks before
// it commits any later tick. A tick already queued can also drain the key
// in its batch. Only a document acknowledgement (`includedInTick`) proves
// that case. Otherwise require a later commit sequence. A valid run also needs
// that frame to have encoded new pixels (`rendered`). An effect the app defers
// past that commit (a timer, a later animation frame) is not attributed: the
// run is then invalid rather than optimistic.
//
// tests/excalidraw/src/typing-driver.mjs types TYPING_KEYS keys on
// typingSchedule()'s cadence (10 keys a second on average) into Excalidraw's
// text tool and into a plain <textarea> (tests/excalidraw/fixtures/typing-textarea),
// windowed on the hardware adapter in a private nested Hyprland at TYPING_REFRESH_HZ.
// `scripts/measure-excalidraw.sh --typing` writes tests/results/excalidraw/typing.json.

/**
 * p95 budget for every target: Excalidraw's 31.6 ms p95 over 300 keys on a
 * quiet machine (RX 9060 XT, RADV, 60 Hz, 2026-11-30), times 1.5, rounded
 * up to 5 ms: three 60 Hz refreshes.
 */
export const TYPING_P95_LIMIT_MS = 50;
export const TYPING_KEYS = 100;
/** Key-to-key gaps spread evenly over this range, 100 ms on average. */
export const TYPING_INTERVAL_MS = Object.freeze([70, 130]);
export const TYPING_HOLD_MS = 35;
export const TYPING_RUNS = 3;
export const TYPING_REFRESH_HZ = 60;
export const TYPING_TARGETS = Object.freeze(["excalidraw", "textarea"]);

/** The deterministic text a run types: lowercase words and spaces. */
export function typingText(count = TYPING_KEYS) {
  const words = "the quick brown fox jumps over the lazy dog ";
  return words.repeat(Math.ceil(count / words.length)).slice(0, count);
}

/**
 * When each keydown is sent, in ms after the first. The gaps follow a
 * golden-ratio sequence over TYPING_INTERVAL_MS: deterministic, uneven like
 * a typist's rhythm, and drifting across the frame cycle, so keys land at
 * every phase of it. A fixed 100 ms gap, six 60 Hz refreshes, would land
 * every key at the same phase and measure one point of the distribution.
 */
export function typingSchedule(count = TYPING_KEYS, [low, high] = TYPING_INTERVAL_MS) {
  const golden = (Math.sqrt(5) - 1) / 2;
  const offsets = [];
  let at = 0;
  for (let index = 0; index < count; index += 1) {
    offsets.push(Number(at.toFixed(3)));
    at += low + (high - low) * (((index + 1) * golden) % 1);
  }
  return offsets;
}

/** Nearest-rank percentile of `values` (p in 0..1), or null when empty. */
export function percentile(values, p) {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.max(1, Math.ceil(p * sorted.length));
  return sorted[rank - 1];
}

const ms = (ns) => Number((ns / 1e6).toFixed(3));

/**
 * Pairs each input of `kind` in a frame timeline with the first presented
 * frame committed after the document dispatched it.
 */
export function attributeInputs(timeline, { kind = "keydown" } = {}) {
  const frames = (timeline?.frames ?? []).filter(
    (frame) => frame.submitNs != null && frame.commitSequence != null,
  );
  const inputs = (timeline?.inputs ?? []).filter((input) => input.kind === kind);
  let next = 0;
  return inputs.map((input) => {
    // Inputs and frames are both in time order, and a later input can only
    // be presented by the same or a later frame.
    while (next < frames.length) {
      const candidate = frames[next];
      const sameBatch = Number.isSafeInteger(input.includedInTick)
        && input.includedInTick === input.afterTick
        && candidate.commitSequence === input.afterTick
        && Number.isSafeInteger(candidate.commitNs)
        && candidate.commitNs >= input.dispatchedNs
        && candidate.submitNs >= candidate.commitNs;
      if ((candidate.commitSequence > input.afterTick || sameBatch) && candidate.submitNs >= input.receivedNs) {
        break;
      }
      next += 1;
    }
    const frame = frames[next];
    const sample = {
      request: input.request,
      receivedNs: input.receivedNs,
      queueMs: ms(input.dispatchedNs - input.receivedNs),
    };
    if (!frame) return { ...sample, frame: null, latencyMs: null };
    return {
      ...sample,
      frame: {
        sequence: frame.sequence,
        commitSequence: frame.commitSequence,
        epoch: frame.epoch,
        rendered: frame.rendered === true,
      },
      latencyMs: ms(frame.submitNs - input.receivedNs),
      commitMs: frame.commitNs != null ? ms(frame.commitNs - input.dispatchedNs) : null,
      presentMs: frame.commitNs != null ? ms(frame.submitNs - frame.commitNs) : null,
    };
  });
}

/** p50, p95, max and mean of a list of milliseconds, rounded to 0.1 ms. */
export function latencyStats(values) {
  const round = (value) => (value == null ? null : Number(value.toFixed(1)));
  return {
    count: values.length,
    p50Ms: round(percentile(values, 0.5)),
    p95Ms: round(percentile(values, 0.95)),
    maxMs: round(values.length ? Math.max(...values) : null),
    meanMs: round(values.length ? values.reduce((sum, value) => sum + value, 0) / values.length : null),
  };
}

/**
 * Judges one typing run from its frame timeline. Valid only when the host saw
 * exactly the keys typed, the text arrived, and every key has a presented
 * frame with new pixels in one viewport.
 */
export function summarizeTypingRun(timeline, { typed, finalText = null } = {}) {
  const samples = attributeInputs(timeline);
  const reasons = [];
  if (samples.length !== typed.length) {
    reasons.push(`the host received ${samples.length} keydowns, not the ${typed.length} typed`);
  }
  if (finalText !== typed) {
    reasons.push(`the field holds ${JSON.stringify(finalText)}, not the typed text`);
  }
  const unattributed = samples.filter((sample) => sample.frame === null).length;
  if (unattributed > 0) reasons.push(`${unattributed} keys have no presented frame after them`);
  const unrendered = samples.filter((sample) => sample.frame && !sample.frame.rendered).length;
  if (unrendered > 0) {
    reasons.push(`${unrendered} keys were first presented by a frame without new pixels`);
  }
  const epochs = new Set(samples.filter((sample) => sample.frame).map((sample) => sample.frame.epoch));
  if (epochs.size > 1) reasons.push(`the viewport changed while typing (epochs ${[...epochs].join(", ")})`);
  const attributed = samples.filter((sample) => sample.latencyMs !== null);
  const stage = (name) => attributed.map((sample) => sample[name]).filter((value) => value != null);
  return {
    valid: reasons.length === 0,
    invalidReasons: reasons,
    adapter: timeline?.adapter ?? null,
    keys: samples.length,
    ...latencyStats(attributed.map((sample) => sample.latencyMs)),
    stages: {
      queue: latencyStats(stage("queueMs")),
      commit: latencyStats(stage("commitMs")),
      present: latencyStats(stage("presentMs")),
    },
    latenciesMs: attributed.map((sample) => sample.latencyMs),
  };
}

/**
 * Folds the runs of each target into the typing report. Each target's p95 is
 * taken over the keys of all its runs, and every run must be valid.
 */
export function formatTypingSeries(runsByTarget, { limitMs = TYPING_P95_LIMIT_MS, binary = null, runtime = null, cpuWeight = null } = {}) {
  const targets = {};
  for (const [target, runs] of Object.entries(runsByTarget)) {
    const pooled = runs.flatMap((run) => run.latenciesMs ?? []);
    const valid = runs.length > 0 && runs.every((run) => run.valid);
    const stats = latencyStats(pooled);
    targets[target] = {
      runs: runs.length,
      valid,
      invalidReasons: runs.flatMap((run, index) => run.invalidReasons.map((reason) => `run ${index + 1}: ${reason}`)),
      ...stats,
      passed: valid && stats.p95Ms !== null && stats.p95Ms <= limitMs,
      samples: runs.map((run, index) => ({ run: index + 1, ...run })),
    };
  }
  const all = Object.values(targets);
  const valid = all.length > 0 && all.every((target) => target.valid);
  return {
    status: "measured",
    definition:
      "main-thread receipt of a keydown to the return of the surface present of the first frame committed after the document dispatched it",
    keys: TYPING_KEYS,
    intervalMs: [...TYPING_INTERVAL_MS],
    holdMs: TYPING_HOLD_MS,
    refreshHz: TYPING_REFRESH_HZ,
    window: { width: 1280, height: 800, nested: "Hyprland headless output" },
    adapter: all.flatMap((target) => target.samples).find((run) => run.adapter)?.adapter ?? null,
    binary,
    runtime,
    cpuWeight,
    valid,
    limitP95Ms: limitMs,
    passed: valid && all.every((target) => target.passed),
    targets,
  };
}
