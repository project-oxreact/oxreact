#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Smoke and negative tests for the paired V8 reference and experimental
// compact runtime. Positive cases exercise the real executable descriptors,
// source packs, bytecode packs (counter React interactions), and screenshots;
// negative cases feed malformed or corrupt packs and arguments and require a
// clean nonzero rejection without a crash or hang. Disposable fixtures live in
// a temporary workspace and are never written back into the repository.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  SCHEMA,
  assertOutputFile,
  commandLine,
  createTempWorkspace,
  excerpt,
  executableSuffix,
  fileDigest,
  hostPlatformId,
  inspectPng,
  isCleanRejection,
  parseArgs,
  readJsonFile,
  repoRoot,
  resolveBinaryPath,
  resolveExistingFile,
  runProcess,
  sha256File,
  usageLine,
  validateDescriptor,
  writeJsonAtomic,
} from "./release-lib.mjs";

const CLI_SPEC = {
  compact: { type: "string", required: true },
  reference: { type: "string", required: true },
  out: { type: "string", required: true },
  fixtures: { type: "string" },
  "source-pack": { type: "string" },
  "bytecode-pack": { type: "string" },
  "counter-source-pack": { type: "string" },
  "expected-version": { type: "string" },
  timeout: { type: "number" },
  "gpu-adapter": { type: "string" },
  "no-gpu": { type: "boolean" },
  "work-dir": { type: "string" },
  "keep-work": { type: "boolean" },
};

function resolveInput(baseDir, candidate) {
  if (!candidate) return null;
  const resolved = path.isAbsolute(candidate) ? candidate : path.resolve(baseDir, candidate);
  return fs.existsSync(resolved) ? resolved : null;
}

function parseSingleJson(stdout) {
  const text = stdout.trim();
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new Error(`stdout is not a single JSON object: ${error.message}; first bytes: ${excerpt(text, 400)}`);
  }
}

function resultBase(id, kind, required, command, args, extra = {}) {
  return {
    id,
    kind,
    required,
    status: "fail",
    passed: false,
    skipped: false,
    durationMs: 0,
    command: commandLine(command, args),
    exitCode: null,
    signal: null,
    timedOut: false,
    expectation: extra.expectation ?? null,
    detail: null,
    observed: null,
    stdout: "",
    stderr: "",
  };
}

function finishCase(entry, result, outcome) {
  entry.durationMs = Math.round(result.durationMs);
  entry.exitCode = result.status;
  entry.signal = result.signal;
  entry.timedOut = result.timedOut;
  entry.stdout = excerpt(result.stdout, 4096);
  entry.stderr = excerpt(result.stderr, 4096);
  entry.status = outcome.skipped ? "skipped" : outcome.pass ? "pass" : "fail";
  entry.passed = outcome.pass === true;
  entry.skipped = outcome.skipped === true;
  entry.detail = outcome.detail ?? null;
  entry.observed = outcome.observed ?? null;
  return entry;
}

