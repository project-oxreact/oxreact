// SPDX-License-Identifier: MIT
// Artifact, lockfile, catalog, V8-exclusion audit, and signed-artifact
// provenance collector and verifier for the M3/M8 compatibility matrix.
// Never fabricates production signatures or accepts mismatched digests.

import fs from "node:fs";
import path from "node:path";

import { sha256File } from "./matrix-pack.mjs";
import { REPO_ROOT } from "./matrix-runtime.mjs";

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

/**
 * Verifies local catalog (`catalog.json`) and sibling `<image>.audit.json`
 * provenance for a compact runtime binary.
 * Fails closed on schema mismatch, unlisted variant, failing audit, V8 leak,
 * or SHA-256 mismatch between the runtime binary and its audit report.
 */
export function verifyCatalogProvenance({
  runtimeBin,
  runtimeSha256,
  catalogPath = null,
}) {
  const resolvedRuntime = path.resolve(runtimeBin);
  const autoCatalog = path.join(path.dirname(resolvedRuntime), "catalog.json");
  const targetCatalog = catalogPath ? path.resolve(catalogPath) : fs.existsSync(autoCatalog) ? autoCatalog : null;

  if (!targetCatalog) {
    return {
      status: "not-supplied",
      present: false,
      valid: null,
      catalogPath: null,
      errors: [],
    };
  }
  if (!fs.existsSync(targetCatalog)) {
    return {
      status: "invalid",
      present: false,
      valid: false,
      catalogPath: targetCatalog,
      errors: [`Catalog file does not exist: ${targetCatalog}`],
    };
  }

  const errors = [];
  let catalog;
  try {
    catalog = readJsonStrict(targetCatalog);
  } catch (err) {
    return {
      status: "invalid",
      present: true,
      valid: false,
      catalogPath: targetCatalog,
      errors: [`Invalid catalog JSON: ${err.message}`],
    };
  }

  if (catalog.schema !== 1) errors.push(`Unsupported catalog schema ${JSON.stringify(catalog.schema)} (expected 1)`);
  if (typeof catalog.revision !== "string" || !catalog.revision.trim()) {
    errors.push("Catalog is missing non-empty revision");
  }
  if (typeof catalog.toolchain !== "string" || !catalog.toolchain.trim()) {
    errors.push("Catalog is missing non-empty toolchain");
  }
  const imageName = path.basename(resolvedRuntime);
  const variants = Array.isArray(catalog.variants) ? catalog.variants : [];
  if (!variants.includes(imageName)) {
    errors.push(`Runtime image ${JSON.stringify(imageName)} is not listed in catalog variants (${JSON.stringify(variants)})`);
  }

  const auditPath = path.join(path.dirname(targetCatalog), `${imageName}.audit.json`);
  let auditSummary = null;
  if (!fs.existsSync(auditPath)) {
    errors.push(`Missing sibling V8-exclusion audit report: ${auditPath}`);
  } else {
    try {
      const audit = readJsonStrict(auditPath);
      const auditedSha = audit.evidence?.binary?.sha256 ?? null;
      const v8Detected = audit.evidence?.binary?.v8Detected ?? null;
      auditSummary = {
        path: auditPath,
        sha256: sha256File(auditPath),
        schema: audit.schema ?? null,
        milestone: audit.milestone ?? null,
        verdict: audit.verdict ?? null,
        passed: audit.passed === true,
        binarySha256: auditedSha,
        v8Detected,
      };
      if (audit.schema !== "oxreact-v8-exclusion-audit/1") {
        errors.push(`Unexpected audit schema ${JSON.stringify(audit.schema)}`);
      }
      if (audit.verdict !== "pass" || audit.passed !== true) {
        errors.push(`Sibling V8-exclusion audit did not pass (verdict=${audit.verdict})`);
      }
      if (v8Detected !== false) {
        errors.push(`Sibling V8-exclusion audit did not confirm v8Detected=false (got ${JSON.stringify(v8Detected)})`);
      }
      if (runtimeSha256 && auditedSha !== runtimeSha256) {
        errors.push(
          `Catalog audit binary SHA-256 mismatch: audit has ${auditedSha}, selected runtime has ${runtimeSha256}`,
        );
      }
    } catch (err) {
      errors.push(`Invalid sibling audit JSON (${auditPath}): ${err.message}`);
    }
  }

  return {
    status: errors.length === 0 ? "verified" : "invalid",
    present: true,
    valid: errors.length === 0,
    catalogPath: targetCatalog,
    catalogSha256: sha256File(targetCatalog),
    revision: catalog.revision ?? null,
    toolchain: catalog.toolchain ?? null,
    variants,
    imageName,
    audit: auditSummary,
    errors,
  };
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
  catalogPath = null,
  signingPaths = [],
  extraBoundArtifacts = [],
} = {}) {
  const lockfiles = collectLockfileProvenance(repoRoot);
  const catalog = verifyCatalogProvenance({ runtimeBin, runtimeSha256, catalogPath });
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
