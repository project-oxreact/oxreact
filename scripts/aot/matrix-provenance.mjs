// SPDX-License-Identifier: MIT
// Artifact, lockfile, catalog, V8-exclusion audit, and signed-artifact
// provenance collector and verifier for the M3/M8 compatibility matrix.
// Never fabricates production signatures or accepts mismatched digests.

import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { sha256File, sha256Hex } from "./matrix-pack.mjs";
import {
  COMPACT_ABI_MARKER_PREFIX, COMPACT_DEV_MARKER, COMPACT_SEALED_MARKER,
  REPO_ROOT, expectedRustArch, expectedRustOs, resolveExecutablePath,
} from "./matrix-runtime.mjs";

export const LOCKFILE_PATHS = Object.freeze([
  "Cargo.lock",
  "package-lock.json",
  "rust-toolchain.toml",
]);

function readJsonStrict(filePath) {
  return JSON.parse(fs.readFileSync(filePath, "utf8"));
}

/**
 * Collects SHA-256 digests and sizes for the repository's pinned lockfiles.
 */
export function collectLockfileProvenance(repoRoot = REPO_ROOT) {
  const lockfiles = {};
  const missing = [];
  for (const rel of LOCKFILE_PATHS) {
    const abs = path.join(repoRoot, rel);
    if (fs.existsSync(abs) && fs.statSync(abs).isFile()) {
      lockfiles[rel] = {
        present: true,
        sizeBytes: fs.statSync(abs).size,
        sha256: sha256File(abs),
      };
    } else {
      lockfiles[rel] = { present: false, sizeBytes: null, sha256: null };
      missing.push(rel);
    }
  }
  return {
    complete: missing.length === 0,
    missing,
    files: lockfiles,
  };
}

// Catalog ids never contain directory components or a platform suffix.
const profiles = new Map([
  ["oxreact-compact-window", { developerTools: false, uiirReceiver: false }],
  ["oxreact-compact", { developerTools: true, uiirReceiver: false }],
  ["oxreact-compact-uiir", { developerTools: true, uiirReceiver: true }],
]);

function readCatalogRecord(file) {
  const stat = fs.statSync(file);
  if (!stat.isFile() || stat.size > 16 * 1024 * 1024) {
    throw new Error(`Invalid or oversized catalog record: ${file}`);
  }
  const data = fs.readFileSync(file);
  const text = new TextDecoder("utf-8", { fatal: true }).decode(data);
  return { record: JSON.parse(text), sha256: sha256Hex(data) };
}

