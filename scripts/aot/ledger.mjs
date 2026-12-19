#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// M0 size ledger CLI. Measures real packaged executables, `.oxpak` packs and
// linker maps without writing into tracked reports unless --out is explicit.

import fs from "node:fs";
import path from "node:path";

import {
  LedgerError,
  SCHEMA_VERSION,
  cwdRelative,
  sha256File,
} from "./ledger-common.mjs";
import {
  attributeLldMapFile,
  parseContainer,
} from "./ledger-map.mjs";
import {
  compareLedgers,
  enrichLoadedLedger,
  measureArtifact,
  measureSuite,
} from "./ledger-lib.mjs";
import { aggregateLedgers } from "./ledger-aggregate.mjs";
import {
  inferPlatform,
  verifyLedger,
} from "./ledger-build.mjs";

const USAGE = `Usage: node scripts/aot/ledger.mjs <command> [options]

Commands:
  measure    Measure one artifact (binary, appended binary, bundle, or .oxpak pack)
  compare    Compute relative deltas and size-objective results from two ledgers
  suite      Measure baseline/candidate pairs from a fixture manifest
  aggregate  Verify and aggregate fixture size evidence across platforms
  verify     Verify ledger arithmetic, artifact digests and build-report binding
  map        Attribute a linker map (with optional --runtime container translation)

Run "node scripts/aot/ledger.mjs <command> --help" for command options.
All commands print JSON on stdout and exit nonzero on malformed input.
`;

const COMMAND_USAGE = {
  measure: `measure options:
  --artifact PATH         Binary, appended binary, .app directory, or .oxpak pack (required)
  --runtime PATH          Un-packed runtime executable (for exact runtime size/map)
  --pack PATH             Separate standalone .oxpak archive
  --map PATH              LLVM lld linker map
  --helper PATH           Extra file/directory in the installed distribution (repeatable)
  --helpers A,B           Comma-separated helper paths
  --installer PATH        Download/installer artifact measured separately
  --label NAME            Human label recorded in the ledger
  --variant A|B|...       Variant identifier
  --fixture NAME          Fixture identifier (e.g. counter, virtual-list, excalidraw)
  --platform ID           Verified platform id (linux-x64, darwin-arm64, win32-x64, ...)
  --build-report PATH     oxreact build-report.json for compiler/build resources
  --cache PATH            Compiler/runtime cache directory (repeatable)
  --cold-cache PATH       Cold compiler cache directory (repeatable)
  --build-ms N            Recorded wall build time in milliseconds
  --compiler-peak-memory-bytes N  Recorded compiler peak process-tree RSS
  --compression LIST      Comma list from xz-9,zstd-19,gzip-9,brotli-11,none
                          (default: xz-9,zstd-19)
  --no-compress           Shorthand for --compression none
  --timeout-ms N          Compression timeout in milliseconds (default: 180000)
  --out PATH              Also write the JSON report to PATH
`,
  compare: `compare options:
  --baseline PATH         Baseline ledger JSON from "measure" or "suite" (required)
  --candidate PATH        Candidate ledger JSON (required)
  --paired PATH           Optional paired benchmark/fixture results JSON (summary only)
  --out PATH              Also write the JSON report to PATH
`,
  suite: `suite options:
  --manifest PATH         Fixture manifest JSON (required)
  --platform ID           Default platform for artifact/ledger entries
  --compression LIST      Override compression methods for measured artifacts
  --no-compress           Shorthand for --compression none
  --timeout-ms N          Compression timeout in milliseconds
  --out PATH              Also write the JSON report to PATH
`,
  aggregate: `aggregate options:
  --manifest PATH         Cross-platform aggregate manifest JSON (required)
  --platform ID           Platform for a flat manifest without one
  --out PATH              Also write the JSON report to PATH
`,
  verify: `verify options:
  --ledger PATH           Ledger JSON to verify (required)
  --build-report PATH     Supplemental build-report.json to bind and verify
  --cache PATH            Supplemental cache directory (repeatable)
  --cold-cache PATH       Supplemental cold cache directory (repeatable)
  --out PATH              Also write the JSON report to PATH
`,
  map: `map options:
  --map PATH              LLVM lld map to attribute (required)
  --runtime PATH          Optional ELF/PE/Mach-O container for VMA->file translation
  --out PATH              Also write the JSON report to PATH
`,
};

