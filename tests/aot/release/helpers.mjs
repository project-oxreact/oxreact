// SPDX-License-Identifier: MIT
// Shared fixtures for the release harness tests. All files live in temporary
// directories created by the tests; nothing is written into the working tree.

import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const releaseLibUrl = pathToFileURL(path.join(repoRoot, "scripts/aot/release-lib.mjs")).href;

export function tempDir(t, prefix = "oxreact-release-test-") {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

export function sha256(data) {
  return crypto.createHash("sha256").update(data).digest("hex");
}

/** Encode an `.oxpak` compatible with release-lib's bounds-checked reader. */
export function encodePack(entries) {
  const pathList = [];
  const mimeList = [];
  const pathSeen = new Set();
  const mimeSeen = new Set();
  for (const entry of entries) {
    const pathBuf = Buffer.from(entry.path, "utf8");
    const mime = entry.mime ?? "application/octet-stream";
    if (!pathSeen.has(entry.path)) {
      pathSeen.add(entry.path);
      pathList.push({ text: entry.path, buf: pathBuf });
    }
    if (!mimeSeen.has(mime)) {
      mimeSeen.add(mime);
      mimeList.push({ text: mime, buf: Buffer.from(mime, "utf8") });
    }
  }
  const pathOffsets = new Map();
  const mimeOffsets = new Map();
  let stringsLength = 0;
  for (const item of pathList) {
    pathOffsets.set(item.text, stringsLength);
    stringsLength += item.buf.length;
  }
  for (const item of mimeList) {
    mimeOffsets.set(item.text, stringsLength);
    stringsLength += item.buf.length;
  }
  const dataChunks = [];
  const records = [];
  let dataLength = 0;
  for (const entry of entries) {
    const pathBuf = Buffer.from(entry.path, "utf8");
    const mime = entry.mime ?? "application/octet-stream";
    const mimeBuf = Buffer.from(mime, "utf8");
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data);
    records.push({
      pathOffset: pathOffsets.get(entry.path),
      pathLength: pathBuf.length,
      mimeOffset: mimeOffsets.get(mime),
      mimeLength: mimeBuf.length,
      dataOffset: dataLength,
      dataLength: data.length,
    });
    dataChunks.push(data);
    dataLength += data.length;
  }
  const strings = Buffer.concat([...pathList.map((item) => item.buf), ...mimeList.map((item) => item.buf)]);
  const data = Buffer.concat(dataChunks);
  const indexOffset = 32;
  const stringsStart = indexOffset + entries.length * 32;
  const dataOffset = stringsStart + stringsLength;
  const output = Buffer.alloc(dataOffset + dataLength);
  output.write("OXPK", 0, "latin1");
  output.writeUInt8(1, 4);
  output.writeUInt8(0, 5);
  output.writeUInt16LE(1, 6);
  output.writeUInt32LE(entries.length, 8);
  output.writeUInt32LE(indexOffset, 12);
  output.writeUInt32LE(stringsStart, 16);
  output.writeUInt32LE(stringsLength, 20);
  output.writeUInt32LE(dataOffset, 24);
  records.forEach((record, index) => {
    const at = indexOffset + index * 32;
    output.writeUInt32LE(record.pathOffset, at + 8);
    output.writeUInt16LE(record.pathLength, at + 12);
    output.writeUInt16LE(0xffff, at + 14);
    output.writeUInt32LE(record.dataOffset, at + 16);
    output.writeUInt32LE(record.dataLength, at + 20);
    output.writeUInt32LE(record.mimeOffset, at + 24);
    output.writeUInt16LE(record.mimeLength, at + 28);
  });
  strings.copy(output, stringsStart);
  data.copy(output, dataOffset);
  return output;
}