// Hash the exact bytes scanned, including when the caller supplied a prior
// probe digest. Do not execute a sibling or trust a probe for a different file.
// Keep incomplete markers across chunk boundaries even in large debug images.
function inspectTemplate(file, profile, strict, descriptor) {
  const prefix = "OXREACT_COMPACT_CAPS_";
  if (descriptor != null && (descriptor.engine !== "quickjs-ng" ||
      typeof descriptor.engineBuild !== "string" || !descriptor.engineBuild.startsWith("quickjs-ng/"))) {
    throw new Error("Invalid QuickJS-ng runtime descriptor");
  }
  const abi = COMPACT_ABI_MARKER_PREFIX + (descriptor?.engineBuild ?? "quickjs-ng/");
  const markers = [abi, COMPACT_DEV_MARKER, COMPACT_SEALED_MARKER];
  const found = new Set();
  const hash = createHash("sha256");
  const overlap = Math.max(prefix.length + 7, ...markers.map((m) => Buffer.byteLength(m))) - 1;
  const buffer = Buffer.allocUnsafe(1024 * 1024 + overlap);
  const fd = fs.openSync(file, "r");
  let capabilities = null;
  let sizeBytes = 0;
  let carry = 0;
  try {
    for (;;) {
      const count = fs.readSync(fd, buffer, carry, buffer.length - carry, null);
      sizeBytes += count;
      hash.update(buffer.subarray(carry, carry + count));
      const chunk = buffer.subarray(0, carry + count);
      for (const marker of markers) {
        if (!found.has(marker) && chunk.includes(marker)) found.add(marker);
      }
      const end = count === 0 ? chunk.length : Math.max(0, chunk.length - overlap);
      for (let i = chunk.indexOf(prefix); i >= 0 && i < end; i = chunk.indexOf(prefix, i + 1)) {
        if (capabilities) throw new Error("Duplicate runtime capability record");
        const offset = i + prefix.length;
        const bits = /^V1:([01])([01])([01])\0$/.exec(chunk.toString("latin1", offset, offset + 7));
        if (!bits) throw new Error("Malformed or unsupported runtime capability record");
        capabilities = { schema: 1, developerTools: bits[1] === "1", uiirReceiver: bits[2] === "1", appRuntime: bits[3] === "1" };
      }
      if (count === 0) break;
      carry = chunk.length - end;
      buffer.copy(buffer, 0, end, chunk.length);
    }
  } finally {
    fs.closeSync(fd);
  }
  if (strict && !capabilities) throw new Error("Schema 2 requires the runtime capability record v1");
  if (capabilities) {
    if (capabilities.appRuntime || capabilities.developerTools !== profile.developerTools ||
        capabilities.uiirReceiver !== profile.uiirReceiver) {
      throw new Error("Runtime capabilities do not match the catalog profile");
    }
    if (!found.has(abi) || found.has(COMPACT_DEV_MARKER) !== profile.developerTools ||
        found.has(COMPACT_SEALED_MARKER) === profile.developerTools) {
      throw new Error("Runtime capabilities conflict with the compact QuickJS-ng ABI");
    }
    if (descriptor && Object.entries(capabilities).some(([key, value]) => descriptor.capabilities?.[key] !== value)) {
      throw new Error("Runtime descriptor disagrees with embedded capabilities");
    }
  }
  return { sha256: hash.digest("hex"), sizeBytes, capabilities };
}

function verifyAudit(record, profile, strict, os, arch) {
  const { binary, rustGraph, linkMap, runtimeTrace } = record?.evidence ?? {};
  const empty = (list) => Array.isArray(list) && list.length === 0;
  if (record?.schema !== "oxreact-v8-exclusion-audit/1" || record.verdict !== "pass" ||
      record.passed !== true || typeof binary?.sha256 !== "string" || !/^[a-f0-9]{64}$/.test(binary.sha256)) {
    throw new Error("Invalid or failed V8-exclusion audit");
  }
  for (const key of ["violations", "missingEvidence", "errors"]) {
    if ((strict || key in record) && !empty(record[key])) throw new Error(`Audit has missing or nonempty ${key}`);
  }
  for (const layer of ["rustGraph", "binary", "imports", "linkMap", "runtimeTrace"]) {
    const evidence = record.evidence[layer];
    const needStatus = strict || evidence?.status !== undefined;
    const needVerdict = strict || layer === "binary" || evidence?.v8Detected !== undefined;
    if ((needStatus && evidence?.status !== "pass") || (needVerdict && evidence?.v8Detected !== false)) {
      throw new Error(`Missing or failed V8-exclusion layer: ${layer}`);
    }
  }
  // Historical schema 1 reports predate featureClosure. Accept them for
  // diagnostics, but never ignore a contradictory closure when provided.
  if (strict || (rustGraph && Object.hasOwn(rustGraph, "featureClosure"))) {
    const closure = rustGraph?.featureClosure;
    const active = closure?.activeFeatures;
    if (closure?.verified !== true || !empty(closure.violations) || !Array.isArray(active) ||
        active.includes("uiir") !== profile.uiirReceiver ||
        active.includes("developer-tools") !== profile.developerTools ||
        (active.includes("default") && !profile.developerTools) ||
        active.some((name) => !["default", "developer-tools", "uiir"].includes(name))) {
      throw new Error("Catalog audit feature closure mismatch");
    }
  }
  if (!strict) return;
  if (record.package !== "oxreact-compact" || rustGraph.root?.name !== record.package ||
      linkMap.scanComplete !== true || binary.bits !== 64 || binary.endian !== "le" ||
      binary.architecture !== arch || binary.format !== { linux: "elf", windows: "pe", macos: "macho" }[os] ||
      !Number.isSafeInteger(binary.sizeBytes) || binary.sizeBytes <= 0 ||
      binary.markerScan?.complete !== true || binary.markerScan.bytesScanned !== binary.sizeBytes) {
    throw new Error("Incomplete or incompatible compact audit evidence");
  }
  const main = runtimeTrace.processes?.filter((p) => p?.role === "main");
  if (runtimeTrace.platform !== os || runtimeTrace.complete !== true || runtimeTrace.mainExeMatched !== true ||
      main?.length !== 1 || main[0].sha256 !== binary.sha256 || main[0].loadedComplete !== true) {
    throw new Error("Incomplete or mismatched runtime trace");
  }
}

