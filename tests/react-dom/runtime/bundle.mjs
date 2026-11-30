// SPDX-License-Identifier: MIT
// Builds the runtime lane's script from a record run: the transformed
// modules and resolutions Jest used, the packages Jest itself runs outside
// the test realm (expect, jest-mock, @jest/fake-timers), and the harness.
// Paths become POSIX paths under a virtual /react root so the bundle is the
// same on every platform.

import { readdirSync, readFileSync, statSync } from "node:fs";
import { createRequire, isBuiltin } from "node:module";
import { isAbsolute, join, relative, resolve, sep } from "node:path";

export const VIRTUAL_ROOT = "/react";
const OUTER_PACKAGES = ["expect", "jest-mock", "@jest/fake-timers"];
const harness = new URL("./harness/", import.meta.url);

/** The virtual path of a file inside the React checkout. */
export function virtualPath(source, file) {
  const rel = relative(source, file);
  if (rel === "" || rel.startsWith("..") || isAbsolute(rel)) throw new Error(`${file} is outside the React checkout ${source}`);
  return `${VIRTUAL_ROOT}/${rel.split(sep).join("/")}`;
}

function readJsonLines(file) {
  return readFileSync(file, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line));
}

/** Literal require() specifiers in a CommonJS file. */
export function requireSpecifiers(code) {
  return [...code.matchAll(/\brequire\(\s*(["'])([^"'\n]+)\1\s*\)/g)].map(match => match[2]);
}

function listFiles(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name === ".git") continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) listFiles(path, out);
    else if (entry.isFile()) out.push(path);
  }
  return out;
}

/** The lane's data: modules, resolutions and configuration. */
export function laneData({ source, record, env }) {
  const v = file => virtualPath(source, file);
  const inside = file => { const rel = relative(source, file); return !rel.startsWith("..") && !isAbsolute(rel); };
  const transformed = {};
  for (const { file, code } of readJsonLines(join(record, "transforms.jsonl"))) {
    if (inside(file)) transformed[v(file)] = code;
  }
  const sources = {};
  const inner = new Map();
  for (const { basedir, request, conditions, file } of readJsonLines(join(record, "resolutions.jsonl"))) {
    // Jest's own modules resolve without the test environment's conditions.
    if (conditions === null || !inside(basedir)) continue;
    const virtualRequest = isAbsolute(request) && inside(request) ? v(request) : request;
    inner.set(`${v(basedir)}\0${virtualRequest}`, [v(basedir), virtualRequest, file === null ? null : v(file)]);
    if (file !== null && file.includes(`${sep}node_modules${sep}`) && !file.endsWith(".node")) {
      sources[v(file)] = readFileSync(file, "utf8");
    }
  }

  // Node loads Jest's outer packages; resolve their literal requires the
  // same way, from the React checkout's node_modules.
  const outer = [];
  const from = join(source, "node_modules", ".lane");
  const queue = OUTER_PACKAGES.map(name => [from, name]);
  const seen = new Set();
  while (queue.length > 0) {
    const [parent, request] = queue.shift();
    let file;
    try {
      file = createRequire(parent).resolve(request);
    } catch {
      continue;
    }
    outer.push([v(parent), request, v(file)]);
    if (seen.has(file)) continue;
    seen.add(file);
    const code = readFileSync(file, "utf8");
    sources[v(file)] = code;
    if (!file.endsWith(".js") && !file.endsWith(".cjs")) continue;
    for (const specifier of new Set(requireSpecifiers(code))) {
      if (!isBuiltin(specifier)) queue.push([file, specifier]);
    }
  }

  const jestConfig = createRequire(import.meta.url)(join(source, "scripts/jest/config.source.js"));
  // jest-haste-map's packages: every package.json under Jest's roots,
  // outside node_modules and the configured ignore patterns.
  const posix = path => path.split(sep).join("/");
  const ignored = jestConfig.modulePathIgnorePatterns.map(pattern => new RegExp(pattern.replace("<rootDir>", RegExp.escape(posix(source)))));
  const haste = {};
  for (const file of [...listFiles(join(source, "packages")), ...listFiles(join(source, "scripts"))]) {
    if (!file.endsWith(`${sep}package.json`) || ignored.some(pattern => pattern.test(posix(file)))) continue;
    const { name } = JSON.parse(readFileSync(file, "utf8"));
    if (typeof name === "string" && !Object.hasOwn(haste, name)) haste[name] = v(join(file, ".."));
  }
  const files = [...listFiles(join(source, "packages")), ...listFiles(join(source, "scripts"))].map(v);
  for (const file of [...Object.keys(transformed), ...Object.keys(sources)]) files.push(file);
  return {
    root: VIRTUAL_ROOT,
    sources,
    transformed,
    inner: [...inner.values()],
    outer,
    files: [...new Set(files)].sort(),
    haste,
    config: {
      env,
      // Jest's default; React's configuration keeps it.
      testTimeout: 5000,
      setupFiles: jestConfig.setupFiles.map(v),
      setupFilesAfterEnv: jestConfig.setupFilesAfterEnv.map(v),
    },
  };
}

/** The script squark-js evaluates: data, Node shims, the Jest runtime and the driver. */
export function laneScript(data) {
  const part = name => readFileSync(new URL(name, harness), "utf8");
  return [
    "// Generated by tests/react-dom/runtime/bundle.mjs from a recorded Jest run.",
    "globalThis.__reactLane = (() => {",
    `const data = ${JSON.stringify(data)};`,
    part("node-core.js"),
    part("lane.js"),
    part("driver.js"),
    "return driver;",
    "})();",
    "",
  ].join("\n");
}

export function suiteManifest(source, cases) {
  const suites = new Map();
  for (const { suite, name } of cases) {
    const file = resolve(source, "packages/react-dom/src/__tests__", suite);
    if (!statSync(file, { throwIfNoEntry: false })) throw new Error(`Missing suite ${suite}`);
    const testPath = virtualPath(source, file);
    if (!suites.has(suite)) suites.set(suite, { suite, testPath, names: [] });
    suites.get(suite).names.push(name);
  }
  return [...suites.values()];
}