export function writePack(filePath, html, { bytecode = false, appName = "fixture" } = {}) {
  const entries = [
    { path: "/index.html", mime: "text/html; charset=utf-8", data: html },
    { path: "/__oxreact/document.bin", mime: "application/octet-stream", data: Buffer.from("document") },
    {
      path: "/__oxreact/manifest.json",
      mime: "application/json",
      data: JSON.stringify({ version: 1, app_name: appName, entry_html: "/index.html" }),
    },
  ];
  if (bytecode) {
    entries.push({
      path: "/__oxreact_aot/manifest.json",
      mime: "application/json",
      data: JSON.stringify({
        schema: 1,
        descriptor: {
          schema: 1,
          runtime: "compact",
          engine: "quickjs-ng",
          engineBuild: "quickjs-ng/test",
          compilerBuild: "oxreact-bytecode/test",
          bytecodeFormat: 29,
          arch: process.arch === "arm64" ? "aarch64" : "x86_64",
          os: process.platform === "darwin" ? "macos" : process.platform,
          abi: "gnu",
          endian: "little",
          pointerBits: 64,
          jsValueBytes: 16,
          parser: true,
        },
        entryHtml: "/index.html",
        entryModules: [],
        capabilities: ["full-compact"],
        rootOwner: "react",
        fallback: "source-required",
        modules: [{ id: "m", url: "/assets/index.js" }],
      }),
    });
    entries.push({
      path: "/__oxreact_aot/m.qbc",
      mime: "application/octet-stream",
      data: Buffer.from("bytecode"),
    });
  }
  const bytes = encodePack(entries);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, bytes);
  return bytes;
}

export function descriptorForHost(overrides = {}) {
  const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
  const osName = process.platform === "darwin" ? "macos" : process.platform;
  return {
    schema: 1,
    runtime: "compact",
    engine: "quickjs-ng",
    engineBuild: "quickjs-ng/0.18.0+rquickjs/0.15.0+sys/0.15.0:test+bc29",
    compilerBuild: "oxreact-bytecode/0.6.1/1",
    bytecodeFormat: 29,
    arch,
    os: osName,
    abi: process.platform === "win32" ? "msvc" : "gnu",
    endian: "little",
    pointerBits: 64,
    jsValueBytes: 16,
    parser: true,
    ...overrides,
  };
}

export function writeExecutableScript(dir, name, source) {
  const file = path.join(dir, name);
  fs.writeFileSync(file, `#!/usr/bin/env node\n${source}\n`);
  fs.chmodSync(file, 0o755);
  return file;
}

export function fakePng(width, height, padding = 2048) {
  const header = Buffer.alloc(33);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(header, 0);
  header.writeUInt32BE(13, 8);
  header.write("IHDR", 12, "latin1");
  header.writeUInt32BE(width, 16);
  header.writeUInt32BE(height, 20);
  header[24] = 8;
  header[25] = 6;
  return Buffer.concat([header, Buffer.alloc(padding)]);
}

