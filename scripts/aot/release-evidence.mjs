#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Collect real, fail-closed build evidence for a paired V8 reference and
// experimental compact runtime. Records digests, file formats, the compact
// descriptor and lockfile provenance. It does not run the binaries beyond
// `--aot-descriptor` / `--version` and never edits sources or build outputs.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  EXPECTED_BUILD_COMMANDS,
  SCHEMA,
  assertOutputFile,
  commandLine,
  excerpt,
  expectedExecutableFormat,
  fileDigest,
  hostArchName,
  hostOsName,
  hostPlatformId,
  inspectExecutable,
  packBytecodeManifest,
  packEntry,
  packManifest,
  parseArgs,
  readGitRevision,
  readPack,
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
  platform: { type: "string" },
  pack: { type: "string" },
  audit: { type: "string" },
  matrix: { type: "string" },
  benchmark: { type: "string" },
  timeout: { type: "number" },
};

function binaryEvidence(filePath, { platformId, expectedFormat, arch, buildCommand }) {
  const resolved = resolveBinaryPath(filePath);
  const digest = fileDigest(resolved);
  const format = inspectExecutable(resolved);
  const errors = [];
  if (format.format !== expectedFormat) {
    errors.push(`expected ${expectedFormat} for ${platformId}, found ${format.format}`);
  }
  if (format.arch !== arch) {
    errors.push(`expected architecture ${arch}, found ${format.arch}`);
  }
  if (format.bits !== 64) errors.push(`expected a 64-bit executable, found ${JSON.stringify(format.bits)}`);
  if (format.endian !== "little") errors.push(`expected a little-endian executable, found ${JSON.stringify(format.endian)}`);
  return {
    artifact: digest,
    format,
    expectedBuildCommand: buildCommand,
    formatMatchesHost: errors.length === 0,
    errors,
  };
}

async function toolVersion(command, args = ["--version"], timeoutMs = 10_000) {
  const result = await runProcess(command, args, { timeoutMs });
  if (!result.ok) {
    return { command: commandLine(command, args), ok: false, error: result.timedOut ? "timed out" : excerpt(result.stderr, 512) };
  }
  return { command: commandLine(command, args), ok: true, version: result.stdout.trim().split(/\r?\n/)[0] ?? "" };
}

function lockfileEvidence(relativePaths) {
  const out = {};
  for (const relative of relativePaths) {
    const file = path.join(repoRoot, relative);
    if (!fs.existsSync(file)) {
      out[relative] = { path: relative, present: false, sha256: null };
    } else {
      out[relative] = { path: relative, present: true, size: fs.statSync(file).size, sha256: sha256File(file) };
    }
  }
  return out;
}

function packEvidence(filePath) {
  const resolved = resolveExistingFile(filePath, "pack");
  const digest = fileDigest(resolved);
  const errors = [];
  let entries = [];
  let manifest = null;
  let bytecodeManifest = null;
  try {
    entries = readPack(resolved);
    manifest = packManifest(entries);
    bytecodeManifest = packBytecodeManifest(entries);
  } catch (error) {
    errors.push(error.message);
  }
  const documentEntry = packEntry(entries, "/__oxreact/document.bin");
  const manifestEntry = packEntry(entries, "/index.html");
  if (entries.length > 0 && !documentEntry) errors.push("pack is missing /__oxreact/document.bin");
  if (entries.length > 0 && !manifestEntry) errors.push("pack is missing /index.html");
  return {
    ...digest,
    entryCount: entries.length,
    hasDocument: Boolean(documentEntry),
    hasEntryHtml: Boolean(manifestEntry),
    manifest: manifest
      ? { appName: manifest.app_name ?? null, entryHtml: manifest.entry_html ?? null, version: manifest.version ?? null }
      : null,
    hasBytecodeManifest: Boolean(bytecodeManifest),
    bytecodeManifest: bytecodeManifest
      ? {
          schema: bytecodeManifest.schema ?? null,
          descriptor: bytecodeManifest.descriptor ?? null,
          entryModules: bytecodeManifest.entryModules ?? null,
          moduleCount: Array.isArray(bytecodeManifest.modules) ? bytecodeManifest.modules.length : null,
          capabilities: bytecodeManifest.capabilities ?? null,
        }
      : null,
    errors,
  };
}

export function workflowRun(env = process.env) {
  const { GITHUB_RUN_ID: id, GITHUB_RUN_NUMBER: number, GITHUB_WORKFLOW: workflow } = env;
  if (!id && !number && !workflow) return undefined;
  if (!/^[1-9][0-9]*$/.test(id) || !/^[1-9][0-9]*$/.test(number) || !workflow?.trim()) {
    throw new Error("Incomplete GitHub workflow run identity");
  }
  return { id, number, workflow };
}