function parseFlags(args, allowed) {
  const flags = {};
  const repeats = new Set(allowed.repeat ?? []);
  const booleans = new Set(allowed.boolean ?? []);
  const aliases = allowed.aliases ?? {};
  const positional = [];
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "--") {
      positional.push(...args.slice(i + 1));
      break;
    }
    if (!arg.startsWith("--")) {
      positional.push(arg);
      continue;
    }
    let name = arg.slice(2);
    let value;
    const eq = name.indexOf("=");
    if (eq !== -1) {
      value = name.slice(eq + 1);
      name = name.slice(0, eq);
    }
    name = aliases[name] ?? name;
    if (name === "help" || name === "h") {
      flags.help = true;
      continue;
    }
    if (!allowed.values.includes(name) && !booleans.has(name)) {
      throw new LedgerError("BAD_ARGUMENT", `unknown option --${name}`);
    }
    if (booleans.has(name)) {
      if (value !== undefined) throw new LedgerError("BAD_ARGUMENT", `--${name} does not take a value`);
      flags[name] = true;
      continue;
    }
    if (value === undefined) {
      i += 1;
      if (i >= args.length) throw new LedgerError("BAD_ARGUMENT", `--${name} requires a value`);
      value = args[i];
    }
    if (value === "") throw new LedgerError("BAD_ARGUMENT", `--${name} requires a non-empty value`);
    if (repeats.has(name)) {
      if (!Array.isArray(flags[name])) flags[name] = [];
      flags[name].push(value);
    } else {
      if (flags[name] !== undefined) throw new LedgerError("BAD_ARGUMENT", `duplicate option --${name}`);
      flags[name] = value;
    }
  }
  return { flags, positional };
}

function parseTimeout(value) {
  if (value === undefined) return undefined;
  if (!/^[0-9]+$/.test(value)) throw new LedgerError("BAD_ARGUMENT", "--timeout-ms must be a positive integer");
  const parsed = Number.parseInt(value, 10);
  if (!Number.isSafeInteger(parsed) || parsed <= 0) {
    throw new LedgerError("BAD_ARGUMENT", "--timeout-ms must be a positive integer");
  }
  return parsed;
}

function parseNonNegativeInteger(value, flag, allowDecimal = false) {
  if (value === undefined) return undefined;
  const pattern = allowDecimal ? /^[0-9]+(?:\.[0-9]+)?$/ : /^[0-9]+$/;
  if (!pattern.test(value)) throw new LedgerError("BAD_ARGUMENT", `${flag} must be a non-negative number`);
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed < 0) throw new LedgerError("BAD_ARGUMENT", `${flag} must be a non-negative number`);
  return parsed;
}

function compressionOption(flags) {
  if (flags["no-compress"] && flags.compression !== undefined) {
    throw new LedgerError("BAD_ARGUMENT", "cannot combine --no-compress with --compression");
  }
  if (flags["no-compress"]) return "none";
  return flags.compression;
}

function readJsonFile(filePath, what) {
  const abs = path.resolve(filePath);
  let text;
  try {
    text = fs.readFileSync(abs, "utf8");
  } catch (error) {
    throw new LedgerError("MISSING_FILE", `cannot read ${what} ${filePath}: ${error.message}`, { path: abs });
  }
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new LedgerError("MALFORMED_LEDGER", `${what} is not valid JSON: ${error.message}`, { path: abs });
  }
}

function writeOutput(result, outPath) {
  const json = `${JSON.stringify(result, null, 2)}\n`;
  if (outPath) {
    const abs = path.resolve(outPath);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, json);
  }
  process.stdout.write(json);
}

async function runMeasure(args) {
  const { flags, positional } = parseFlags(args, {
    values: ["artifact", "binary", "runtime", "pack", "oxpak", "map", "helper", "helpers",
      "installer", "label", "variant", "fixture", "platform", "build-report", "cache",
      "cold-cache", "build-ms", "compiler-peak-memory-bytes", "compression", "timeout-ms", "out"],
    repeats: ["helper", "helpers", "cache", "cold-cache"],
    boolean: ["no-compress"],
    aliases: { binary: "artifact", oxpak: "pack", h: "help" },
  });
  if (flags.help) {
    process.stdout.write(COMMAND_USAGE.measure);
    return null;
  }
  let artifactPath = flags.artifact;
  if (!artifactPath && positional.length === 1 && !flags.help) artifactPath = positional[0];
  if (!artifactPath) throw new LedgerError("BAD_ARGUMENT", "measure requires --artifact PATH");
  if (positional.length > (flags.artifact ? 0 : 1)) {
    throw new LedgerError("BAD_ARGUMENT", `unexpected positional arguments: ${positional.join(" ")}`);
  }
  const helperValues = [...(flags.helper ?? []), ...(flags.helpers ?? [])].flatMap((value) => value.split(",")).map((v) => v.trim()).filter(Boolean);
  const ledger = await measureArtifact({
    artifactPath,
    runtimePath: flags.runtime,
    packPath: flags.pack,
    mapPath: flags.map,
    helpers: helperValues,
    installerPath: flags.installer,
    label: flags.label ?? null,
    variant: flags.variant ?? null,
    fixture: flags.fixture ?? null,
    platform: flags.platform ?? null,
    buildReportPath: flags["build-report"] ?? null,
    cachePaths: flags.cache,
    coldCachePaths: flags["cold-cache"],
    buildMs: parseNonNegativeInteger(flags["build-ms"], "--build-ms", true),
    compilerPeakMemoryBytes: parseNonNegativeInteger(flags["compiler-peak-memory-bytes"], "--compiler-peak-memory-bytes"),
    compression: compressionOption(flags),
    timeoutMs: parseTimeout(flags["timeout-ms"]),
  });
  writeOutput(ledger, flags.out);
  return ledger;
}