export function fakeCliSource(options = {}) {
  const libUrl = releaseLibUrl;
  return `
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

const lib = await import(${JSON.stringify(libUrl)});
const args = process.argv.slice(2);
function take(list, flag) {
  const index = list.indexOf(flag);
  if (index === -1) return null;
  return list[index + 1] ?? null;
}
function fail(message) { console.error(message); process.exit(1); }
function digest(data) { return crypto.createHash("sha256").update(data).digest("hex"); }

const command = args[0];
if (command === "pack") {
  const webDir = args[1];
  const out = take(args, "--out");
  const name = take(args, "--name") ?? "fixture";
  const html = fs.readFileSync(path.join(webDir, "index.html"), "utf8");
  const entries = [
    { path: "/index.html", mime: "text/html; charset=utf-8", data: html },
    { path: "/__oxreact/document.bin", mime: "application/octet-stream", data: Buffer.from("document") },
    { path: "/__oxreact/manifest.json", mime: "application/json", data: JSON.stringify({ version: 1, app_name: name, entry_html: "/index.html" }) },
  ];
  fs.mkdirSync(path.dirname(out), { recursive: true });
  fs.writeFileSync(out, encodePack(entries));
  console.log("packed " + out);
  process.exit(0);
}
if (command === "build") {
  const out = take(args, "--out");
  const oxpak = take(args, "--oxpak-out");
  const dist = take(args, "--dist");
  const html = fs.existsSync(path.join(dist, "index.html")) ? fs.readFileSync(path.join(dist, "index.html"), "utf8") : "<html></html>";
  const descriptor = ${JSON.stringify(descriptorForHost())};
  const manifest = {
    schema: 1, descriptor, entryHtml: "/index.html", entryModules: [],
    capabilities: ["full-compact"], rootOwner: "react", fallback: "source-required",
    modules: [{ id: "m", url: "/assets/index.js" }],
  };
  const entries = [
    { path: "/index.html", mime: "text/html; charset=utf-8", data: html },
    { path: "/__oxreact/document.bin", mime: "application/octet-stream", data: Buffer.from("document") },
    { path: "/__oxreact/manifest.json", mime: "application/json", data: JSON.stringify({ version: 1, app_name: "app-counter", entry_html: "/index.html", window: { title: "app-counter", width: 1280, height: 800 } }) },
    { path: "/__oxreact_aot/manifest.json", mime: "application/json", data: JSON.stringify(manifest) },
    { path: "/__oxreact_aot/m.qbc", mime: "application/octet-stream", data: Buffer.from("bytecode") },
  ];
  fs.mkdirSync(path.dirname(oxpak), { recursive: true });
  const packBytes = encodePack(entries);
  fs.writeFileSync(oxpak, packBytes);
  const fakeOptions = ${JSON.stringify({ macBundle: options.macBundle === true })};
  if (fakeOptions.macBundle) {
    const bundle = out.endsWith(".app") ? out : out + ".app";
    const exeName = path.basename(bundle).replace(/\\.app$/, "");
    fs.mkdirSync(path.join(bundle, "Contents", "MacOS"), { recursive: true });
    fs.mkdirSync(path.join(bundle, "Contents", "Resources"), { recursive: true });
    fs.writeFileSync(path.join(bundle, "Contents", "Info.plist"), "<plist/>\\n");
    fs.writeFileSync(path.join(bundle, "Contents", "MacOS", exeName), Buffer.from("fake-macho-binary"));
    fs.writeFileSync(path.join(bundle, "Contents", "Resources", "app.oxpak"), packBytes);
    console.log("built " + bundle);
    process.exit(0);
  }
  fs.mkdirSync(path.dirname(out), { recursive: true });
  fs.writeFileSync(out, Buffer.from("fake-compact-app-binary"));
  console.log("built " + out);
  process.exit(0);
}
if (command === "update") {
  const sub = args[1];
  if (sub === "keygen") {
    const out = take(args, "--out");
    const pubOut = take(args, "--pub-out");
    const pair = crypto.generateKeyPairSync("ml-dsa-65");
    const privateDer = pair.privateKey.export({ format: "der", type: "pkcs8" });
    const spki = pair.publicKey.export({ format: "der", type: "spki" });
    const rawPublic = spki.subarray(spki.length - 1952);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(out, Buffer.from(privateDer).toString("base64") + "\\n", { mode: 0o600 });
    if (process.platform !== "win32") fs.chmodSync(out, 0o600);
    if (pubOut) fs.writeFileSync(pubOut, "ml-dsa-65:" + rawPublic.toString("base64") + "\\n");
    console.log("wrote key " + out);
    process.exit(0);
  }
  if (sub === "sign") {
    const artifact = args[2] && !args[2].startsWith("--") ? args[2] : take(args, "--artifact");
    const app = take(args, "--app");
    const version = take(args, "--version");
    const target = take(args, "--target");
    const out = take(args, "--out");
    const keyFile = take(args, "--key");
    const bytes = fs.readFileSync(artifact);
    const size = bytes.length;
    const sha256 = digest(bytes);
    const privateKey = crypto.createPrivateKey({
      key: Buffer.from(fs.readFileSync(keyFile, "utf8").trim(), "base64"),
      format: "der",
      type: "pkcs8",
    });
    const payload = Buffer.from(
      "oxreact-updater-v1\\napp=" + app + "\\ntarget=" + target + "\\nversion=" + version +
      "\\nsize=" + size + "\\nsha256=" + sha256 + "\\n",
      "utf8",
    );
    const signature = crypto.sign(null, payload, { key: privateKey, context: Buffer.from("oxreact-updater-v1") });
    const fragment = {
      app, version, target, size, sha256,
      signature: "ml-dsa-65:" + signature.toString("base64"),
    };
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(out, JSON.stringify(fragment, null, 2) + "\\n");
    console.log("signed " + artifact);
    process.exit(0);
  }
  if (sub === "manifest") {
    const version = take(args, "--version");
    const entry = take(args, "--entry");
    const out = take(args, "--out");
    const separator = entry.indexOf("=");
    const url = entry.slice(0, separator);
    const fragmentPath = entry.slice(separator + 1);
    const fragment = JSON.parse(fs.readFileSync(fragmentPath, "utf8"));
    const manifest = { version, platforms: { [fragment.target]: { url, sha256: fragment.sha256, size: fragment.size, signature: fragment.signature } } };
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(out, JSON.stringify(manifest, null, 2) + "\\n");
    console.log("wrote manifest " + out);
    process.exit(0);
  }
}
fail("unsupported fake CLI command: " + args.join(" "));
`;
}

function encodePackSource() {
  return encodePack.toString();
}

export function fakeCliScript(t, dir, options = {}) {
  const source = `${encodePackSource()}\n${fakeCliSource(options)}`;
  return writeExecutableScript(dir, "oxreact.mjs", source);
}

