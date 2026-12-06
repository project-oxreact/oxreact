// SPDX-License-Identifier: MIT
// Unit tests for packages/strange-quark defineConfig and resolveConfig.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { defineConfig, resolveConfig } from "../dist/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const loadConfigBin = path.resolve(__dirname, "../dist/load-config.js");

test("defineConfig returns valid config and rejects malformed inputs", () => {
  const cfg = defineConfig({
    name: "my-app",
    window: { width: 1024, height: 768 },
    build: { env: { NODE_ENV: "production" } },
  });
  assert.equal(cfg.name, "my-app");
  assert.throws(() => defineConfig({ build: { developerHooks: "false" } }), TypeError);
  assert.throws(() => defineConfig({ window: { width: -10 } }), RangeError);
  assert.throws(() => defineConfig({ name: "" }), TypeError);
});

test("resolveConfig infers defaults from package.json when no squark.config exists", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "squark-cfg-default-"));
  try {
    fs.writeFileSync(
      path.join(dir, "package.json"),
      JSON.stringify({ name: "@scope/demo-app" }),
    );
    const resolved = await resolveConfig(dir);
    assert.equal(resolved.name, "demo-app");
    assert.equal(resolved.icon, null);
    assert.equal(resolved.configPath, null);
    assert.deepEqual(resolved.window, {
      title: "demo-app",
      width: 1280,
      height: 800,
      resizable: true,
      icon: null,
    });
    assert.equal(resolved.build.entryHtml, "index.html");
    assert.equal(resolved.build.includeSourcemaps, false);
    assert.equal(resolved.build.developerHooks, false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("resolveConfig loads squark.config.ts and load-config.js emits JSON", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "squark-cfg-ts-"));
  try {
    fs.writeFileSync(
      path.join(dir, "squark.config.ts"),
      `export default {
        name: "excalidraw-demo",
        window: { title: "Excalidraw", width: 1440, height: 900 },
        build: {
          command: "echo custom-build",
          developerHooks: true,
          distDir: "build",
          env: { VITE_APP_ENABLE_PWA: "false" },
        },
        network: { allow: ["https://example.com"] },
      };\n`,
    );
    const resolved = await resolveConfig(dir);
    assert.equal(resolved.name, "excalidraw-demo");
    assert.equal(resolved.window.width, 1440);
    assert.equal(resolved.build.distDir, "build");
    assert.equal(resolved.build.env.VITE_APP_ENABLE_PWA, "false");
    assert.deepEqual(resolved.network.allow, ["https://example.com"]);

    const stdout = execFileSync(process.execPath, [loadConfigBin, dir], { encoding: "utf8" });
    const parsed = JSON.parse(stdout);
    assert.equal(parsed.name, "excalidraw-demo");
    assert.equal(parsed.build.command, "echo custom-build");
    assert.equal(parsed.build.developerHooks, true);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("resolveConfig loads squark.config.json and rejects missing explicit path", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "squark-cfg-json-"));
  try {
    fs.writeFileSync(
      path.join(dir, "squark.config.json"),
      JSON.stringify({ name: "json-app", build: { includeSourcemaps: true } }),
    );
    const resolved = await resolveConfig(dir);
    assert.equal(resolved.name, "json-app");
    assert.equal(resolved.build.includeSourcemaps, true);
    await assert.rejects(
      () => resolveConfig(dir, { configPath: "does-not-exist.ts" }),
      /Config file not found/,
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("defineConfig accepts native modules and preludes, and rejects malformed ones", () => {
  const cfg = defineConfig({
    native: { crate: "native", modules: ["demo"], squarkSource: "../strange-quark" },
    preludes: [{ file: "@acme/shim/dist/shim.js", globals: { __ACME__: { module: "demo" } } }],
  });
  assert.deepEqual(cfg.native?.modules, ["demo"]);
  assert.throws(() => defineConfig({ native: { crate: "" } }), TypeError);
  assert.throws(() => defineConfig({ native: { modules: ["a", 1] } }), TypeError);
  assert.throws(() => defineConfig({ preludes: [{ file: "" }] }), TypeError);
  assert.throws(() => defineConfig({ preludes: [{ file: "x.js", globals: [] }] }), TypeError);
  assert.throws(() => defineConfig({ preludes: {} }), TypeError);
});

test("defineConfig and resolveConfig handle icon and window.icon", async () => {
  const cfg = defineConfig({
    icon: "./assets/app.png",
    window: { icon: "./assets/window.png" },
  });
  assert.equal(cfg.icon, "./assets/app.png");
  assert.equal(cfg.window?.icon, "./assets/window.png");
  assert.throws(() => defineConfig({ icon: "" }), TypeError);
  assert.throws(() => defineConfig({ icon: "   " }), TypeError);
  assert.throws(() => defineConfig({ window: { icon: "" } }), TypeError);

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "squark-cfg-icon-"));
  try {
    fs.writeFileSync(
      path.join(dir, "squark.config.json"),
      JSON.stringify({
        name: "icon-app",
        icon: "./app.png",
        window: { icon: "./win.png" },
      }),
    );
    const resolved = await resolveConfig(dir);
    assert.equal(resolved.icon, "./app.png");
    assert.equal(resolved.window.icon, "./win.png");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("shell options resolve identically for the npm and Rust CLI entry points", async t => {
  const cases = JSON.parse(fs.readFileSync(new URL("../../../tests/fixtures/shell/config-cases.json", import.meta.url), "utf8"));
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "squark-shell-config-"));
  t.after(() => fs.rmSync(dir, {recursive: true, force: true}));
  assert.equal((await resolveConfig(dir)).shell, undefined);
  for (const [config, expected] of cases.valid) {
    fs.writeFileSync(path.join(dir, "squark.config.json"), JSON.stringify(config));
    assert.deepEqual((await resolveConfig(dir)).shell, expected);
  }
  for (const shell of cases.invalid) assert.throws(() => defineConfig({shell}), TypeError);
});

test("distribution resolves app identity and preserves prerelease and build metadata", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sq-distribution-"));
  try {
    fs.writeFileSync(path.join(dir, "package.json"), JSON.stringify({
      name: "@acme/notes_ui", version: "2.4.0-rc.1+build.7", author: { name: "Acme" },
    }));
    assert.deepEqual((await resolveConfig(dir)).distribution, {
      identifier: "app.strange-quark.notes-ui", displayName: "notes_ui", publisher: "Acme",
      version: "2.4.0-rc.1+build.7", macOS: { buildNumber: "2.4.0" }, categories: ["Utility"], licenseFile: null,
    });
    for (const distribution of [
      { identifier: "org..app" }, { identifier: "org." + "x".repeat(125) },
      { version: "01.0.0" }, { version: "1.0.0-01" }, { categories: ["Utility;Game"] },
      { macOS: { buildNumber: "2.4.0-rc" } }, { displayName: "two\nlines" },
    ]) assert.throws(() => defineConfig({ distribution }), TypeError);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("macOS signing selectors survive config resolution", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sq-mac-signing-"));
  try {
    const signing = {macOS: {identity: "Developer ID Application: Example", notaryProfile: "release"}};
    fs.writeFileSync(path.join(dir, "squark.config.json"), JSON.stringify({distribution: {signing}}));
    assert.deepEqual((await resolveConfig(dir)).distribution.signing, signing);
    for (const macOS of [{identity: "-"}, {identity: null}, {notaryProfile: "\n"}, {password: "invalid"}]) {
      assert.throws(() => defineConfig({distribution: {signing: {macOS}}}), TypeError);
    }
  } finally {
    fs.rmSync(dir, {recursive: true, force: true});
  }
});

test("Windows signing selects a certificate and HTTPS timestamp service", async () => {
  const windows = {thumbprint: "ab".repeat(20), timestampUrl: "https://tsa.example/rfc3161"};
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sq-win-signing-"));
  try {
    fs.writeFileSync(path.join(dir, "squark.config.json"), JSON.stringify({distribution: {signing: {windows}}}));
    assert.deepEqual((await resolveConfig(dir)).distribution.signing.windows, windows);
    for (const invalid of [{thumbprint: "bad"}, {timestampUrl: "http://tsa.example"}, {timestampUrl: "https://user@tsa.example"}, {privateKey: "secret"}]) {
      assert.throws(() => defineConfig({distribution: {signing: {windows: invalid}}}), TypeError);
    }
  } finally {
    fs.rmSync(dir, {recursive: true, force: true});
  }
});

test("defineConfig validates updater endpoint and ml-dsa-65 public key", () => {
  const validKey = "ml-dsa-65:" + Buffer.alloc(1952, 7).toString("base64");
  const cfg = defineConfig({
    updater: { endpoint: "https://updates.example.com/latest.json", publicKey: validKey },
  });
  assert.equal(cfg.updater?.endpoint, "https://updates.example.com/latest.json");
  assert.throws(
    () => defineConfig({ updater: { endpoint: "http://updates.example.com/latest.json", publicKey: validKey } }),
    TypeError,
  );
  assert.throws(
    () => defineConfig({ updater: { endpoint: "https://user:pass@updates.example.com/latest.json", publicKey: validKey } }),
    TypeError,
  );
  assert.throws(
    () => defineConfig({ updater: { endpoint: "https://updates.example.com/latest.json", publicKey: "ed25519:AAAA" } }),
    TypeError,
  );
  assert.throws(
    () => defineConfig({ updater: { endpoint: "https://updates.example.com/latest.json", publicKey: "ml-dsa-65:AAAA" } }),
    TypeError,
  );
});

test("updater accepts one to four distinct public keys, as publicKey or publicKeys", async () => {
  const key = seed => "ml-dsa-65:" + Buffer.alloc(1952, seed).toString("base64");
  const endpoint = "https://updates.example.com/latest.json";
  for (const count of [1, 2, 3, 4]) {
    const publicKeys = Array.from({length: count}, (_, i) => key(i + 1));
    assert.deepEqual(defineConfig({updater: {endpoint, publicKeys}}).updater.publicKeys, publicKeys);
  }
  const invalid = {
    "both spellings": {endpoint, publicKey: key(1), publicKeys: [key(2)]},
    "neither": {endpoint},
    "empty list": {endpoint, publicKeys: []},
    "not a list": {endpoint, publicKeys: key(1)},
    "five keys": {endpoint, publicKeys: [1, 2, 3, 4, 5].map(key)},
    "duplicate": {endpoint, publicKeys: [key(1), key(2), key(1)]},
    "malformed entry": {endpoint, publicKeys: [key(1), "ml-dsa-65:AAAA"]},
    "other scheme": {endpoint, publicKeys: ["ed25519:AAAA"]},
    "non-string entry": {endpoint, publicKeys: [key(1), 7]},
  };
  for (const [name, updater] of Object.entries(invalid)) {
    assert.throws(() => defineConfig({updater}), TypeError, name);
  }

  // The resolved config keeps the spelling it was given, trimmed.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sq-updater-keys-"));
  try {
    fs.writeFileSync(path.join(dir, "squark.config.json"), JSON.stringify({updater: {endpoint, publicKeys: [` ${key(1)} `, key(2)]}}));
    assert.deepEqual((await resolveConfig(dir)).updater, {endpoint, publicKeys: [key(1), key(2)]});
    fs.writeFileSync(path.join(dir, "squark.config.json"), JSON.stringify({updater: {endpoint, publicKey: ` ${key(3)} `}}));
    assert.deepEqual((await resolveConfig(dir)).updater, {endpoint, publicKey: key(3)});
  } finally {
    fs.rmSync(dir, {recursive: true, force: true});
  }
});