/** Verify the local image chosen by the matrix. Schema 2 checks every
 * advertised audit, as the CLI does, then binds the selected image by digest.
 * This is an explicit image probe, not a second smallest-image selector. */
export function verifyCatalogProvenance({
  runtimeBin, runtimeSha256, runtimeSizeBytes = null, runtimeDescriptor = null, catalogPath = null,
}) {
  const resolved = resolveExecutablePath(runtimeBin);
  const catalogFile = catalogPath ? path.resolve(catalogPath) : path.join(path.dirname(resolved), "catalog.json");
  const present = fs.existsSync(catalogFile);
  if (!catalogPath && !present) {
    return { status: "not-supplied", present: false, valid: null, catalogPath: null, errors: [] };
  }
  const exe = /\.exe$/i.test(resolved);
  const basename = path.basename(resolved);
  const imageName = exe ? basename.slice(0, -4).toLowerCase() : basename;
  const os = exe ? "windows" : expectedRustOs();
  const arch = expectedRustArch();
  const errors = [];
  const result = { present, catalogPath: catalogFile, imageName, errors };
  try {
    if (!present) throw new Error(`Catalog file does not exist: ${catalogFile}`);
    const { record: catalog, sha256 } = readCatalogRecord(catalogFile);
    if (![1, 2].includes(catalog?.schema)) throw new Error("Unsupported catalog schema");
    const { schema, revision, toolchain, variants, requireUiirReceiver } = catalog;
    const strict = schema === 2;
    Object.assign(result, {
      schema, catalogSha256: sha256, revision, toolchain, variants,
      requireUiirReceiver: requireUiirReceiver ?? null,
      scope: strict ? "catalog-and-image" : "legacy-diagnostic",
    });
    const keys = ["schema", "revision", "toolchain", "variants"];
    if (strict) keys.push("requireUiirReceiver");
    if (Object.keys(catalog).some((key) => !keys.includes(key)) ||
        (strict && typeof requireUiirReceiver !== "boolean")) {
      throw new Error("Unknown catalog fields or invalid receiver policy");
    }
    for (const key of ["revision", "toolchain"]) {
      const value = catalog[key];
      if (typeof value !== "string" || !value || value.trim() !== value || /\p{Cc}/u.test(value)) {
        throw new Error(`Invalid catalog ${key}`);
      }
    }
    if (!Array.isArray(variants) || variants.length > profiles.size || new Set(variants).size !== variants.length ||
        variants.some((id) => !profiles.has(id) || (!strict && profiles.get(id).uiirReceiver))) {
      throw new Error("Invalid or repeated catalog variant");
    }
    if (!variants.includes(imageName)) throw new Error(`Runtime image ${imageName} is not listed in catalog variants`);
    const profile = profiles.get(imageName);
    if (requireUiirReceiver && !profile.uiirReceiver) throw new Error("Catalog policy requires the UIIR receiver");
    const digests = new Set();
    for (const id of strict ? variants : [imageName]) {
      const file = path.join(path.dirname(catalogFile), `${id}.audit.json`);
      if (!fs.existsSync(file)) throw new Error(`Missing sibling V8-exclusion audit report: ${file}`);
      const { record, sha256: auditHash } = readCatalogRecord(file);
      const binary = record?.evidence?.binary;
      if (id === imageName) {
        result.audit = {
          path: file, sha256: auditHash, schema: record?.schema, milestone: record?.milestone ?? null,
          verdict: record?.verdict, passed: record?.passed === true,
          binarySha256: binary?.sha256, v8Detected: binary?.v8Detected,
          activeFeatures: record?.evidence?.rustGraph?.featureClosure?.activeFeatures ?? null,
        };
      }
      try {
        verifyAudit(record, profiles.get(id), strict, os, arch);
      } catch (err) {
        throw new Error(`${id}: ${err.message}`);
      }
      if (digests.has(binary.sha256)) throw new Error("Conflicting catalog profiles for the same SHA-256");
      digests.add(binary.sha256);
      if (id !== imageName) continue;
      const image = inspectTemplate(resolved, profile, strict, runtimeDescriptor);
      result.capabilities = image.capabilities;
      if (image.sha256 !== binary.sha256 || (runtimeSha256 != null && runtimeSha256 !== image.sha256)) {
        errors.push(`Catalog audit binary SHA-256 mismatch: audit ${binary.sha256}, runtime ${image.sha256}, probe ${runtimeSha256}`);
      }
      if ((binary.sizeBytes != null && image.sizeBytes !== binary.sizeBytes) ||
          (runtimeSizeBytes != null && runtimeSizeBytes !== image.sizeBytes)) {
        errors.push("Catalog runtime size mismatch");
      }
      if (strict && runtimeDescriptor && (runtimeDescriptor.arch !== arch || runtimeDescriptor.os !== os)) {
        errors.push("Runtime descriptor target mismatch");
      }
    }
  } catch (err) {
    errors.push(err.message);
  }
  return { ...result, status: errors.length ? "invalid" : "verified", valid: errors.length === 0 };
}