export async function collectEvidence({
  compact,
  reference,
  out,
  platform,
  pack,
  audit,
  matrix,
  benchmark,
  timeoutMs = 30_000,
  generatedAt = new Date().toISOString(),
}) {
  const errors = [];
  const checks = [];
  const hostPlatform = hostPlatformId();
  const platformId = platform ?? hostPlatform;
  const arch = hostArchName();
  const expectedOs = hostOsName();
  if (platformId !== hostPlatform) {
    errors.push(`platform label ${platformId} does not match host ${hostPlatform}`);
  }
  if (!/^[a-z0-9]+-(x64|arm64|x86)$/.test(platformId)) {
    errors.push(`platform label is not a recognized <os>-<arch> id: ${platformId}`);
  }

  const expectedFormat = expectedExecutableFormat();
  let compactPath = null;
  let referencePath = null;
  let compactInfo = null;
  let referenceInfo = null;

  try {
    compactPath = resolveBinaryPath(compact);
    compactInfo = binaryEvidence(compactPath, {
      platformId: hostPlatform,
      expectedFormat,
      arch,
      buildCommand: EXPECTED_BUILD_COMMANDS.compact,
    });
    errors.push(...compactInfo.errors.map((message) => `compact: ${message}`));
  } catch (error) {
    errors.push(`compact: ${error.message}`);
  }

  try {
    referencePath = resolveBinaryPath(reference);
    referenceInfo = binaryEvidence(referencePath, {
      platformId: hostPlatform,
      expectedFormat,
      arch,
      buildCommand: EXPECTED_BUILD_COMMANDS.reference,
    });
    errors.push(...referenceInfo.errors.map((message) => `reference: ${message}`));
  } catch (error) {
    errors.push(`reference: ${error.message}`);
  }

  if (compactInfo && referenceInfo) {
    if (compactInfo.artifact.path === referenceInfo.artifact.path) {
      errors.push("compact and reference resolve to the same path; the V8 reference must be separate");
    }
    if (compactInfo.artifact.sha256 === referenceInfo.artifact.sha256) {
      errors.push("compact and reference have identical SHA-256; the V8 reference must be separate");
    }
  }

  let descriptorEvidence = null;
  if (compactPath) {
    const result = await runProcess(compactPath, ["--aot-descriptor"], {
      timeoutMs,
      cwd: repoRoot,
    });
    let descriptor = null;
    let parseError = null;
    if (result.ok) {
      try {
        descriptor = JSON.parse(result.stdout.trim());
      } catch (error) {
        parseError = `descriptor stdout is not a single JSON object: ${error.message}`;
      }
    }
    const validation = descriptor
      ? validateDescriptor(descriptor, { expectedArch: arch, expectedOs })
      : { ok: false, errors: [parseError ?? "no descriptor emitted"] };
    descriptorEvidence = {
      command: ["--aot-descriptor"],
      ok: result.ok && validation.ok,
      exitCode: result.status,
      signal: result.signal,
      timedOut: result.timedOut,
      durationMs: Math.round(result.durationMs),
      descriptor,
      validation,
      stdout: excerpt(result.stdout, 4096),
      stderr: excerpt(result.stderr, 2048),
    };
    if (!descriptorEvidence.ok) {
      const detail = result.timedOut
        ? "timed out"
        : !result.ok
          ? `exited with ${result.status}`
          : validation.errors.join("; ");
      errors.push(`compact --aot-descriptor failed: ${detail}`);
    }
    checks.push({
      id: "compact-descriptor",
      ok: descriptorEvidence.ok,
      detail: descriptorEvidence.ok
        ? `${descriptor.engine}/${descriptor.arch}-${descriptor.os} schema ${descriptor.schema}`
        : `failed: ${validation.errors.join("; ") || result.stderr.trim()}`,
    });
  }

  let referenceVersion = null;
  if (referencePath) {
    const result = await runProcess(referencePath, ["--version"], {
      timeoutMs: Math.min(timeoutMs, 15_000),
      cwd: repoRoot,
    });
    referenceVersion = {
      command: ["--version"],
      ok: result.ok,
      exitCode: result.status,
      signal: result.signal,
      timedOut: result.timedOut,
      stdout: excerpt(result.stdout, 1024),
      stderr: excerpt(result.stderr, 1024),
    };
    checks.push({
      id: "reference-version",
      ok: result.ok,
      detail: result.ok ? result.stdout.trim() : "version command failed",
    });
    if (!result.ok) errors.push(`reference --version failed: ${result.timedOut ? "timed out" : `exited with ${result.status}`}`);
  }

  const lockfiles = lockfileEvidence(["Cargo.lock", "package-lock.json", "rust-toolchain.toml"]);
  for (const [name, info] of Object.entries(lockfiles)) {
    if (!info.present) errors.push(`required provenance file is missing: ${name}`);
  }

  const gitRevision = await readGitRevision();
  if (!gitRevision) errors.push("could not determine read-only git revision (git rev-parse HEAD)");
  checks.push({
    id: "source-provenance",
    ok: Boolean(gitRevision) && Object.values(lockfiles).every((info) => info.present),
    detail: gitRevision ? `revision ${gitRevision}` : "missing revision or lockfile",
  });

  let packInfo = null;
  if (pack) {
    try {
      packInfo = packEvidence(pack);
      errors.push(...packInfo.errors.map((message) => `pack: ${message}`));
      checks.push({
        id: "pack-structure",
        ok: packInfo.errors.length === 0,
        detail: packInfo.errors.length === 0
          ? `${packInfo.entryCount} entries, bytecode manifest ${packInfo.hasBytecodeManifest ? "present" : "absent"}`
          : packInfo.errors.join("; "),
      });
    } catch (error) {
      errors.push(`pack: ${error.message}`);
      checks.push({ id: "pack-structure", ok: false, detail: error.message });
    }
  }

  const companions = {};
  for (const [label, candidate] of [["audit", audit], ["matrix", matrix], ["benchmark", benchmark]]) {
    if (!candidate) continue;
    try {
      const resolved = resolveExistingFile(candidate, `${label} report`);
      companions[label] = fileDigest(resolved);
    } catch (error) {
      errors.push(`${label}: ${error.message}`);
    }
  }

  const toolchain = {
    node: process.version,
    rustc: await toolVersion("rustc"),
    cargo: await toolVersion("cargo"),
  };
  for (const [name, info] of Object.entries(toolchain)) {
    if (typeof info === "object" && info && info.ok === false) {
      errors.push(`could not query ${name} version: ${info.error}`);
    }
  }

  const report = {
    schema: SCHEMA.evidence,
    ok: errors.length === 0,
    generatedAt,
    platform: platformId,
    host: {
      platform: process.platform,
      arch: process.arch,
      archName: arch,
      os: expectedOs,
      release: os.release(),
      node: process.version,
    },
    source: {
      repository: "project-oxreact/oxreact",
      gitRevision,
      workflowRun: workflowRun(),
      lockfiles,
    },
    toolchain,
    build: {
      profile: "dist",
      expectedCommands: EXPECTED_BUILD_COMMANDS,
    },
    artifacts: {
      compact: compactInfo
        ? { ...compactInfo, descriptor: descriptorEvidence }
        : null,
      reference: referenceInfo
        ? { ...referenceInfo, versionCheck: referenceVersion }
        : null,
    },
    pack: packInfo,
    companions,
    checks,
    errors,
  };

  if (out) writeJsonAtomic(assertOutputFile(out), report);
  return report;
}

async function main(argv) {
  let args;
  try {
    args = parseArgs(argv, CLI_SPEC);
  } catch (error) {
    console.error(`release-evidence: ${error.message}\n${usageLine("release-evidence.mjs", "--compact <bin> --reference <oxreact-runtime> --out <evidence.json> [--platform <id>] [--pack <oxpak>] [--audit <json>] [--matrix <json>] [--benchmark <json>] [--timeout <seconds>]")}`);
    return 2;
  }
  try {
    const report = await collectEvidence({
      compact: args.compact,
      reference: args.reference,
      out: args.out,
      platform: args.platform,
      pack: args.pack,
      audit: args.audit,
      matrix: args.matrix,
      benchmark: args.benchmark,
      timeoutMs: (args.timeout ?? 30) * 1000,
    });
    if (!report.ok) {
      console.error(`release-evidence: failed (${report.errors.length} error(s))`);
      for (const error of report.errors) console.error(`  - ${error}`);
      return 1;
    }
    console.log(`release-evidence: ok ${report.platform} -> ${assertOutputFile(args.out)} (${sha256File(assertOutputFile(args.out))})`);
    return 0;
  } catch (error) {
    console.error(`release-evidence: ${error.message}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main(process.argv.slice(2));
}