export async function runSmoke({
  compact,
  reference,
  out,
  fixtures,
  sourcePack,
  bytecodePack,
  counterSourcePack,
  expectedVersion,
  timeoutMs = 60_000,
  gpuAdapter = process.env.OXREACT_GPU_ADAPTER || "auto",
  noGpu = false,
  workDir,
  keepWork = false,
  platform,
  generatedAt = new Date().toISOString(),
}) {
  const errors = [];
  const cases = [];
  const hostPlatform = hostPlatformId();
  if (platform && platform !== hostPlatform) {
    errors.push(`platform label ${platform} does not match host ${hostPlatform}`);
  }

  const compactPath = resolveBinaryPath(compact);
  const referencePath = resolveBinaryPath(reference);

  let fixtureInfo = null;
  let fixtureBase = repoRoot;
  if (fixtures) {
    const fixturePath = resolveExistingFile(fixtures, "fixture report");
    fixtureInfo = readJsonFile(fixturePath);
    fixtureBase = path.dirname(fixturePath);
    if (fixtureInfo.schema !== SCHEMA.fixtures) {
      throw new Error(`${fixturePath}: expected schema ${SCHEMA.fixtures}, got ${JSON.stringify(fixtureInfo.schema)}`);
    }
    if (!fixtureInfo.ok || !fixtureInfo.packs) {
      throw new Error(`${fixturePath}: fixture report is not ok`);
    }
  }
  const resolvePack = (explicit, fixtureCandidate) => {
    if (explicit) {
      const resolved = path.resolve(explicit);
      if (!fs.existsSync(resolved)) {
        errors.push(`pack not found: ${resolved}`);
        return null;
      }
      return resolved;
    }
    const fromFixture = resolveInput(fixtureBase, fixtureCandidate);
    if (fixtureCandidate && !fromFixture) errors.push(`fixture pack not found: ${fixtureCandidate}`);
    return fromFixture;
  };
  const previousPack = resolvePack(sourcePack, fixtureInfo?.packs?.previous?.path);
  const nextPack = resolvePack(null, fixtureInfo?.packs?.next?.path);
  const bytecode = resolvePack(bytecodePack, fixtureInfo?.packs?.counterBytecode?.path);
  const counterSource = resolvePack(counterSourcePack, fixtureInfo?.packs?.counterSource?.path);
  const sourceVersion = expectedVersion ?? fixtureInfo?.packs?.previous?.versionText ?? "rollback-v1";
  const comparisonPack = counterSource ?? previousPack;

  const workspace = createTempWorkspace(workDir, "oxreact-aot-smoke-");
  const workspaceDir = workspace.dir;
  const inputs = {
    compact: fileDigest(compactPath),
    reference: fileDigest(referencePath),
    sourcePack: previousPack ? fileDigest(previousPack) : null,
    nextPack: nextPack ? fileDigest(nextPack) : null,
    bytecodePack: bytecode ? fileDigest(bytecode) : null,
    counterSourcePack: counterSource ? fileDigest(counterSource) : null,
  };

  const runPositive = async (id, { command, args, expectation, validate, env, required = true }) => {
    const entry = resultBase(id, "positive", required, command, args, { expectation });
    const result = await runProcess(command, args, {
      timeoutMs,
      cwd: repoRoot,
      env: env ?? process.env,
    });
    let outcome;
    try {
      if (result.spawnError) throw new Error(`spawn failed: ${result.spawnError}`);
      if (result.timedOut) throw new Error("command timed out");
      if (result.signal !== null) throw new Error(`terminated by signal ${result.signal}`);
      outcome = await validate(result);
    } catch (error) {
      outcome = { pass: false, detail: error.message };
    }
    finishCase(entry, result, outcome);
    cases.push(entry);
    return entry;
  };

  const runNegative = async (id, { command, args, expectation, env }) => {
    const entry = resultBase(id, "negative", true, command, args, { expectation });
    const result = await runProcess(command, args, {
      timeoutMs,
      cwd: repoRoot,
      env: env ?? process.env,
    });
    const clean = isCleanRejection(result);
    finishCase(entry, result, {
      pass: clean.ok,
      detail: clean.reason,
      observed: {
        exitCode: result.status,
        signal: result.signal,
        timedOut: result.timedOut,
        stderrBytes: result.stderr.length,
      },
    });
    cases.push(entry);
    return entry;
  };

  try {
    // Positive: descriptor is real JSON from the compact executable.
    await runPositive("descriptor", {
      command: compactPath,
      args: ["--aot-descriptor"],
      expectation: "exit 0 and emit a compact QuickJS-ng descriptor matching the host",
      validate(result) {
        if (!result.ok) throw new Error(`exited with ${result.status}`);
        const descriptor = parseSingleJson(result.stdout);
        const validation = validateDescriptor(descriptor);
        if (!validation.ok) throw new Error(validation.errors.join("; "));
        return {
          pass: true,
          detail: `schema ${descriptor.schema}, ${descriptor.engine}, ${descriptor.arch}-${descriptor.os}`,
          observed: descriptor,
        };
      },
    });

    // Positive: source pack executes the fixture DOM.
    if (!previousPack) {
      const entry = resultBase("source-pack-eval", "positive", true, compactPath, [], {
        expectation: "source-only fixture pack renders DOM content from rollback fixture",
      });
      entry.detail = "missing source fixture pack";
      cases.push(entry);
    } else {
      const expression = "({version: document.getElementById('version')?.textContent ?? null, scriptReady: document.documentElement?.dataset?.fixtureReady ?? null})";
      await runPositive("source-pack-eval", {
        command: compactPath,
        args: [
          "--pack", previousPack,
          "--headless", "--width", "320", "--height", "240",
          "--eval", expression,
        ],
        expectation: `exit 0, engine quickjs-ng, shutdown true, version ${sourceVersion}`,
        validate(result) {
          if (!result.ok) throw new Error(`exited with ${result.status}`);
          const output = parseSingleJson(result.stdout);
          if (output.engine !== "quickjs-ng") throw new Error(`unexpected engine ${JSON.stringify(output.engine)}`);
          if (output.shutdown !== true) throw new Error("shutdown flag is not true");
          if (output.bytecodeManifest === true) throw new Error("source pack unexpectedly carried a bytecode manifest");
          if (!Array.isArray(output.results) || output.results.length !== 1) {
            throw new Error(`expected one eval result, got ${JSON.stringify(output.results)}`);
          }
          const evaluated = output.results[0];
          if (evaluated?.version !== sourceVersion) {
            throw new Error(`expected version ${JSON.stringify(sourceVersion)}, got ${JSON.stringify(evaluated)}`);
          }
          return {
            pass: true,
            detail: `DOM version ${evaluated.version}; scriptReady=${JSON.stringify(evaluated.scriptReady)}`,
            observed: {
              engine: output.engine,
              shutdown: output.shutdown,
              bytecodeManifest: output.bytecodeManifest,
              result: evaluated,
            },
          };
        },
      });
    }

    // Positive: real bytecode pack executes unmodified counter React app.
    if (!bytecode) {
      const entry = resultBase("bytecode-pack-eval", "positive", true, compactPath, [], {
        expectation: "bytecode counter pack passes rapid clicks, conditional history, a11y and resize",
      });
      entry.detail = "missing counter bytecode pack";
      cases.push(entry);
    } else {
      const tracePath = path.join(workspaceDir, "counter-trace.json");
      const trace = [
        { eval: "({count: document.querySelector('[data-testid=count]').textContent, history: document.querySelectorAll('[data-testid=history-item]').length})" },
        { click: "[data-testid=inc]" },
        { click: "[data-testid=inc]" },
        { eval: "({count: document.querySelector('[data-testid=count]').textContent, history: document.querySelectorAll('[data-testid=history-item]').length, entries: Array.from(document.querySelectorAll('[data-testid=history-item]')).map((e) => e.textContent)})" },
        { a11y: true },
        { click: "[data-testid=reset]" },
        { eval: "({count: document.querySelector('[data-testid=count]').textContent, history: document.querySelectorAll('[data-testid=history-item]').length})" },
        { resize: [400, 300] },
        { eval: "({width: innerWidth, height: innerHeight})" },
      ];
      fs.writeFileSync(tracePath, `${JSON.stringify(trace, null, 2)}\n`);
      await runPositive("bytecode-pack-eval", {
        command: compactPath,
        args: ["--pack", bytecode, "--headless", "--width", "400", "--height", "300", "--trace", tracePath],
        expectation: "bytecodeManifest true; two rapid clicks produce count 2 and two history entries; a11y includes +1; reset clears; resize 400x300",
        validate(result) {
          if (!result.ok) throw new Error(`exited with ${result.status}`);
          const output = parseSingleJson(result.stdout);
          if (output.engine !== "quickjs-ng") throw new Error(`unexpected engine ${JSON.stringify(output.engine)}`);
          if (output.shutdown !== true) throw new Error("shutdown flag is not true");
          if (output.bytecodeManifest !== true) throw new Error("counter pack did not exercise bytecode manifest");
          const results = output.results;
          if (!Array.isArray(results) || results.length !== trace.length) {
            throw new Error(`expected ${trace.length} trace results, got ${Array.isArray(results) ? results.length : typeof results}`);
          }
          const [initial, , , afterClicks, accessibility, , afterReset, , resized] = results;
          if (initial?.count !== "0" || initial?.history !== 0) {
            throw new Error(`unexpected initial state ${JSON.stringify(initial)}`);
          }
          if (afterClicks?.count !== "2" || afterClicks?.history !== 2) {
            throw new Error(`unexpected state after two rapid clicks ${JSON.stringify(afterClicks)}`);
          }
          if (
            !Array.isArray(afterClicks.entries) ||
            afterClicks.entries.length !== 2 ||
            !afterClicks.entries.every((entry) => typeof entry === "string" && entry.includes("+1"))
          ) {
            throw new Error(`unexpected history entries ${JSON.stringify(afterClicks.entries)}`);
          }
          if (!Array.isArray(accessibility) || !accessibility.some((node) => node?.name === "+1")) {
            throw new Error(`accessibility tree lacks the +1 button: ${JSON.stringify(accessibility)}`);
          }
          if (afterReset?.count !== "0" || afterReset?.history !== 0) {
            throw new Error(`unexpected state after reset ${JSON.stringify(afterReset)}`);
          }
          if (resized?.width !== 400 || resized?.height !== 300) {
            throw new Error(`unexpected resized viewport ${JSON.stringify(resized)}`);
          }
          return {
            pass: true,
            detail: "two rapid clicks, history mount, a11y +1, reset and resize all preserved on bytecode",
            observed: {
              engine: output.engine,
              shutdown: output.shutdown,
              bytecodeManifest: output.bytecodeManifest,
              initial,
              afterClicks,
              accessibilityHasPlusOne: true,
              afterReset,
              resized,
            },
          };
        },
      });
    }

    // Positive: reference V8 screenshot and compact screenshot.
    const referencePng = path.join(workspaceDir, "reference.png");
    const compactPng = path.join(workspaceDir, "compact.png");
    let referenceScreenshot = null;
    let compactScreenshot = null;
    if (noGpu) {
      for (const [id, command, expectation] of [
        ["reference-screenshot", referencePath, "V8 reference screenshot of the fixture pack"],
        ["compact-bytecode-screenshot", compactPath, "compact screenshot of the bytecode pack"],
      ]) {
        const entry = resultBase(id, "positive", true, command, [], { expectation });
        entry.status = "skipped";
        entry.skipped = true;
        entry.detail = "skipped by --no-gpu";
        cases.push(entry);
      }
    } else {
      if (!comparisonPack) {
        const entry = resultBase("reference-screenshot", "positive", true, referencePath, [], {
          expectation: "V8 reference screenshot of the fixture pack",
        });
        entry.detail = "missing fixture pack for reference screenshot";
        cases.push(entry);
      } else {
        const shot = await runPositive("reference-screenshot", {
          command: referencePath,
          args: [
            "--screenshot", "--out", referencePng,
            "--width", "400", "--height", "300",
            "--gpu-adapter", gpuAdapter,
            comparisonPack,
          ],
          expectation: "exit 0 and write a valid 400x300 PNG",
          validate(result) {
            if (!result.ok) throw new Error(`exited with ${result.status}`);
            if (!fs.existsSync(referencePng)) throw new Error("screenshot file was not created");
            const png = inspectPng(referencePng);
            if (png.width !== 400 || png.height !== 300) {
              throw new Error(`expected 400x300 PNG, got ${png.width}x${png.height}`);
            }
            if (png.size < 1000) throw new Error(`screenshot is suspiciously small (${png.size} bytes)`);
            referenceScreenshot = png;
            return { pass: true, detail: `400x300 PNG, ${png.size} bytes`, observed: png };
          },
        });
        if (shot.passed) referenceScreenshot = shot.observed;
      }

      if (!bytecode) {
        const entry = resultBase("compact-bytecode-screenshot", "positive", true, compactPath, [], {
          expectation: "compact screenshot of the bytecode pack",
        });
        entry.detail = "missing counter bytecode pack";
        cases.push(entry);
      } else {
        const shot = await runPositive("compact-bytecode-screenshot", {
          command: compactPath,
          args: [
            "--pack", bytecode,
            "--headless", "--width", "400", "--height", "300",
            "--screenshot", compactPng,
          ],
          expectation: "exit 0 and write a valid 400x300 PNG from the bytecode pack",
          validate(result) {
            if (!result.ok) throw new Error(`exited with ${result.status}`);
            const output = parseSingleJson(result.stdout);
            if (output.engine !== "quickjs-ng") throw new Error(`unexpected engine ${JSON.stringify(output.engine)}`);
            if (output.shutdown !== true) throw new Error("shutdown flag is not true");
            if (!fs.existsSync(compactPng)) throw new Error("screenshot file was not created");
            const png = inspectPng(compactPng);
            if (png.width !== 400 || png.height !== 300) {
              throw new Error(`expected 400x300 PNG, got ${png.width}x${png.height}`);
            }
            if (png.size < 1000) throw new Error(`screenshot is suspiciously small (${png.size} bytes)`);
            return {
              pass: true,
              detail: `400x300 PNG, ${png.size} bytes`,
              observed: { ...png, engine: output.engine, bytecodeManifest: output.bytecodeManifest },
            };
          },
        });
        if (shot.passed) compactScreenshot = shot.observed;
      }
    }

    // Negative fixtures derived in the disposable workspace.
    let truncatedPack = null;
    let wrongMagicPack = null;
    let corruptHeaderPack = null;
    let truncatedTailPack = null;
    if (previousPack) {
      const original = fs.readFileSync(previousPack);
      truncatedPack = path.join(workspaceDir, "truncated-half.oxpak");
      fs.writeFileSync(truncatedPack, original.subarray(0, Math.max(16, Math.floor(original.length / 2))));
      wrongMagicPack = path.join(workspaceDir, "wrong-magic.oxpak");
      const wrong = Buffer.from(original);
      Buffer.from("NOTAPACK").copy(wrong, 0);
      fs.writeFileSync(wrongMagicPack, wrong);
      corruptHeaderPack = path.join(workspaceDir, "corrupt-header.oxpak");
      const corrupt = Buffer.from(original);
      if (corrupt.length >= 16) {
        corrupt.writeUInt32LE(0xffffffff, 8);
        corrupt.writeUInt32LE(0xfffffff0, 12);
      }
      fs.writeFileSync(corruptHeaderPack, corrupt);
      truncatedTailPack = path.join(workspaceDir, "truncated-tail.oxpak");
      // Truncate a whole block rather than one ignored trailing byte: real
      // packs reject a shortened data range deterministically.
      fs.writeFileSync(truncatedTailPack, original.subarray(0, Math.max(16, original.length - 64)));
    }
    let truncatedBytecodePack = null;
    if (bytecode) {
      const bytes = fs.readFileSync(bytecode);
      truncatedBytecodePack = path.join(workspaceDir, "truncated-bytecode.oxpak");
      fs.writeFileSync(truncatedBytecodePack, bytes.subarray(0, Math.max(16, Math.floor(bytes.length / 2))));
    }
    let corruptAppended = null;
    try {
      const copy = path.join(workspaceDir, `compact-appended-corrupt${executableSuffix()}`);
      fs.copyFileSync(compactPath, copy);
      if (process.platform !== "win32") fs.chmodSync(copy, 0o755);
      fs.appendFileSync(copy, Buffer.from("THIS IS NOT A VALID APPENDED OXPAK PACK\n".repeat(8)));
      corruptAppended = copy;
    } catch (error) {
      errors.push(`could not prepare appended-corrupt fixture: ${error.message}`);
    }

    const missingPack = path.join(workspaceDir, "does-not-exist.oxpak");
    await runNegative("negative-missing-pack", {
      command: compactPath,
      args: ["--pack", missingPack, "--headless", "--eval", "1"],
      expectation: "nonexistent pack is rejected cleanly",
    });
    if (truncatedPack) {
      await runNegative("negative-truncated-pack", {
        command: compactPath,
        args: ["--pack", truncatedPack, "--headless", "--eval", "1"],
        expectation: "half-truncated pack is rejected cleanly",
      });
    } else {
      const entry = resultBase("negative-truncated-pack", "negative", true, compactPath, [], {
        expectation: "half-truncated pack is rejected cleanly",
      });
      entry.detail = "missing source fixture pack to derive truncation";
      cases.push(entry);
    }
    if (wrongMagicPack) {
      await runNegative("negative-wrong-magic", {
        command: compactPath,
        args: ["--pack", wrongMagicPack, "--headless", "--eval", "1"],
        expectation: "wrong archive magic is rejected cleanly",
      });
    } else {
      const entry = resultBase("negative-wrong-magic", "negative", true, compactPath, [], {
        expectation: "wrong archive magic is rejected cleanly",
      });
      entry.detail = "missing source fixture pack to derive wrong magic";
      cases.push(entry);
    }
    if (corruptHeaderPack) {
      await runNegative("negative-corrupt-header", {
        command: compactPath,
        args: ["--pack", corruptHeaderPack, "--headless", "--eval", "1"],
        expectation: "out-of-range entry count and index offsets are rejected cleanly without allocating",
      });
    } else {
      const entry = resultBase("negative-corrupt-header", "negative", true, compactPath, [], {
        expectation: "out-of-range entry count and index offsets are rejected cleanly without allocating",
      });
      entry.detail = "missing source fixture pack to derive corrupt header";
      cases.push(entry);
    }
    if (truncatedTailPack) {
      await runNegative("negative-truncated-tail", {
        command: compactPath,
        args: ["--pack", truncatedTailPack, "--headless", "--eval", "1"],
        expectation: "pack truncated in its trailing data range is rejected cleanly",
      });
    } else {
      const entry = resultBase("negative-truncated-tail", "negative", true, compactPath, [], {
        expectation: "pack truncated in its trailing data range is rejected cleanly",
      });
      entry.detail = "missing source fixture pack to derive tail truncation";
      cases.push(entry);
    }
    if (truncatedBytecodePack) {
      await runNegative("negative-bytecode-truncated", {
        command: compactPath,
        args: ["--pack", truncatedBytecodePack, "--headless", "--eval", "1"],
        expectation: "truncated compact bytecode pack is rejected cleanly",
      });
    } else {
      const entry = resultBase("negative-bytecode-truncated", "negative", true, compactPath, [], {
        expectation: "truncated compact bytecode pack is rejected cleanly",
      });
      entry.detail = "missing counter bytecode pack to derive truncation";
      cases.push(entry);
    }
    if (previousPack) {
      await runNegative("negative-invalid-viewport", {
        command: compactPath,
        args: ["--pack", previousPack, "--headless", "--scale", "0", "--eval", "1"],
        expectation: "zero device pixel ratio is rejected cleanly",
      });
    } else {
      const entry = resultBase("negative-invalid-viewport", "negative", true, compactPath, [], {
        expectation: "zero device pixel ratio is rejected cleanly",
      });
      entry.detail = "missing source fixture pack for viewport negative";
      cases.push(entry);
    }
    await runNegative("negative-descriptor-exclusive", {
      command: compactPath,
      args: ["--aot-descriptor", "--eval", "1"],
      expectation: "--aot-descriptor is exclusive and rejects extra arguments",
    });
    await runNegative("negative-unknown-option", {
      command: compactPath,
      args: ["--definitely-not-a-real-option"],
      expectation: "unknown option is rejected cleanly",
    });
    if (corruptAppended) {
      await runNegative("negative-appended-corrupt", {
        command: corruptAppended,
        args: ["--headless", "--eval", "1"],
        expectation: "corrupt appended pack bytes are rejected cleanly",
      });
    } else {
      const entry = resultBase("negative-appended-corrupt", "negative", true, compactPath, [], {
        expectation: "corrupt appended pack bytes are rejected cleanly",
      });
      entry.detail = "could not create append-corrupt fixture copy";
      cases.push(entry);
    }

    if (!keepWork) {
      try {
        workspace.cleanup();
      } catch (error) {
        errors.push(`workspace cleanup failed: ${error.message}`);
      }
    }

    const summary = {
      total: cases.length,
      passed: cases.filter((entry) => entry.status === "pass").length,
      failed: cases.filter((entry) => entry.status === "fail").length,
      skipped: cases.filter((entry) => entry.status === "skipped").length,
    };
    const ok = summary.failed === 0 && errors.length === 0;
    const complete = ok && cases.every((entry) => !entry.required || entry.status === "pass");
    const screenshots = {
      reference: referenceScreenshot,
      compact: compactScreenshot,
      dimensionsMatch: Boolean(
        referenceScreenshot &&
        compactScreenshot &&
        referenceScreenshot.width === compactScreenshot.width &&
        referenceScreenshot.height === compactScreenshot.height,
      ),
      sameComparisonApp: Boolean(counterSource && bytecode) || null,
    };

    const report = {
      schema: SCHEMA.smoke,
      ok,
      complete,
      generatedAt,
      platform: platform ?? hostPlatform,
      host: { platform: process.platform, arch: process.arch, node: process.version },
      inputs,
      options: { timeoutMs, gpuAdapter, noGpu },
      screenshots,
      cases,
      summary,
      errors,
    };
    if (out) writeJsonAtomic(assertOutputFile(out), report);
    return report;
  } finally {
    if (!keepWork) {
      try {
        workspace.cleanup();
      } catch (error) {
        errors.push(`workspace cleanup failed: ${error.message}`);
      }
    }
  }
}