async function runCompare(args) {
  const { flags, positional } = parseFlags(args, {
    values: ["baseline", "candidate", "paired", "out"],
    boolean: [],
    aliases: { h: "help" },
  });
  if (flags.help) {
    process.stdout.write(COMMAND_USAGE.compare);
    return null;
  }
  if (positional.length > 0) throw new LedgerError("BAD_ARGUMENT", `unexpected positional arguments: ${positional.join(" ")}`);
  if (!flags.baseline || !flags.candidate) throw new LedgerError("BAD_ARGUMENT", "compare requires --baseline and --candidate");
  const baseline = readJsonFile(flags.baseline, "baseline ledger");
  const candidate = readJsonFile(flags.candidate, "candidate ledger");
  let paired = null;
  let pairedSource = null;
  if (flags.paired) {
    paired = readJsonFile(flags.paired, "paired results");
    pairedSource = cwdRelative(path.resolve(flags.paired));
  }
  const result = compareLedgers(baseline, candidate, { pairedResults: paired, pairedSource });
  writeOutput(result, flags.out);
  return result;
}

async function runSuite(args) {
  const { flags, positional } = parseFlags(args, {
    values: ["manifest", "platform", "compression", "timeout-ms", "out"],
    boolean: ["no-compress"],
    aliases: { h: "help" },
  });
  if (flags.help) {
    process.stdout.write(COMMAND_USAGE.suite);
    return null;
  }
  let manifestPath = flags.manifest;
  if (!manifestPath && positional.length === 1) manifestPath = positional[0];
  if (!manifestPath) throw new LedgerError("BAD_ARGUMENT", "suite requires --manifest PATH");
  if (positional.length > (flags.manifest ? 0 : 1)) {
    throw new LedgerError("BAD_ARGUMENT", `unexpected positional arguments: ${positional.join(" ")}`);
  }
  const result = await measureSuite(manifestPath, {
    compression: compressionOption(flags) ?? undefined,
    timeoutMs: parseTimeout(flags["timeout-ms"]),
    platform: flags.platform ?? null,
  });
  writeOutput(result, flags.out);
  return result;
}

async function runAggregate(args) {
  const { flags, positional } = parseFlags(args, {
    values: ["manifest", "platform", "out"],
    boolean: [],
    aliases: { h: "help" },
  });
  if (flags.help) {
    process.stdout.write(COMMAND_USAGE.aggregate);
    return null;
  }
  let manifestPath = flags.manifest;
  if (!manifestPath && positional.length === 1) manifestPath = positional[0];
  if (!manifestPath) throw new LedgerError("BAD_ARGUMENT", "aggregate requires --manifest PATH");
  if (positional.length > (flags.manifest ? 0 : 1)) {
    throw new LedgerError("BAD_ARGUMENT", `unexpected positional arguments: ${positional.join(" ")}`);
  }
  const result = await aggregateLedgers(manifestPath, { platform: flags.platform ?? null });
  writeOutput(result, flags.out);
  return result;
}