export function fakeCompactSource(variant = "normal") {
  return `
import fs from "node:fs";
import path from "node:path";
import { readPack, packEntry } from ${JSON.stringify(releaseLibUrl)};

const args = process.argv.slice(2);
function fail(message) { console.error(message); process.exit(1); }
function take(list, flag) {
  const index = list.indexOf(flag);
  if (index === -1) return null;
  return list[index + 1] ?? null;
}
function png(width, height) {
  const header = Buffer.alloc(33);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(header, 0);
  header.writeUInt32BE(13, 8); header.write("IHDR", 12, "latin1");
  header.writeUInt32BE(width, 16); header.writeUInt32BE(height, 20);
  header[24] = 8; header[25] = 6;
  return Buffer.concat([header, Buffer.alloc(2048)]);
}

if (args.includes("--definitely-not-a-real-option")) fail("unknown option");
if (args.includes("--aot-descriptor")) {
  if (args.length !== 1) fail("--aot-descriptor is exclusive");
  console.log(JSON.stringify(${JSON.stringify(descriptorForHost())}));
  process.exit(0);
}
const pack = take(args, "--pack");
const scale = take(args, "--scale") ?? take(args, "--dpr");
if (scale !== null && Number(scale) === 0) fail("invalid viewport");
if (${JSON.stringify(variant)} === "fail-smoke") { console.error("simulated smoke failure"); process.exit(3); }
if (!pack) fail("no pack supplied");
if (!fs.existsSync(pack)) fail("pack missing: " + pack);
let entries;
try { entries = readPack(pack); } catch (error) { fail(error.message); }
const html = packEntry(entries, "/index.html")?.data.toString("utf8") ?? "";
const manifest = packEntry(entries, "/__oxreact_aot/manifest.json")?.data.toString("utf8") ?? null;
if (manifest) { try { JSON.parse(manifest); } catch (error) { fail(error.message); } }
const screenshot = take(args, "--screenshot");
if (screenshot) fs.writeFileSync(screenshot, png(400, 300));
const trace = take(args, "--trace");
const evalExpr = take(args, "--eval");
let results = [];
if (trace) {
  const steps = JSON.parse(fs.readFileSync(trace, "utf8"));
  results = [
    { count: "0", history: 0 }, null, null,
    { count: "2", history: 2, entries: ["+1 → 1", "+1 → 2"] },
    [{ role: "Button", name: "+1", focused: true }],
    null,
    { count: "0", history: 0 }, null,
    { width: 400, height: 300 },
  ];
  if (results.length !== steps.length) {
    results = steps.map((step, index) => results[index] ?? null);
  }
} else if (evalExpr) {
  const version = html.includes("rollback-v2") ? "rollback-v2" : "rollback-v1";
  results = [{ version, scriptReady: version }];
}
console.log(JSON.stringify({ engine: "quickjs-ng", shutdown: true, bytecodeManifest: Boolean(manifest), results }));
`;
}

export function fakeCompactScript(t, dir, name = "oxreact-compact.mjs", variant = "normal") {
  return writeExecutableScript(dir, name, fakeCompactSource(variant));
}

export function fakeReferenceSource() {
  return `
import fs from "node:fs";
const args = process.argv.slice(2);
function take(list, flag) {
  const index = list.indexOf(flag);
  if (index === -1) return null;
  return list[index + 1] ?? null;
}
if (args.includes("--version")) { console.log("oxreact-runtime 0.6.1-test"); process.exit(0); }
const out = take(args, "--out");
if (args.includes("--screenshot") && out) {
  const header = Buffer.alloc(33);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(header, 0);
  header.writeUInt32BE(13, 8); header.write("IHDR", 12, "latin1");
  header.writeUInt32BE(400, 16); header.writeUInt32BE(300, 20);
  header[24] = 8; header[25] = 6;
  fs.writeFileSync(out, Buffer.concat([header, Buffer.alloc(2048)]));
  process.exit(0);
}
process.exit(0);
`;
}

export function fakeReferenceScript(t, dir, name = "oxreact-runtime.mjs") {
  return writeExecutableScript(dir, name, fakeReferenceSource());
}

