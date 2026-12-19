#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Collect full M8 V8-exclusion evidence for the opt-in AOT release workflow:
//   1. build the compact binary with a matching linker map (`build-map`), and
//   2. capture a real runtime load trace, generate Cargo metadata when needed,
//      run scripts/aot/audit.mjs and verify its passing M8 report (`collect`).
// Nothing here synthesizes traces, maps or audit results; missing collectors,
// failed tools or mismatched binary digests fail closed.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  assertOutputFile,
  commandLine,
  excerpt,
  fileDigest,
  hostPlatformId,
  parseArgs,
  readJsonFile,
  repoRoot,
  resolveBinaryPath,
  resolveExistingFile,
  runProcess,
  sha256File,
  usageLine,
  writeJsonAtomic,
} from "./release-lib.mjs";

const CLI_SPEC = {
  out: { type: "string", required: true },
  binary: { type: "string" },
  map: { type: "string" },
  metadata: { type: "string" },
  trace: { type: "string" },
  collector: { type: "string" },
  pack: { type: "string" },
  platform: { type: "string" },
  target: { type: "string" },
  package: { type: "string" },
  milestone: { type: "string" },
  eval: { type: "string" },
  timeout: { type: "number" },
  "trace-timeout": { type: "number" },
  "audit-script": { type: "string" },
  "audit-timeout": { type: "number" },
};

const REQUIRED_AUDIT_EVIDENCE = [
  "rustGraph",
  "imports",
  "linkMap",
  "runtimeTrace",
  "helpers",
];