async function main(argv) {
  let args;
  try {
    args = parseArgs(argv, CLI_SPEC);
  } catch (error) {
    console.error(`release-smoke: ${error.message}\n${usageLine("release-smoke.mjs", "--compact <bin> --reference <oxreact-runtime> --out <smoke.json> [--fixtures <fixtures.json>] [--source-pack <oxpak>] [--bytecode-pack <oxpak>] [--counter-source-pack <oxpak>] [--timeout <seconds>] [--gpu-adapter <auto|software|hardware>] [--no-gpu] [--work-dir <dir>] [--keep-work]")}`);
    return 2;
  }
  try {
    const report = await runSmoke({
      compact: args.compact,
      reference: args.reference,
      out: args.out,
      fixtures: args.fixtures,
      sourcePack: args["source-pack"],
      bytecodePack: args["bytecode-pack"],
      counterSourcePack: args["counter-source-pack"],
      expectedVersion: args["expected-version"],
      timeoutMs: (args.timeout ?? 60) * 1000,
      gpuAdapter: args["gpu-adapter"] ?? process.env.OXREACT_GPU_ADAPTER ?? "auto",
      noGpu: args["no-gpu"],
      workDir: args["work-dir"],
      keepWork: args["keep-work"],
    });
    const summary = report.summary;
    if (!report.ok) {
      console.error(`release-smoke: failed (${summary.failed} failed, ${summary.passed} passed, ${summary.skipped} skipped)`);
      for (const entry of report.cases.filter((item) => item.status === "fail")) {
        console.error(`  - ${entry.id}: ${entry.detail ?? "failed"}`);
      }
      return 1;
    }
    console.log(`release-smoke: ${report.complete ? "complete" : "incomplete"} (${summary.passed} passed, ${summary.skipped} skipped) -> ${assertOutputFile(args.out)} (${sha256File(assertOutputFile(args.out))})`);
    if (!report.complete) return 1;
    return 0;
  } catch (error) {
    console.error(`release-smoke: ${error.message}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main(process.argv.slice(2));
}