async function runVerify(args) {
  const { flags, positional } = parseFlags(args, {
    values: ["ledger", "build-report", "cache", "cold-cache", "out"],
    repeats: ["cache", "cold-cache"],
    boolean: [],
    aliases: { h: "help" },
  });
  if (flags.help) {
    process.stdout.write(COMMAND_USAGE.verify);
    return null;
  }
  let ledgerPath = flags.ledger;
  if (!ledgerPath && positional.length === 1) ledgerPath = positional[0];
  if (!ledgerPath) throw new LedgerError("BAD_ARGUMENT", "verify requires --ledger PATH");
  if (positional.length > (flags.ledger ? 0 : 1)) {
    throw new LedgerError("BAD_ARGUMENT", `unexpected positional arguments: ${positional.join(" ")}`);
  }
  const raw = readJsonFile(ledgerPath, "ledger");
  if (!raw || raw.kind !== "ledger" || raw.schemaVersion !== SCHEMA_VERSION) {
    throw new LedgerError("MALFORMED_LEDGER", `ledger is not a schemaVersion ${SCHEMA_VERSION} size ledger`);
  }
  const spec = {
    buildReport: flags["build-report"],
    cache: flags.cache,
    coldCache: flags["cold-cache"],
  };
  const enriched = await enrichLoadedLedger(raw, spec, process.cwd(), {});
  const verification = await verifyLedger(raw, {
    baseDir: process.cwd(),
    ledgerDir: path.dirname(path.resolve(ledgerPath)),
    buildResources: raw.buildResources ?? null,
    verifyFiles: true,
  });
  const result = {
    schemaVersion: SCHEMA_VERSION,
    kind: "ledger-verification",
    generatedAt: new Date().toISOString(),
    ledger: cwdRelative(path.resolve(ledgerPath)),
    platform: raw.platform ?? inferPlatform(raw, raw.buildResources ?? null),
    supplemental: enriched.supplemental ? {
      report: enriched.supplemental.report ? {
        path: enriched.supplemental.report.path,
        sha256: enriched.supplemental.report.sha256,
      } : null,
      coldCaches: enriched.supplemental.coldCaches,
    } : null,
    buildResources: raw.buildResources ? {
      reportPath: raw.buildResources.report?.path ?? null,
      reportSha256: raw.buildResources.report?.sha256 ?? null,
      totals: raw.buildResources.totals,
    } : null,
    moduleAttribution: raw.moduleAttribution ? {
      source: raw.moduleAttribution.source,
      totals: raw.moduleAttribution.totals,
    } : null,
    verification,
  };
  writeOutput(result, flags.out);
  if (!verification.ok) process.exitCode = 1;
  return result;
}

async function runMap(args) {
  const { flags, positional } = parseFlags(args, {
    values: ["map", "runtime", "out"],
    boolean: [],
    aliases: { h: "help" },
  });
  if (flags.help) {
    process.stdout.write(COMMAND_USAGE.map);
    return null;
  }
  if (positional.length > 0) throw new LedgerError("BAD_ARGUMENT", `unexpected positional arguments: ${positional.join(" ")}`);
  if (!flags.map) throw new LedgerError("BAD_ARGUMENT", "map requires --map PATH");
  const absMap = path.resolve(flags.map);
  if (!fs.existsSync(absMap)) {
    throw new LedgerError("MISSING_FILE", `map not found: ${flags.map}`, { path: absMap });
  }
  let container = null;
  let runtimeBytes = undefined;
  let containerPath = null;
  if (flags.runtime) {
    const absRuntime = path.resolve(flags.runtime);
    let buffer;
    try {
      buffer = fs.readFileSync(absRuntime);
    } catch (error) {
      throw new LedgerError("MISSING_FILE", `cannot read runtime ${flags.runtime}: ${error.message}`);
    }
    container = parseContainer(buffer);
    if (container.kind === "unknown") {
      throw new LedgerError("MAP_REQUIRES_CONTAINER", `${flags.runtime} is not a recognized ELF, PE/COFF or Mach-O executable`);
    }
    runtimeBytes = buffer.length;
    containerPath = cwdRelative(absRuntime);
  }
  const mapSha256 = await sha256File(absMap);
  const attribution = await attributeLldMapFile(absMap, {
    container,
    runtimeBytes,
    mapPath: cwdRelative(absMap),
    mapSha256,
  });
  const result = {
    schemaVersion: SCHEMA_VERSION,
    kind: "ledger-map",
    generatedAt: new Date().toISOString(),
    map: {
      path: cwdRelative(absMap),
      sha256: mapSha256,
      format: "lld",
      runtime: containerPath,
    },
    attribution,
  };
  writeOutput(result, flags.out);
  return result;
}

async function main(argv) {
  if (argv.length === 0 || argv[0] === "--help" || argv[0] === "-h" || argv[0] === "help") {
    process.stdout.write(USAGE);
    return undefined;
  }
  const command = argv[0];
  const rest = argv.slice(1);
  switch (command) {
    case "measure": return runMeasure(rest);
    case "compare": return runCompare(rest);
    case "suite": return runSuite(rest);
    case "aggregate":
    case "summary": return runAggregate(rest);
    case "verify": return runVerify(rest);
    case "map": return runMap(rest);
    default:
      throw new LedgerError("BAD_ARGUMENT", `unknown command ${JSON.stringify(command)} (expected measure, compare, suite, aggregate, verify, or map)`);
  }
}

try {
  await main(process.argv.slice(2));
} catch (error) {
  if (error instanceof LedgerError) {
    process.stderr.write(`ledger: ${error.code}: ${error.message}\n`);
  } else {
    process.stderr.write(`ledger: UNEXPECTED: ${error?.stack ?? error}\n`);
  }
  process.exitCode = 1;
}