export function linkMapCandidates(platform, mapPath) {
  const resolved = path.resolve(mapPath);
  if (platform === "linux") {
    return [
      [`-C`, `link-arg=-Wl,-Map=${resolved}`],
      [`-C`, `link-arg=-Wl,-Map,${resolved}`],
    ];
  }
  if (platform === "darwin") {
    return [
      [`-C`, `link-arg=-Wl,-map,${resolved}`],
      [`-C`, `link-arg=-Wl,-map=${resolved}`],
      [`-C`, `link-arg=-Wl,-map`, `-C`, `link-arg=-Wl,${resolved}`],
    ];
  }
  if (platform === "win32") {
    const windowsPath = resolved.replace(/\//g, "\\");
    return [
      [`-C`, `link-arg=/MAP:${windowsPath}`],
      [`-C`, `link-arg=/MAP:${resolved}`],
      [`-C`, `link-arg=/MAP:${windowsPath}`, `-C`, `link-arg=/IGNORE:4099`],
    ];
  }
  throw new Error(`unsupported host platform for linker map: ${platform}`);
}

export async function buildLinkMap({
  out,
  timeoutMs = 2_400_000,
  platform = process.platform,
  cwd = repoRoot,
  cargoCommand = "cargo",
  env = process.env,
}) {
  const mapPath = assertOutputFile(out);
  fs.mkdirSync(path.dirname(mapPath), { recursive: true });
  const attempts = [];
  for (const flags of linkMapCandidates(platform, mapPath)) {
    fs.rmSync(mapPath, { force: true });
    const args = [
      "rustc",
      "--locked",
      "--profile",
      "dist",
      "-p",
      "oxreact-compact",
      "--bin",
      "oxreact-compact",
      "--",
      ...flags,
    ];
    const result = await runProcess(cargoCommand, args, { cwd, env, timeoutMs });
    let mapBytes = 0;
    if (fs.existsSync(mapPath) && fs.statSync(mapPath).isFile()) mapBytes = fs.statSync(mapPath).size;
    const attempt = {
      command: commandLine(cargoCommand, args),
      ok: result.ok && mapBytes > 0,
      exitCode: result.status,
      signal: result.signal,
      timedOut: result.timedOut,
      durationMs: Math.round(result.durationMs),
      mapBytes,
      stderr: excerpt(result.stderr, 2048),
      stdout: excerpt(result.stdout, 1024),
    };
    attempts.push(attempt);
    if (attempt.ok) {
      return {
        map: { path: mapPath, size: mapBytes, sha256: sha256File(mapPath) },
        command: attempt.command,
        attempts,
      };
    }
  }
  const detail = attempts
    .map((attempt, index) => `attempt ${index + 1}: ${attempt.timedOut ? "timed out" : `exit ${attempt.exitCode}`} ${attempt.stderr.trim().slice(0, 400)}`)
    .join("; ");
  const error = new Error(`could not build compact linker map ${mapPath}: ${detail}`);
  error.attempts = attempts;
  throw error;
}

export function discoverLoadCollector(platform, explicit = null, scriptsDir = path.join(repoRoot, "scripts/aot")) {
  if (explicit) return resolveExistingFile(explicit, "runtime load collector");
  const names = {
    linux: ["loads-linux.mjs"],
    darwin: ["loads-macos.mjs", "loads-darwin.mjs"],
    win32: ["loads-windows.mjs", "loads-win32.mjs"],
  }[platform];
  if (!names) throw new Error(`no runtime load collector is known for platform ${platform}`);
  for (const name of names) {
    const candidate = path.join(scriptsDir, name);
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate;
  }
  throw new Error(
    `no runtime load collector found for ${platform} (looked for ${names.map((name) => path.join(scriptsDir, name)).join(", ")}); pass --collector <script>`,
  );
}

async function generateCargoMetadata(filePath, { cwd, env, timeoutMs }) {
  const result = await runProcess("cargo", ["metadata", "--format-version", "1", "--locked"], {
    cwd,
    env,
    timeoutMs,
  });
  if (!result.ok) {
    throw new Error(
      `cargo metadata failed: ${result.timedOut ? "timed out" : `exit ${result.status}`}: ${excerpt(result.stderr, 2048)}`,
    );
  }
  let parsed;
  try {
    parsed = JSON.parse(result.stdout);
  } catch (error) {
    throw new Error(`cargo metadata output is not JSON: ${error.message}`);
  }
  if (!Array.isArray(parsed.packages) || !Array.isArray(parsed.resolve?.nodes)) {
    throw new Error("cargo metadata output lacks packages/resolve.nodes");
  }
  writeJsonAtomic(filePath, parsed);
  return filePath;
}

export function validateAuditReport(report, { binarySha256, milestone = "M8", packageName = "oxreact-compact" }) {
  const errors = [];
  if (!report || typeof report !== "object" || Array.isArray(report)) {
    return { ok: false, errors: ["audit report is not a JSON object"] };
  }
  if (report.schema !== "oxreact-v8-exclusion-audit/1") {
    errors.push(`unexpected audit schema ${JSON.stringify(report.schema)}`);
  }
  if (report.milestone !== milestone) {
    errors.push(`audit milestone is ${JSON.stringify(report.milestone)}, expected ${milestone}`);
  }
  if (report.package !== packageName) {
    errors.push(`audit package is ${JSON.stringify(report.package)}, expected ${packageName}`);
  }
  if (report.passed !== true || report.verdict !== "pass") {
    errors.push(`audit did not pass (verdict=${JSON.stringify(report.verdict)}, passed=${JSON.stringify(report.passed)})`);
  }
  for (const key of REQUIRED_AUDIT_EVIDENCE) {
    if (report.requiredEvidence?.[key] !== true) {
      errors.push(`audit requiredEvidence.${key} is not true`);
    }
  }
  for (const key of ["missingEvidence", "violations", "errors"]) {
    if (!Array.isArray(report[key]) || report[key].length > 0) {
      errors.push(`audit ${key} must be an empty array`);
    }
  }
  const auditedSha = report.evidence?.binary?.sha256 ?? null;
  if (!binarySha256 || auditedSha !== binarySha256) {
    errors.push(`audit binary sha256 ${JSON.stringify(auditedSha)} does not match ${JSON.stringify(binarySha256)}`);
  }
  if (report.evidence?.binary?.v8Detected !== false) {
    errors.push("audit binary evidence does not confirm v8Detected=false");
  }
  if (report.summary && typeof report.summary.v8Findings === "number" && report.summary.v8Findings !== 0) {
    errors.push(`audit summary reports ${report.summary.v8Findings} V8 findings`);
  }
  return { ok: errors.length === 0, errors };
}

export async function collectAudit({
  out,
  binary,
  map,
  metadata = null,
  trace = null,
  collector = null,
  pack = null,
  platform = null,
  target = null,
  packageName = "oxreact-compact",
  milestone = "M8",
  evalExpression = null,
  timeoutMs = 120_000,
  traceTimeoutMs = null,
  auditTimeoutMs = null,
  auditScript = path.join(repoRoot, "scripts/aot/audit.mjs"),
  cargoCommand = "cargo",
  collectorArgs = null,
  cwd = repoRoot,
  env = process.env,
  generatedAt = new Date().toISOString(),
}) {
  const hostPlatform = hostPlatformId();
  if (platform && platform !== hostPlatform) {
    throw new Error(`platform label ${platform} does not match host ${hostPlatform}`);
  }
  const outPath = assertOutputFile(out);
  const outDir = path.dirname(outPath);
  fs.mkdirSync(outDir, { recursive: true });
  const binaryPath = resolveBinaryPath(binary);
  const binaryDigest = fileDigest(binaryPath);
  const mapPath = resolveExistingFile(map, "linker map");
  if (fs.statSync(mapPath).size === 0) throw new Error(`linker map is empty: ${mapPath}`);
  const normalizedMilestone = String(milestone).trim().toUpperCase();
  const auditPath = resolveExistingFile(auditScript, "audit script");

  let metadataPath;
  if (metadata) {
    metadataPath = resolveExistingFile(metadata, "cargo metadata");
  } else {
    metadataPath = path.join(outDir, "metadata.json");
    await generateCargoMetadata(metadataPath, {
      cwd,
      env,
      timeoutMs: Math.min(timeoutMs, 120_000),
    });
  }

  let tracePath;
  if (trace) {
    tracePath = resolveExistingFile(trace, "runtime load trace");
  } else {
    tracePath = path.join(outDir, "runtime-load-trace.json");
    fs.rmSync(tracePath, { force: true });
    const collectorPath = discoverLoadCollector(process.platform, collector);
    let launchArgs;
    if (Array.isArray(collectorArgs)) {
      launchArgs = collectorArgs;
    } else if (pack) {
      const packPath = resolveExistingFile(pack, "audit launch pack");
      launchArgs = [
        "--pack",
        packPath,
        "--headless",
        "--width",
        "320",
        "--height",
        "240",
      ];
      const expr = evalExpression ?? "({ready: true})";
      if (process.platform === "win32") {
        // Hold the real rendered document open through several CIM polls.
        const steps = path.join(outDir, "audit-launch.json");
        writeJsonAtomic(steps, [{wait: 1500}, {eval: expr}]);
        launchArgs.push("--trace", steps);
      } else {
        launchArgs.push("--eval", expr);
      }
    } else {
      launchArgs = ["--aot-descriptor"];
    }
    const traceRun = await runProcess(
      process.execPath,
      [collectorPath, tracePath, binaryPath, ...launchArgs],
      {
        cwd,
        env,
        timeoutMs: traceTimeoutMs ?? timeoutMs,
      },
    );
    if (!traceRun.ok) {
      throw new Error(
        `runtime load collector failed (${traceRun.timedOut ? "timed out" : `exit ${traceRun.status}`}): ${excerpt(traceRun.stderr, 2048) || excerpt(traceRun.stdout, 2048)}`,
      );
    }
    if (!fs.existsSync(tracePath)) {
      throw new Error(`runtime load collector exited 0 without writing ${tracePath}`);
    }
    let traceJson;
    try {
      traceJson = readJsonFile(tracePath);
    } catch (error) {
      throw new Error(`runtime load collector wrote invalid JSON: ${error.message}`);
    }
    if (traceJson.schema !== "oxreact-audit-trace/1") {
      throw new Error(`runtime load trace has schema ${JSON.stringify(traceJson.schema)}, expected oxreact-audit-trace/1`);
    }
    if (traceJson.complete !== true) throw new Error("runtime load trace is not complete");
    const mainProcess = (traceJson.processes ?? []).find((entry) => entry?.pid === traceJson.rootPid);
    if (!mainProcess) throw new Error("runtime load trace has no root process");
    if (mainProcess.sha256 && mainProcess.sha256 !== binaryDigest.sha256) {
      throw new Error(
        `runtime load trace main executable sha256 ${mainProcess.sha256} does not match ${binaryDigest.sha256}`,
      );
    }
  }

  const auditArgs = [
    auditPath,
    "--package",
    packageName,
    "--milestone",
    normalizedMilestone,
    "--binary",
    binaryPath,
    "--metadata",
    metadataPath,
    "--map",
    mapPath,
    "--trace",
    tracePath,
    "--out",
    outPath,
  ];
  if (target) auditArgs.push("--target", target);
  const auditRun = await runProcess(process.execPath, auditArgs, {
    cwd,
    env,
    timeoutMs: auditTimeoutMs ?? Math.max(timeoutMs, 300_000),
  });
  let report = null;
  let loadError = null;
  if (fs.existsSync(outPath)) {
    try {
      report = readJsonFile(outPath);
    } catch (error) {
      loadError = error.message;
    }
  }
  if (loadError) throw new Error(`audit report is not valid JSON: ${loadError}`);
  if (!report) {
    throw new Error(
      `audit script exited ${auditRun.status} without writing ${outPath}: ${excerpt(auditRun.stderr, 2048) || excerpt(auditRun.stdout, 2048)}`,
    );
  }
  const validation = validateAuditReport(report, {
    binarySha256: binaryDigest.sha256,
    milestone: normalizedMilestone,
    packageName,
  });
  if (!auditRun.ok || !validation.ok) {
    const detail = [
      ...validation.errors,
      ...(report.missingEvidence ?? []).map((item) => `${item.layer}: ${item.message}`),
      ...(report.violations ?? []).map((item) => `${item.layer}: ${item.message}`),
      ...(report.errors ?? []).map((item) => `${item.layer}: ${item.message}`),
    ].join("; ");
    const error = new Error(`V8 exclusion audit failed: ${detail || `exit ${auditRun.status}`}`);
    error.report = report;
    throw error;
  }
  return {
    schema: "oxreact-aot-release-audit-collection/1",
    generatedAt,
    platform: hostPlatform,
    binary: binaryDigest,
    map: fileDigest(mapPath),
    metadata: fileDigest(metadataPath),
    trace: fileDigest(tracePath),
    audit: fileDigest(outPath),
    report,
  };
}

function printSummary(result, destination, label) {
  const report = result.report ?? result;
  const summary = report.summary ?? {};
  process.stdout.write(
    `release-audit: ${label} ${report.verdict ?? "ok"} -> ${destination} (${sha256File(destination)})` +
      (summary.checkedPackages !== undefined
        ? ` [packages=${summary.checkedPackages} processes=${summary.checkedProcesses} helpers=${summary.helperProcesses} findings=${summary.v8Findings}]`
        : "") +
      "\n",
  );
}

async function main(argv) {
  const argsCopy = [...argv];
  let command = "collect";
  if (argsCopy[0] && !argsCopy[0].startsWith("-")) {
    command = argsCopy.shift();
  }
  if (!["collect", "build-map"].includes(command)) {
    console.error(`release-audit: unknown command ${JSON.stringify(command)}; expected collect or build-map`);
    return 2;
  }
  let args;
  try {
    args = parseArgs(argsCopy, CLI_SPEC);
  } catch (error) {
    console.error(`release-audit: ${error.message}\n${usageLine("release-audit.mjs", "build-map --out <compact.map> | collect --out <audit.json> --binary <compact> --map <map> [--metadata <json>] [--trace <trace.json>] [--collector <script>] [--pack <oxpak>] [--platform <id>] [--target <triple>] [--package oxreact-compact] [--milestone M8] [--timeout <seconds>]")}`);
    return 2;
  }
  try {
    if (command === "build-map") {
      const result = await buildLinkMap({
        out: args.out,
        timeoutMs: (args.timeout ?? 2400) * 1000,
      });
      console.log(`release-audit: build-map wrote ${result.map.path} (${result.map.size} B, ${result.map.sha256})`);
      return 0;
    }
    if (!args.binary) throw new Error("missing required option --binary for collect");
    if (!args.map) throw new Error("missing required option --map for collect");
    const result = await collectAudit({
      out: args.out,
      binary: args.binary,
      map: args.map,
      metadata: args.metadata ?? null,
      trace: args.trace ?? null,
      collector: args.collector ?? null,
      pack: args.pack ?? null,
      platform: args.platform ?? null,
      target: args.target ?? null,
      packageName: args.package ?? "oxreact-compact",
      milestone: args.milestone ?? "M8",
      evalExpression: args.eval ?? null,
      timeoutMs: (args.timeout ?? 120) * 1000,
      traceTimeoutMs: args["trace-timeout"] ? args["trace-timeout"] * 1000 : null,
      auditTimeoutMs: args["audit-timeout"] ? args["audit-timeout"] * 1000 : null,
      auditScript: args["audit-script"] ?? path.join(repoRoot, "scripts/aot/audit.mjs"),
    });
    printSummary(result, assertOutputFile(args.out), "collect");
    return 0;
  } catch (error) {
    console.error(`release-audit: ${error.message}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main(process.argv.slice(2));
}
