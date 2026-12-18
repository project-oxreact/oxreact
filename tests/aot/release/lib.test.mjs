// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import {
  createTempWorkspace,
  inspectExecutable,
  inspectPng,
  isCleanRejection,
  parseArgs,
  readPack,
  runProcess,
  sha256Text,
  validateDescriptor,
} from "../../../scripts/aot/release-lib.mjs";
import {
  descriptorForHost,
  encodePack,
  fakePng,
  tempDir,
  writeTinyElf,
} from "./helpers.mjs";

test("parseArgs handles repeated, numeric, boolean and error cases", () => {
  const parsed = parseArgs(
    ["--out", "file.json", "--timeout=12", "--flag", "--repeat", "a", "--repeat=b"],
    {
      out: { type: "string", required: true },
      timeout: { type: "number" },
      flag: { type: "boolean" },
      repeat: { type: "string", multiple: true },
    },
  );
  assert.equal(parsed.out, "file.json");
  assert.equal(parsed.timeout, 12);
  assert.equal(parsed.flag, true);
  assert.deepEqual(parsed.repeat, ["a", "b"]);
  assert.throws(() => parseArgs(["--unknown"], {}), /unknown option/);
  assert.throws(() => parseArgs(["--out"], { out: { type: "string" } }), /missing value/);
  assert.throws(() => parseArgs([], { out: { type: "string", required: true } }), /missing required/);
  assert.throws(() => parseArgs(["--timeout", "nope"], { timeout: { type: "number" } }), /invalid number/);
  assert.throws(() => parseArgs(["positional"], {}), /unexpected positional/);
});

test("descriptor validation enforces schema, engine, and host architecture", () => {
  const good = descriptorForHost();
  const valid = validateDescriptor(good, {
    expectedArch: good.arch,
    expectedOs: good.os,
  });
  assert.equal(valid.ok, true, valid.errors.join("; "));

  const wrongEngine = validateDescriptor({ ...good, engine: "v8" }, { expectedArch: good.arch, expectedOs: good.os });
  assert.equal(wrongEngine.ok, false);
  assert.match(wrongEngine.errors.join("; "), /quickjs-ng/);

  const wrongRuntime = validateDescriptor({ ...good, runtime: "reference" }, { expectedArch: good.arch, expectedOs: good.os });
  assert.equal(wrongRuntime.ok, false);

  const wrongHost = validateDescriptor(good, { expectedArch: "aarch64", expectedOs: "windows" });
  assert.equal(wrongHost.ok, false);
  assert.match(wrongHost.errors.join("; "), /does not match host/);

  const missing = validateDescriptor({ ...good, engineBuild: undefined }, { expectedArch: good.arch, expectedOs: good.os });
  assert.equal(missing.ok, false);
  assert.match(missing.errors.join("; "), /engineBuild/);
});

test("inspectExecutable recognizes a real tiny ELF fixture and rejects unknown files", (t) => {
  if (process.platform !== "linux" || process.arch !== "x64") {
    t.skip("tiny ELF fixture is linux-x64 only");
    return;
  }
  const dir = tempDir(t);
  const executable = writeTinyElf(path.join(dir, "tiny"), "hello-release\n");
  const info = inspectExecutable(executable);
  assert.equal(info.format, "elf");
  assert.equal(info.arch, "x86_64");
  assert.equal(info.bits, 64);
  assert.equal(info.endian, "little");
  assert.equal(execFileSync(executable, { encoding: "utf8" }), "hello-release\n");
  const unknown = path.join(dir, "text");
  fs.writeFileSync(unknown, "not an executable\n");
  assert.equal(inspectExecutable(unknown).format, "unknown");
});

test("readPack is bounds-checked and parses entries and manifests", (t) => {
  const dir = tempDir(t);
  const bytes = encodePack([
    { path: "/index.html", data: "<h1>ok</h1>" },
    { path: "/__oxreact/manifest.json", data: '{"app_name":"demo"}' },
  ]);
  const file = path.join(dir, "good.oxpak");
  fs.writeFileSync(file, bytes);
  const entries = readPack(file);
  assert.equal(entries.length, 2);
  assert.equal(entries[0].path, "/index.html");
  assert.equal(entries[0].data.toString("utf8"), "<h1>ok</h1>");

  assert.throws(() => readPack(Buffer.from("nope")), /shorter than its header/);
  const wrongMagic = Buffer.from(bytes);
  wrongMagic.write("NOPE", 0, "latin1");
  assert.throws(() => readPack(wrongMagic), /not an OXPK archive/);
  const hugeCount = Buffer.from(bytes);
  hugeCount.writeUInt32LE(0xffffffff, 8);
  assert.throws(() => readPack(hugeCount), /entry count/);
  const truncated = bytes.subarray(0, bytes.length - 1);
  assert.throws(() => readPack(truncated), /out of bounds/);
});

test("isCleanRejection distinguishes clean failures from crashes, hangs and panics", () => {
  assert.equal(isCleanRejection({ ok: false, status: 1, signal: null, timedOut: false, spawnError: null, stderr: "error: bad pack\n", stdout: "" }).ok, true);
  assert.match(isCleanRejection({ ok: false, status: 0, signal: null, timedOut: false, spawnError: null, stderr: "x", stdout: "" }).reason, /unexpected exit status 0/);
  assert.match(isCleanRejection({ ok: false, status: 124, signal: null, timedOut: true, spawnError: null, stderr: "x", stdout: "" }).reason, /timed out/);
  assert.match(isCleanRejection({ ok: false, status: null, signal: "SIGSEGV", timedOut: false, spawnError: null, stderr: "x", stdout: "" }).reason, /signal/);
  assert.match(isCleanRejection({ ok: false, status: 101, signal: null, timedOut: false, spawnError: null, stderr: "thread 'main' panicked at boom", stdout: "" }).reason, /panicked/);
  assert.match(isCleanRejection({ ok: false, status: 1, signal: null, timedOut: false, spawnError: null, stderr: "   ", stdout: "" }).reason, /without an error diagnostic/);
});

test("inspectPng reads dimensions and rejects non-PNG files", (t) => {
  const dir = tempDir(t);
  const file = path.join(dir, "shot.png");
  fs.writeFileSync(file, fakePng(400, 300));
  const info = inspectPng(file);
  assert.equal(info.width, 400);
  assert.equal(info.height, 300);
  assert.equal(info.size, 2081);
  const bad = path.join(dir, "bad.png");
  fs.writeFileSync(bad, "not a png");
  assert.throws(() => inspectPng(bad), /not a PNG/);
});

test("runProcess times out a hanging process and reports a clean status", async (t) => {
  const dir = tempDir(t);
  const script = path.join(dir, "hang.mjs");
  fs.writeFileSync(script, `console.log("started"); while (true) {}\n`);
  const result = await runProcess(process.execPath, [script], { timeoutMs: 200 });
  assert.equal(result.timedOut, true);
  assert.equal(result.status, 124);
  assert.equal(result.ok, false);
  assert.match(result.stdout, /started/);
});

test("createTempWorkspace only removes the directory it created", (t) => {
  const base = tempDir(t);
  const workspace = createTempWorkspace(base, "owned-");
  fs.writeFileSync(path.join(workspace.dir, "file.txt"), "x");
  assert.equal(workspace.cleanup(), true);
  assert.equal(fs.existsSync(workspace.dir), false);
  assert.equal(workspace.cleanup(), true);
  assert.equal(fs.existsSync(base), true);
  assert.equal(sha256Text("abc").length, 64);
});