export function writeFixturesReport(dir, { previousLabel = "rollback-v1", nextLabel = "rollback-v2" } = {}) {
  const fixturesDir = path.join(dir, "packs");
  const previous = path.join(fixturesDir, "v1.oxpak");
  const next = path.join(fixturesDir, "v2.oxpak");
  const counterSource = path.join(fixturesDir, "counter-source.oxpak");
  const counterBytecode = path.join(fixturesDir, "counter-bytecode.oxpak");
  const prevBytes = writePack(previous, `<!DOCTYPE html><main id="version">${previousLabel}</main>`);
  const nextBytes = writePack(next, `<!DOCTYPE html><main id="version">${nextLabel}</main>`);
  const counterSourceBytes = writePack(counterSource, "<!DOCTYPE html><div id='root'></div>", { appName: "app-counter" });
  const counterBytecodeBytes = writePack(counterBytecode, "<!DOCTYPE html><div id='root'></div>", { bytecode: true, appName: "app-counter" });
  const report = {
    schema: "oxreact-aot-release-fixtures/1",
    ok: true,
    generatedAt: new Date().toISOString(),
    platform: `${process.platform}-${process.arch}`,
    packs: {
      previous: { path: previous, size: prevBytes.length, sha256: sha256(prevBytes), label: previousLabel, versionText: previousLabel },
      next: { path: next, size: nextBytes.length, sha256: sha256(nextBytes), label: nextLabel, versionText: nextLabel },
      counterSource: { path: counterSource, size: counterSourceBytes.length, sha256: sha256(counterSourceBytes), label: "counter-source" },
      counterBytecode: { path: counterBytecode, size: counterBytecodeBytes.length, sha256: sha256(counterBytecodeBytes), label: "counter-bytecode", hasBytecodeManifest: true },
    },
  };
  const reportPath = path.join(dir, "fixtures.json");
  fs.writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
  return reportPath;
}

/** Build a tiny static x86_64 Linux ELF that writes a fixed string to stdout. */
export function writeTinyElf(filePath, message) {
  if (process.platform !== "linux" || process.arch !== "x64") {
    throw new Error("tiny ELF fixture is only generated on linux-x64");
  }
  const msg = Buffer.from(message, "utf8");
  const codeStartOffset = 120;
  const codeLength = 5 + 5 + 7 + 5 + 2 + 5 + 2 + 2;
  const code = Buffer.alloc(codeLength);
  let at = 0;
  code.writeUInt8(0xb8, at); code.writeUInt32LE(1, at + 1); at += 5;
  code.writeUInt8(0xbf, at); code.writeUInt32LE(1, at + 1); at += 5;
  code.writeUInt8(0x48, at); code.writeUInt8(0xc7, at + 1); code.writeUInt8(0xc6, at + 2);
  code.writeUInt32LE(0x400000 + codeStartOffset + codeLength, at + 3); at += 7;
  code.writeUInt8(0xba, at); code.writeUInt32LE(msg.length, at + 1); at += 5;
  code.writeUInt16LE(0x050f, at); at += 2;
  code.writeUInt8(0xb8, at); code.writeUInt32LE(60, at + 1); at += 5;
  code.writeUInt8(0x31, at); code.writeUInt8(0xff, at + 1); at += 2;
  code.writeUInt16LE(0x050f, at); at += 2;
  const total = codeStartOffset + at + msg.length;
  const elf = Buffer.alloc(total);
  elf[0] = 0x7f; elf[1] = 0x45; elf[2] = 0x4c; elf[3] = 0x46; elf[4] = 2; elf[5] = 1; elf[6] = 1;
  elf.writeUInt16LE(2, 16);
  elf.writeUInt16LE(0x3e, 18);
  elf.writeUInt32LE(1, 20);
  elf.writeBigUInt64LE(0x400000n + BigInt(codeStartOffset), 24);
  elf.writeBigUInt64LE(64n, 32);
  elf.writeUInt16LE(64, 52);
  elf.writeUInt16LE(56, 54);
  elf.writeUInt16LE(1, 56);
  elf.writeUInt32LE(1, 64);
  elf.writeUInt32LE(5, 68);
  elf.writeBigUInt64LE(0n, 72);
  elf.writeBigUInt64LE(0x400000n, 80);
  elf.writeBigUInt64LE(0x400000n, 88);
  elf.writeBigUInt64LE(BigInt(total), 96);
  elf.writeBigUInt64LE(BigInt(total), 104);
  elf.writeBigUInt64LE(0x1000n, 112);
  code.subarray(0, at).copy(elf, codeStartOffset);
  msg.copy(elf, codeStartOffset + at);
  fs.writeFileSync(filePath, elf);
  fs.chmodSync(filePath, 0o755);
  return filePath;
}

export function writeJson(filePath, value) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(value, null, 2)}\n`);
  return filePath;
}
