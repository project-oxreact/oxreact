// SPDX-License-Identifier: MIT
// dyld shared-cache images have an install name and UUID but no standalone
// file. Bind the trace to the system tool's output for exactly that image.
// See https://github.com/apple-oss-distributions/dyld/blob/main/other-tools/dyld_info.cpp
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { v8LibraryName, v8SymbolName } from "./audit-parse.mjs";

const uuidPattern = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i;

export function validateCacheIdentity(name, uuid) {
  if (typeof name !== "string" || !/^\/(?:System\/Library|usr\/lib)\//.test(name) ||
      path.posix.normalize(name) !== name || /[\r\n\0]/.test(name) ||
      typeof uuid !== "string" || !uuidPattern.test(uuid)) {
    throw new Error("invalid system shared-cache path or image UUID");
  }
}

export function inspectCacheReport(name, uuid, text) {
  validateCacheIdentity(name, uuid);
  const actual = text.match(/^\s*-uuid:\s*([a-f\d-]+)\s*$/im)?.[1];
  if (!actual || actual.toLowerCase() !== uuid.toLowerCase()) throw new Error("dyld image UUID mismatch: " + name);
  for (const section of ["-imports:", "-exports:", "-linked_dylibs:"]) {
    if (!text.includes(section)) throw new Error("incomplete dyld_info output for " + name + " (" + section + ")");
  }
  const findings = new Set();
  const check = (reason) => { if (reason) findings.add(reason); };
  check(v8LibraryName(name));
  for (const line of text.split("\n")) {
    check(v8SymbolName(line));
    const symbol = line.trim().split(/\s+/).at(-1);
    check(v8SymbolName(symbol.replace(/^_/, "")));
    const library = line.match(/(?:^|\s)(\/[^\n]+?\.dylib|\/[^\s]+\.framework\/[^\s]+)(?:\s|$)/);
    if (library) check(v8LibraryName(library[1]));
  }
  return {
    format: "dyld-cache", uuid, digestScope: "dyld_info UUID, dependencies, imports and exports",
    sha256: createHash("sha256").update(name).update("\0").update(text).digest("hex"),
    findings: [...findings], v8Detected: findings.size > 0,
  };
}

export function inspectSystemImage(name, uuid) {
  validateCacheIdentity(name, uuid);
  if (process.platform !== "darwin") throw new Error("dyld cache inspection requires macOS");
  try {
    fs.lstatSync(name);
    throw new Error("standalone image must undergo file inspection: " + name);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }
  const result = spawnSync("/usr/bin/xcrun",
    ["dyld_info", "-uuid", "-linked_dylibs", "-imports", "-exports", name],
    { encoding: "utf8", maxBuffer: 64 * 1024 ** 2, timeout: 20_000 });
  if (result.status !== 0) throw new Error("dyld_info failed for " + name + ": " + (result.error ?? result.stderr));
  return inspectCacheReport(name, uuid, result.stdout);
}
