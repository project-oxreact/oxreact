// SPDX-License-Identifier: MIT
// Schema validators for batch interaction traces (matching
// crates/oxreact-compact/src/desktop/trace.rs), interactive control traces
// (keyboard, IME, first-present), compact runtime descriptors, compact stdout
// payloads, versioned trace acceptance reports, and release-gate accessibility
// evidence.

export const TRACE_STEP_KEYS = Object.freeze([
  "eval",
  "click",
  "drag",
  "wheel",
  "resize",
  "wait",
  "screenshot",
  "a11y",
]);

export const INTERACTIVE_STEP_KEYS = Object.freeze([
  ...TRACE_STEP_KEYS,
  "key",
  "type",
  "ime",
  "firstPresent",
]);

const TRACE_STEP_KEY_SET = new Set(TRACE_STEP_KEYS);
const INTERACTIVE_STEP_KEY_SET = new Set(INTERACTIVE_STEP_KEYS);

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isFiniteNumber(value) {
  return typeof value === "number" && Number.isFinite(value);
}

function isNonNegativeInt(value) {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

function isPositiveInt(value) {
  return typeof value === "number" && Number.isInteger(value) && value >= 1;
}

/**
 * Validates one single-key trace step object.
 * By default (`allowInteractive = false`) enforces strict batch desktop/trace.rs
 * compatibility. Pass `{ allowInteractive: true }` for control-socket traces.
 */
export function validateTraceStep(step, index = 0, { allowInteractive = false } = {}) {
  if (!isPlainObject(step)) {
    return { valid: false, error: `step[${index}] must be a plain JSON object` };
  }
  const keys = Object.keys(step);
  if (keys.length !== 1) {
    return {
      valid: false,
      error: `step[${index}] must have exactly one key, got ${keys.length} (${keys.join(", ")})`,
    };
  }
  const kind = keys[0];
  const allowed = allowInteractive ? INTERACTIVE_STEP_KEY_SET : TRACE_STEP_KEY_SET;
  if (!allowed.has(kind)) {
    return {
      valid: false,
      error: `step[${index}] has unknown step key "${kind}" (allowed: ${Array.from(allowed).join(", ")})`,
    };
  }
  const value = step[kind];
  switch (kind) {
    case "eval":
      if (typeof value !== "string" || value.trim().length === 0) {
        return { valid: false, error: `step[${index}].eval must be a non-empty string` };
      }
      break;
    case "click":
      if (typeof value === "string") {
        if (value.trim().length === 0) {
          return { valid: false, error: `step[${index}].click selector must be non-empty` };
        }
      } else if (Array.isArray(value)) {
        if (value.length !== 2 || !isFiniteNumber(value[0]) || !isFiniteNumber(value[1])) {
          return {
            valid: false,
            error: `step[${index}].click coordinate target must be [x, y] finite numbers`,
          };
        }
      } else {
        return {
          valid: false,
          error: `step[${index}].click must be a CSS selector string or [x, y] tuple`,
        };
      }
      break;
    case "drag":
      if (
        !Array.isArray(value) ||
        value.length < 2 ||
        !value.every(
          (pt) => Array.isArray(pt) && pt.length === 2 && isFiniteNumber(pt[0]) && isFiniteNumber(pt[1]),
        )
      ) {
        return {
          valid: false,
          error: `step[${index}].drag must be an array of at least 2 [x, y] finite coordinate pairs`,
        };
      }
      break;
    case "wheel":
      if (!Array.isArray(value) || value.length !== 4 || !value.every(isFiniteNumber)) {
        return {
          valid: false,
          error: `step[${index}].wheel must be [x, y, deltaX, deltaY] finite numbers`,
        };
      }
      break;
    case "resize":
      if (
        !Array.isArray(value) ||
        value.length !== 2 ||
        !isPositiveInt(value[0]) ||
        !isPositiveInt(value[1]) ||
        value[0] > 16384 ||
        value[1] > 16384
      ) {
        return {
          valid: false,
          error: `step[${index}].resize must be [width, height] positive integers <= 16384`,
        };
      }
      break;
    case "wait":
      if (!isNonNegativeInt(value) || value > 60_000) {
        return {
          valid: false,
          error: `step[${index}].wait must be a non-negative integer <= 60000 ms`,
        };
      }
      break;
    case "screenshot":
      if (typeof value !== "string" || value.trim().length === 0) {
        return { valid: false, error: `step[${index}].screenshot must be a non-empty path string` };
      }
      break;
    case "a11y":
      if (value !== true) {
        return { valid: false, error: `step[${index}].a11y must be strictly true` };
      }
      break;
    case "key":
      if (typeof value === "string") {
        if (value.length === 0) {
          return { valid: false, error: `step[${index}].key must be non-empty` };
        }
      } else if (isPlainObject(value)) {
        if (typeof value.key !== "string" || value.key.length === 0) {
          return { valid: false, error: `step[${index}].key.key must be a non-empty string` };
        }
        for (const mod of ["shift", "ctrl", "alt", "meta"]) {
          if (value[mod] !== undefined && typeof value[mod] !== "boolean") {
            return { valid: false, error: `step[${index}].key.${mod} must be boolean` };
          }
        }
      } else {
        return { valid: false, error: `step[${index}].key must be a key string or { key, shift?, ctrl?, alt?, meta? }` };
      }
      break;
    case "type":
      if (typeof value !== "string" || value.length === 0) {
        return { valid: false, error: `step[${index}].type must be a non-empty string` };
      }
      break;
    case "ime":
      if (
        !isPlainObject(value) ||
        !["preedit", "commit", "end"].includes(value.kind) ||
        typeof value.text !== "string"
      ) {
        return {
          valid: false,
          error: `step[${index}].ime must be { kind: "preedit"|"commit"|"end", text: string }`,
        };
      }
      break;
    case "firstPresent":
      if (value !== true && !isPlainObject(value)) {
        return {
          valid: false,
          error: `step[${index}].firstPresent must be true or { label?, eval?, screenshot? }`,
        };
      }
      if (isPlainObject(value)) {
        if (value.eval !== undefined && (typeof value.eval !== "string" || !value.eval.trim())) {
          return { valid: false, error: `step[${index}].firstPresent.eval must be a non-empty string` };
        }
        if (value.screenshot !== undefined && (typeof value.screenshot !== "string" || !value.screenshot.trim())) {
          return { valid: false, error: `step[${index}].firstPresent.screenshot must be a non-empty string` };
        }
      }
      break;
  }
  return { valid: true, kind, value };
}

/**
 * Validates an entire trace step array.
 */
export function validateTraceSteps(steps, options = {}) {
  const errors = [];
  if (!Array.isArray(steps)) {
    return { valid: false, errors: ["trace must be a JSON array of single-key step objects"] };
  }
  if (steps.length === 0) {
    return { valid: false, errors: ["trace must contain at least one step"] };
  }
  for (let i = 0; i < steps.length; i++) {
    const check = validateTraceStep(steps[i], i, options);
    if (!check.valid) errors.push(check.error);
  }
  return { valid: errors.length === 0, errors };
}

/**
 * Validates `--aot-descriptor` JSON from a compact runtime binary.
 * Fails closed if the descriptor claims V8 or lacks required identity fields.
 */
export function validateCompactDescriptor(descriptor) {
  const errors = [];
  if (!isPlainObject(descriptor)) {
    return { valid: false, errors: ["compact --aot-descriptor must be a JSON object"] };
  }
  if (!isPositiveInt(descriptor.schema)) {
    errors.push(`descriptor.schema must be a positive integer, got ${JSON.stringify(descriptor.schema)}`);
  }
  if (typeof descriptor.engine !== "string" || descriptor.engine.trim().length === 0) {
    errors.push("descriptor.engine must be a non-empty string");
  } else if (descriptor.engine.toLowerCase().includes("v8")) {
    errors.push(`compact runtime descriptor illegally reports V8 engine: "${descriptor.engine}"`);
  }
  if (typeof descriptor.arch !== "string" || descriptor.arch.trim().length === 0) {
    errors.push("descriptor.arch must be a non-empty string");
  }
  if (typeof descriptor.os !== "string" || descriptor.os.trim().length === 0) {
    errors.push("descriptor.os must be a non-empty string");
  }
  if (descriptor.runtime !== undefined && descriptor.runtime !== "compact") {
    errors.push(`descriptor.runtime must be "compact", got ${JSON.stringify(descriptor.runtime)}`);
  }
  return { valid: errors.length === 0, errors };
}

/**
 * Validates the stdout JSON emitted by `oxreact-compact --headless --trace`.
 */
export function validateCompactTraceOutput(output, steps, { expectedMode = "auto" } = {}) {
  const errors = [];
  if (!isPlainObject(output)) {
    return { valid: false, errors: ["compact trace output must be a JSON object"] };
  }
  if (typeof output.engine !== "string" || output.engine.trim().length === 0) {
    errors.push("compact output missing non-empty engine string");
  } else if (output.engine.toLowerCase().includes("v8")) {
    errors.push(`compact output illegally reported V8 engine: "${output.engine}"`);
  }
  if (output.shutdown !== true) {
    errors.push(`compact output must report clean shutdown: true, got ${JSON.stringify(output.shutdown)}`);
  }
  if (output.descriptor !== undefined) {
    const descCheck = validateCompactDescriptor(output.descriptor);
    if (!descCheck.valid) {
      errors.push(...descCheck.errors.map((e) => `output.${e}`));
    } else if (output.engine && output.descriptor.engine !== output.engine) {
      errors.push(
        `engine mismatch between output.engine ("${output.engine}") and descriptor.engine ("${output.descriptor.engine}")`,
      );
    }
  }
  if (expectedMode === "source" && output.bytecodeManifest !== false) {
    errors.push(
      `expected source-only compact pack (bytecodeManifest=false), got ${JSON.stringify(output.bytecodeManifest)}`,
    );
  }
  if (expectedMode === "bytecode" && output.bytecodeManifest !== true) {
    errors.push(
      `expected bytecode compact pack (bytecodeManifest=true), got ${JSON.stringify(output.bytecodeManifest)}`,
    );
  }
  if (!Array.isArray(output.results)) {
    errors.push("compact output.results must be an array");
    return { valid: false, errors };
  }
  if (output.results.length !== steps.length) {
    errors.push(
      `ordered result length mismatch: expected ${steps.length} results matching steps, got ${output.results.length}`,
    );
    return { valid: false, errors };
  }
  for (let i = 0; i < steps.length; i++) {
    const kind = Object.keys(steps[i])[0];
    const res = output.results[i];
    if (kind === "a11y") {
      if (!Array.isArray(res)) {
        errors.push(`results[${i}] for a11y step must be an array, got ${typeof res}`);
      }
    } else if (kind !== "eval") {
      if (res !== null) {
        errors.push(
          `results[${i}] for command step "${kind}" must be null to preserve ordered alignment, got ${JSON.stringify(res)}`,
        );
      }
    }
  }
  return { valid: errors.length === 0, errors };
}

/**
 * Validates a saved acceptance report (report.json, schemaVersion: 1).
 */
export function validateAcceptanceReport(report) {
  const errors = [];
  if (!isPlainObject(report)) {
    return { valid: false, errors: ["report must be a JSON object"] };
  }
  if (report.schemaVersion !== 1) {
    errors.push(`unsupported schemaVersion: ${JSON.stringify(report.schemaVersion)} (expected 1)`);
  }
  if (typeof report.generatedAt !== "string" || Number.isNaN(Date.parse(report.generatedAt))) {
    errors.push("report.generatedAt must be a valid ISO-8601 timestamp");
  }
  if (!isPlainObject(report.viewport) || !isPositiveInt(report.viewport.width) || !isPositiveInt(report.viewport.height)) {
    errors.push("report.viewport must contain positive integer width and height");
  }
  if (!isPlainObject(report.fixtures) || Object.keys(report.fixtures).length === 0) {
    errors.push("report.fixtures must be a non-empty object");
  } else {
    for (const [fixtureId, entry] of Object.entries(report.fixtures)) {
      if (!isPlainObject(entry)) {
        errors.push(`fixtures.${fixtureId} must be an object`);
        continue;
      }
      if (typeof entry.pass !== "boolean") {
        errors.push(`fixtures.${fixtureId}.pass must be boolean`);
      }
      if (!isPlainObject(entry.runs) || Object.keys(entry.runs).length === 0) {
        errors.push(`fixtures.${fixtureId}.runs must contain at least one engine run`);
      } else {
        for (const [engineId, run] of Object.entries(entry.runs)) {
          if (!isPlainObject(run)) {
            errors.push(`fixtures.${fixtureId}.runs.${engineId} must be an object`);
            continue;
          }
          if (typeof run.pass !== "boolean") {
            errors.push(`fixtures.${fixtureId}.runs.${engineId}.pass must be boolean`);
          }
          if (typeof run.engine !== "string" || !run.engine) {
            errors.push(`fixtures.${fixtureId}.runs.${engineId}.engine must be a non-empty string`);
          }
          if (engineId === "compact" && run.engine.toLowerCase().includes("v8")) {
            errors.push(`fixtures.${fixtureId}.runs.compact illegally executed V8 engine`);
          }
        }
      }
    }
  }
  if (!isPlainObject(report.summary) || typeof report.summary.pass !== "boolean") {
    errors.push("report.summary must contain boolean pass");
  }
  if (report.accessibilityAndInput !== undefined) {
    const a11yRes = validateAccessibilityEvidence(report.accessibilityAndInput);
    if (!a11yRes.valid) {
      errors.push(...a11yRes.errors.map((e) => `accessibilityAndInput: ${e}`));
    }
  }
  return { valid: errors.length === 0, errors };
}

/**
 * Validates the standalone release-gate accessibility/input evidence file
 * (`accessibility.json`, consumed by `scripts/aot/release-gate.mjs --accessibility`).
 */
export function validateAccessibilityEvidence(doc) {
  const errors = [];
  if (!isPlainObject(doc)) {
    return { valid: false, errors: ["accessibility evidence must be a JSON object"] };
  }
  if (doc.schema !== "oxreact.aot.traces.accessibility.v1") {
    errors.push(`unexpected accessibility evidence schema: ${JSON.stringify(doc.schema)}`);
  }
  if (typeof doc.ok !== "boolean") {
    errors.push("accessibility evidence must include boolean ok");
  }
  if (!["passing", "failing", "blocked"].includes(doc.status)) {
    errors.push(`invalid status: ${JSON.stringify(doc.status)}`);
  }
  if (!["pass", "fail", "blocked"].includes(doc.verdict)) {
    errors.push(`invalid verdict: ${JSON.stringify(doc.verdict)}`);
  }
  if (!isPlainObject(doc.categories)) {
    errors.push("accessibility evidence must include categories map");
  } else {
    const statuses = Object.values(doc.categories).map((c) => c?.status);
    const hasFail = statuses.includes("fail");
    const hasBlocked = statuses.includes("blocked");
    if (doc.ok === true && (doc.verdict !== "pass" || doc.status !== "passing" || hasFail || hasBlocked)) {
      errors.push("inconsistent pass claim: ok=true requires verdict=pass, status=passing, and zero failed/blocked categories");
    }
    if (hasFail && doc.verdict !== "fail") {
      errors.push(`category failure present but verdict is "${doc.verdict}" (expected "fail")`);
    }
    if (!hasFail && hasBlocked && doc.verdict !== "blocked") {
      errors.push(`category blocked present but verdict is "${doc.verdict}" (expected "blocked")`);
    }
  }
  if (!Array.isArray(doc.unsupportedCapabilities)) {
    errors.push("unsupportedCapabilities must be an array");
  }
  return { valid: errors.length === 0, errors };
}