/**
 * Verifies signed-artifact provenance from:
 * 1. `oxreact-aot-release-signing/1` reports (matching scripts/aot/release-gate.mjs)
 * 2. Oxreact CLI `update sign` signature fragments / `latest.json` update manifests
 *    (ML-DSA-65 `ml-dsa-65:...` signatures + SHA-256 + size)
 * 3. `release-rollback.mjs` reports containing `signing:ephemeral-signed-release`
 *
 * Strictly distinguishes `productionSigned: true` from `ephemeral` rehearsal
 * signatures. Never fabricates or upgrades ephemeral signatures to production.
 */
export function verifySignedArtifactProvenance({
  signingPaths = [],
  boundArtifacts = [],
} = {}) {
  const paths = (Array.isArray(signingPaths) ? signingPaths : [signingPaths]).filter(Boolean);
  if (paths.length === 0) {
    return {
      status: "not-supplied",
      present: false,
      valid: null,
      productionSigned: false,
      ephemeralOnly: false,
      records: [],
      errors: [],
      note: "No signed-artifact provenance report or manifest supplied.",
    };
  }

  const knownDigests = new Map();
  for (const item of boundArtifacts) {
    if (item?.sha256) {
      knownDigests.set(item.sha256.toLowerCase(), item);
    }
  }

  const records = [];
  const errors = [];
  let hasProductionVerified = false;
  let hasEphemeral = false;

  for (const rawPath of paths) {
    const resolved = path.resolve(rawPath);
    if (!fs.existsSync(resolved)) {
      errors.push(`Signing provenance file does not exist: ${resolved}`);
      records.push({ path: resolved, kind: "missing", valid: false });
      continue;
    }
    let doc;
    try {
      doc = readJsonStrict(resolved);
    } catch (err) {
      errors.push(`Invalid signing JSON (${resolved}): ${err.message}`);
      records.push({ path: resolved, kind: "invalid-json", valid: false });
      continue;
    }

    const fileDigest = sha256File(resolved);

    // Case 1: release-gate signing report (`oxreact-aot-release-signing/1`)
    if (doc.schema === "oxreact-aot-release-signing/1") {
      const recErrors = [];
      const isProduction = doc.production === true && doc.ephemeral !== true;
      const isEphemeral = doc.ephemeral === true || doc.production !== true;
      if (isEphemeral) hasEphemeral = true;
      if (doc.signed !== true || doc.verified !== true) {
        recErrors.push("signing report does not confirm signed=true and verified=true");
      }
      const artifacts = Array.isArray(doc.artifacts) ? doc.artifacts : [];
      if (artifacts.length === 0) {
        recErrors.push("signing report contains no signed artifacts");
      }
      const matchedArtifacts = [];
      for (const art of artifacts) {
        if (typeof art.sha256 !== "string" || !/^[0-9a-f]{64}$/i.test(art.sha256)) {
          recErrors.push(`artifact ${art.platform ?? "(unknown)"} has invalid sha256`);
        }
        if (art.verified !== true || typeof art.signature !== "string" || !art.signature.trim()) {
          recErrors.push(`artifact ${art.platform ?? "(unknown)"} lacks verified signature`);
        }
        const bound = art.sha256 ? knownDigests.get(art.sha256.toLowerCase()) : null;
        if (bound) {
          matchedArtifacts.push({
            label: bound.label,
            platform: art.platform ?? null,
            sha256: art.sha256.toLowerCase(),
            signaturePrefix: art.signature.includes(":") ? `${art.signature.split(":")[0]}:` : "opaque",
          });
        }
      }
      const ok = recErrors.length === 0;
      if (ok && isProduction) hasProductionVerified = true;
      for (const e of recErrors) errors.push(`${resolved}: ${e}`);
      records.push({
        path: resolved,
        sha256: fileDigest,
        kind: "release-signing-report",
        schema: doc.schema,
        production: isProduction,
        ephemeral: isEphemeral,
        artifactCount: artifacts.length,
        matchedArtifacts,
        valid: ok,
        errors: recErrors,
      });
      continue;
    }

    // Case 2: Oxreact CLI `update sign` fragment (`{ app, version, target, sha256, size, signature }`)
    if (typeof doc.signature === "string" && typeof doc.sha256 === "string" && typeof doc.target === "string") {
      const recErrors = [];
      if (!/^[0-9a-f]{64}$/i.test(doc.sha256)) {
        recErrors.push("invalid sha256 format in signature fragment");
      }
      if (!/^ml-dsa-65:[A-Za-z0-9+/=]+$/.test(doc.signature)) {
        recErrors.push("signature is not a valid ml-dsa-65 encoded string");
      }
      const bound = knownDigests.get(doc.sha256.toLowerCase()) ?? null;
      if (bound && typeof doc.size === "number" && bound.sizeBytes !== null && doc.size !== bound.sizeBytes) {
        recErrors.push(`signed artifact size mismatch: fragment has ${doc.size}, artifact has ${bound.sizeBytes}`);
      }
      const isProduction = doc.production === true && doc.ephemeral !== true;
      if (!isProduction) hasEphemeral = true;
      const ok = recErrors.length === 0;
      for (const e of recErrors) errors.push(`${resolved}: ${e}`);
      records.push({
        path: resolved,
        sha256: fileDigest,
        kind: "cli-signature-fragment",
        app: doc.app ?? null,
        version: doc.version ?? null,
        target: doc.target,
        artifactSha256: doc.sha256.toLowerCase(),
        artifactSize: doc.size ?? null,
        signaturePrefix: doc.signature.includes(":") ? `${doc.signature.split(":")[0]}:` : "unknown",
        matchedArtifact: bound?.label ?? null,
        production: isProduction,
        ephemeral: !isProduction,
        valid: ok,
        errors: recErrors,
      });
      continue;
    }

    // Case 3: Oxreact CLI `update manifest` (`latest.json` with `platforms` map)
    if (doc.platforms && typeof doc.platforms === "object" && !Array.isArray(doc.platforms)) {
      const recErrors = [];
      const entries = Object.entries(doc.platforms);
      if (entries.length === 0) recErrors.push("update manifest has empty platforms map");
      const matchedArtifacts = [];
      for (const [target, info] of entries) {
        if (!info || typeof info !== "object") {
          recErrors.push(`platform ${target} entry is not an object`);
          continue;
        }
        if (typeof info.sha256 !== "string" || !/^[0-9a-f]{64}$/i.test(info.sha256)) {
          recErrors.push(`platform ${target} missing valid sha256`);
        }
        if (typeof info.signature !== "string" || !/^ml-dsa-65:[A-Za-z0-9+/=]+$/.test(info.signature)) {
          recErrors.push(`platform ${target} missing valid ml-dsa-65 signature`);
        }
        const bound = info.sha256 ? knownDigests.get(info.sha256.toLowerCase()) : null;
        if (bound) {
          if (typeof info.size === "number" && bound.sizeBytes !== null && info.size !== bound.sizeBytes) {
            recErrors.push(`platform ${target} size mismatch (${info.size} != ${bound.sizeBytes})`);
          }
          matchedArtifacts.push({ label: bound.label, target, sha256: info.sha256.toLowerCase() });
        }
      }
      hasEphemeral = true;
      const ok = recErrors.length === 0;
      for (const e of recErrors) errors.push(`${resolved}: ${e}`);
      records.push({
        path: resolved,
        sha256: fileDigest,
        kind: "cli-update-manifest",
        version: doc.version ?? null,
        targets: entries.map(([t]) => t),
        matchedArtifacts,
        production: false,
        ephemeral: true,
        valid: ok,
        errors: recErrors,
      });
      continue;
    }

    // Case 4: `release-rollback.mjs` report (`oxreact-aot-release-rollback/1`) with ephemeral signing case
    if (doc.schema === "oxreact-aot-release-rollback/1") {
      const signCase = (doc.cases ?? []).find((c) => c.id === "signing:ephemeral-signed-release") ?? null;
      const recErrors = [];
      if (!signCase) {
        recErrors.push("rollback report does not contain signing:ephemeral-signed-release case");
      } else if (signCase.passed !== true || signCase.status !== "pass") {
        recErrors.push(`ephemeral signing rehearsal failed: ${signCase.detail ?? signCase.status}`);
      }
      hasEphemeral = true;
      const ok = recErrors.length === 0;
      for (const e of recErrors) errors.push(`${resolved}: ${e}`);
      records.push({
        path: resolved,
        sha256: fileDigest,
        kind: "rollback-ephemeral-signing",
        schema: doc.schema,
        production: false,
        ephemeral: true,
        observed: signCase?.observed ?? null,
        valid: ok,
        errors: recErrors,
      });
      continue;
    }

    errors.push(`Unrecognized signing provenance format in ${resolved}`);
    records.push({ path: resolved, sha256: fileDigest, kind: "unknown", valid: false });
  }

  const allValid = errors.length === 0 && records.length > 0;
  return {
    status: !allValid ? "invalid" : hasProductionVerified ? "production-verified" : "ephemeral-verified",
    present: true,
    valid: allValid,
    productionSigned: allValid && hasProductionVerified,
    ephemeralOnly: allValid && !hasProductionVerified && hasEphemeral,
    records,
    errors,
  };
}

/**
 * Collects complete provenance metadata (lockfiles, catalog + audit, signing)
 * for a compatibility matrix report.
 */
export function collectMatrixProvenance({
  repoRoot = REPO_ROOT,
  runtimeBin,
  runtimeSha256,
  runtimeSizeBytes = null,
  runtimeDescriptor = null,
  catalogPath = null,
  signingPaths = [],
  extraBoundArtifacts = [],
} = {}) {
  const lockfiles = collectLockfileProvenance(repoRoot);
  const catalog = verifyCatalogProvenance({ runtimeBin, runtimeSha256, runtimeSizeBytes, runtimeDescriptor, catalogPath });
  const boundArtifacts = [
    ...(runtimeSha256 ? [{ label: "runtime", path: runtimeBin, sha256: runtimeSha256, sizeBytes: runtimeSizeBytes }] : []),
    ...extraBoundArtifacts,
  ];
  const signing = verifySignedArtifactProvenance({ signingPaths, boundArtifacts });
  const errors = [...catalog.errors, ...signing.errors];
  if (!lockfiles.complete) {
    errors.push(`Missing pinned lockfiles: ${lockfiles.missing.join(", ")}`);
  }
  return {
    valid: errors.length === 0,
    lockfiles,
    catalog,
    signing,
    errors,
  };
}
