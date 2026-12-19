// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  DistributionSizeError,
  SCHEMA,
  hostPlatformId,
  measureDistribution,
  measureDistributionSize,
  normalizePlatformId,
  validateDistributionMeasurement,
} from "../../../scripts/aot/distribution-size.mjs";
import { packageFixture } from "../../../scripts/aot/fixtures.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const scriptPath = path.join(repoRoot, "scripts/aot/distribution-size.mjs");
const liveLinuxFixture = path.join(repoRoot, "target/aot/gates/linux-x64/fixtures/counter-compact-bin");
const liveMacBundle = path.join(repoRoot, "target/aot/gates/darwin-arm64/fixtures/counter-compact-bin.app");

const sha = (value) => crypto.createHash("sha256").update(value).digest("hex");
const tempRoot = () => {
  return fs.mkdtempSync(path.join(os.tmpdir(), "distribution-size-"));
};
const writeFile = (file, bytes) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, bytes);
  return file;
};

function makeMacBundle(root, options = {}) {
  const app = path.join(root, `${options.name ?? "Demo"}.app`);
  const bytes = {
    executable: Buffer.alloc(options.executableBytes ?? 400, 0x65),
    pack: Buffer.alloc(options.packBytes ?? 100, 0x70),
    plist: Buffer.alloc(options.plistBytes ?? 90, 0x69),
    pkginfo: Buffer.alloc(options.pkginfoBytes ?? 8, 0x6b),
    codeSignature: Buffer.alloc(options.codeSignatureBytes ?? 25, 0x63),
    notices: Buffer.alloc(options.noticesBytes ?? 120, 0x6e),
    license: Buffer.alloc(options.licenseBytes ?? 0, 0x6c),
    icon: Buffer.alloc(options.iconBytes ?? 0, 0x69),
    resource: Buffer.alloc(options.resourceBytes ?? 0, 0x72),
    other: Buffer.alloc(options.otherBytes ?? 0, 0x6f),
  };
  for (const [name, entry] of Object.entries(options.overrides ?? {})) bytes[name] = Buffer.from(entry);
  writeFile(path.join(app, "Contents", "MacOS", options.name ?? "Demo"), bytes.executable);
  writeFile(path.join(app, "Contents", "Resources", "app.oxpak"), bytes.pack);
  writeFile(path.join(app, "Contents", "Info.plist"), bytes.plist);
  writeFile(path.join(app, "Contents", "PkgInfo"), bytes.pkginfo);
  writeFile(path.join(app, "Contents", "_CodeSignature", "CodeResources"), bytes.codeSignature);
  writeFile(path.join(app, "Contents", "Resources", "THIRD_PARTY_NOTICES.txt"), bytes.notices);
  if (bytes.license.length > 0) writeFile(path.join(app, "Contents", "Resources", "LICENSE"), bytes.license);
  if (bytes.icon.length > 0) writeFile(path.join(app, "Contents", "Resources", "AppIcon.icns"), bytes.icon);
  if (bytes.resource.length > 0) writeFile(path.join(app, "Contents", "Resources", "extra.txt"), bytes.resource);
  if (bytes.other.length > 0) writeFile(path.join(app, "Contents", "OtherFile"), bytes.other);
  return app;
}

test("live single-file and macOS bundle outputs measure complete installed distributions deterministically", (t) => {
  if (!fs.existsSync(liveLinuxFixture) || !fs.existsSync(liveMacBundle)) {
    return t.skip("requires the downloaded Linux and macOS fixtures");
  }
  const linux = measureDistributionSize(liveLinuxFixture, { platform: "linux-x64" });
  const stat = fs.statSync(liveLinuxFixture);
  assert.equal(linux.schema, SCHEMA);
  assert.equal(linux.kind, "single-file");
  assert.equal(linux.platform, "linux-x64");
  assert.equal(linux.totalInstalledBytes, stat.size);
  assert.equal(linux.executableBytes, stat.size);
  assert.equal(linux.splitPackBytes, 0);
  assert.equal(linux.ancillaryBytes, 0);
  assert.equal(linux.executableSha256, sha(fs.readFileSync(liveLinuxFixture)));
  assert.equal(linux.files.length, 1);
  assert.deepEqual(linux.files[0], {
    path: "executable", role: "executable", bytes: stat.size, sha256: linux.executableSha256,
  });
  assert.equal(linux.compressedDownloadProxy.proxy, true);
  assert.equal(linux.compressedDownloadProxy.name, "deterministic-compressed-download-proxy");
  assert.equal(linux.compressedDownloadProxy.method, "deflate-raw-level-1-per-file");
  assert.equal(linux.compressedDownloadProxy.bytes, linux.compressedDownloadProxyBytes);
  assert.ok(linux.compressedDownloadProxyBytes > 0 && linux.compressedDownloadProxyBytes < stat.size);
  assert.equal(validateDistributionMeasurement(linux, { platform: "linux-x64" }).ok, true);
  assert.equal(measureDistributionSize(liveLinuxFixture, { platform: "linux-x64" }).compressedDownloadProxyBytes,
    linux.compressedDownloadProxyBytes);

  const mac = measureDistributionSize(liveMacBundle, { platform: "darwin-arm64" });
  assert.equal(mac.kind, "macos-app-bundle");
  assert.equal(mac.platform, "darwin-arm64");
  assert.equal(mac.totalInstalledBytes, 34261035);
  assert.equal(mac.executableBytes, 32758448);
  assert.equal(mac.splitPackBytes, 769776);
  assert.equal(mac.ancillaryBytes, 732811);
  assert.equal(mac.ancillaryFileCount, 4);
  assert.deepEqual(mac.ancillary, {
    bundleMetadataBytes: 995,
    codeSignatureBytes: 2692,
    noticesBytes: 729124,
    licenseBytes: 0,
    iconBytes: 0,
    resourceBytes: 0,
    otherBytes: 0,
  });
  assert.equal(mac.executableBytes + mac.splitPackBytes + mac.ancillaryBytes, mac.totalInstalledBytes);
  assert.equal(mac.files.reduce((sum, entry) => sum + entry.bytes, 0), mac.totalInstalledBytes);
  assert.equal(mac.files.length, 6);
  assert.deepEqual(mac.files.map((entry) => entry.path), [
    "Contents/Info.plist",
    "Contents/MacOS/counter-compact-bin",
    "Contents/PkgInfo",
    "Contents/Resources/THIRD_PARTY_NOTICES.txt",
    "Contents/Resources/app.oxpak",
    "Contents/_CodeSignature/CodeResources",
  ]);
  assert.equal(mac.files.find((entry) => entry.role === "split-pack").path, "Contents/Resources/app.oxpak");
  assert.equal(validateDistributionMeasurement(mac, { platform: "darwin-arm64" }).ok, true);
  // Passing the executable path inside the bundle resolves the whole bundle.
  const viaExecutable = measureDistributionSize(
    path.join(liveMacBundle, "Contents", "MacOS", "counter-compact-bin"), { platform: "darwin-arm64" });
  assert.equal(viaExecutable.totalInstalledBytes, mac.totalInstalledBytes);
  assert.equal(viaExecutable.compressedDownloadProxyBytes, mac.compressedDownloadProxyBytes);
  const serialized = JSON.stringify(mac);
  assert.equal(serialized.includes(repoRoot), false);
  assert.equal(serialized.includes("/runner"), false);
});

test("synthetic bundle measurement includes ancillary files with exact role accounting", () => {
  const dir = tempRoot();
  try {
    const app = makeMacBundle(dir, {
      executableBytes: 512,
      packBytes: 128,
      plistBytes: 77,
      pkginfoBytes: 8,
      codeSignatureBytes: 33,
      noticesBytes: 91,
      licenseBytes: 17,
      iconBytes: 23,
      resourceBytes: 41,
      otherBytes: 13,
    });
    const measured = measureDistribution(app, { platform: "darwin-arm64" });
    assert.equal(measured.kind, "macos-app-bundle");
    assert.equal(measured.totalInstalledBytes, 512 + 128 + 77 + 8 + 33 + 91 + 17 + 23 + 41 + 13);
    assert.equal(measured.executableBytes, 512);
    assert.equal(measured.splitPackBytes, 128);
    assert.equal(measured.ancillaryBytes, 77 + 8 + 33 + 91 + 17 + 23 + 41 + 13);
    assert.deepEqual(measured.ancillary, {
      bundleMetadataBytes: 85,
      codeSignatureBytes: 33,
      noticesBytes: 91,
      licenseBytes: 17,
      iconBytes: 23,
      resourceBytes: 41,
      otherBytes: 13,
    });
    assert.equal(measured.components["bundle-metadata"], 85);
    assert.equal(measured.components["code-signature"], 33);
    assert.equal(measured.components["split-pack"], 128);
    assert.equal(measured.components.executable, 512);
    assert.equal(Object.values(measured.components).reduce((sum, value) => sum + value, 0), measured.totalInstalledBytes);
    assert.equal(measured.files.length, 10);
    assert.equal(measured.ancillaryFiles.length, 8);
    assert.equal(measured.files.find((entry) => entry.path === "Contents/Resources/app.oxpak").role, "split-pack");
    assert.equal(measured.files.find((entry) => entry.path === "Contents/Info.plist").role, "bundle-metadata");
    assert.equal(measured.files.find((entry) => entry.path === "Contents/_CodeSignature/CodeResources").role, "code-signature");
    assert.equal(measured.files.find((entry) => entry.path === "Contents/Resources/THIRD_PARTY_NOTICES.txt").role, "notices");
    assert.equal(measured.files.find((entry) => entry.path === "Contents/Resources/AppIcon.icns").role, "icon");
    assert.equal(measured.files.every((entry) => !path.isAbsolute(entry.path)), true);
    assert.equal(JSON.stringify(measured).includes(dir), false);
    assert.equal(measured.compressedDownloadProxy.proxy, true);
    assert.equal(measured.compressedDownloadProxy.deterministic, true);
    assert.equal(measured.compressedDownloadProxy.inputBytes, measured.totalInstalledBytes);
    assert.equal(measured.compressedDownloadProxy.inputFiles, measured.files.length);
    const again = measureDistribution(app, { platform: "darwin-arm64" });
    assert.equal(again.compressedDownloadProxyBytes, measured.compressedDownloadProxyBytes);
    assert.deepEqual(again, measured);

    // Deterministic seed option helpers: compressed proxy must change with content, not just path.
    const other = makeMacBundle(path.join(dir, "other"), {
      executableBytes: 512, packBytes: 128, plistBytes: 77, pkginfoBytes: 8, codeSignatureBytes: 33,
      noticesBytes: 91, licenseBytes: 17, iconBytes: 23, resourceBytes: 41, otherBytes: 13,
      overrides: { executable: Buffer.alloc(512, 0x41) },
    });
    const changed = measureDistribution(other, { platform: "darwin-arm64" });
    assert.equal(changed.totalInstalledBytes, measured.totalInstalledBytes);
    assert.notEqual(changed.compressedDownloadProxyBytes, measured.compressedDownloadProxyBytes);

    // Passing the requested output base without .app resolves <base>.app.
    const named = makeMacBundle(dir, { name: "Base", executableBytes: 40, packBytes: 20 });
    const viaBase = measureDistribution(path.join(dir, "Base"), { platform: "darwin-arm64" });
    assert.equal(viaBase.kind, "macos-app-bundle");
    assert.equal(viaBase.totalInstalledBytes, fs.statSync(path.join(named, "Contents/MacOS/Base")).size + 20 + 90 + 8 + 25 + 120);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("single-file measurement, CLI output and validation reject unsafe or inconsistent data", () => {
  const dir = tempRoot();
  try {
    const file = writeFile(path.join(dir, "app"), Buffer.from("compressible-content-".repeat(100)));
    const measured = measureDistributionSize(file, { platform: "linux" });
    assert.equal(measured.kind, "single-file");
    assert.equal(measured.platform, "linux-x64");
    assert.equal(measured.totalInstalledBytes, fs.statSync(file).size);
    assert.equal(measured.files[0].path, "executable");
    assert.equal(measured.splitPackSha256, null);
    assert.equal(validateDistributionMeasurement(measured).ok, true);
    assert.equal(normalizePlatformId("win32"), "win32-x64");

    const jsonResult = spawnSync(process.execPath, [scriptPath, "--output", file, "--platform", "linux-x64", "--out", path.join(dir, "out.json")], {
      cwd: repoRoot, encoding: "utf8", timeout: 30_000,
    });
    assert.equal(jsonResult.status, 0, jsonResult.stderr);
    const cli = JSON.parse(jsonResult.stdout);
    assert.deepEqual(cli, measured);
    assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dir, "out.json"), "utf8")), measured);

    const bad = structuredClone(measured);
    bad.totalInstalledBytes += 1;
    assert.equal(validateDistributionMeasurement(bad).ok, false);
    assert.ok(validateDistributionMeasurement(bad).errors.some((m) => m.includes("file sum")));
    const badProxy = structuredClone(measured);
    badProxy.compressedDownloadProxy.proxy = false;
    assert.equal(validateDistributionMeasurement(badProxy).ok, false);
    assert.ok(validateDistributionMeasurement(badProxy).errors.some((m) => m.includes("proxy")));
    const badPath = structuredClone(measured);
    badPath.files[0].path = "../escape";
    assert.equal(validateDistributionMeasurement(badPath).ok, false);
    const badSchema = structuredClone(measured);
    badSchema.schema = "other";
    assert.equal(validateDistributionMeasurement(badSchema).ok, false);
    const badComponent = structuredClone(measured);
    badComponent.components.executable = 1;
    assert.equal(validateDistributionMeasurement(badComponent).ok, false);

    assert.throws(() => measureDistributionSize(path.join(dir, "missing"), { platform: "linux-x64" }),
      (error) => error instanceof DistributionSizeError && error.code === "MISSING_FILE");
    assert.throws(() => measureDistributionSize(file, { platform: "not-a-platform" }),
      (error) => error instanceof DistributionSizeError && error.code === "BAD_ARGUMENT");

    // Missing/incorrect bundle structure.
    assert.throws(() => measureDistributionSize(dir, { platform: "darwin-arm64" }),
      (error) => error instanceof DistributionSizeError && error.code === "INVALID_BUNDLE");
    const missingPack = path.join(dir, "Missing.app");
    writeFile(path.join(missingPack, "Contents", "MacOS", "App"), Buffer.alloc(32));
    writeFile(path.join(missingPack, "Contents", "Info.plist"), Buffer.alloc(10));
    assert.throws(() => measureDistributionSize(missingPack, { platform: "darwin-arm64" }),
      (error) => error instanceof DistributionSizeError && error.code === "INVALID_BUNDLE");

    // Symlinks inside a bundle are rejected safely and their external target is not read.
    const symlinkBundle = makeMacBundle(dir, { name: "Symlinked", executableBytes: 40, packBytes: 20 });
    const outside = writeFile(path.join(dir, "outside-secret"), Buffer.alloc(1024, 0x53));
    fs.symlinkSync(outside, path.join(symlinkBundle, "Contents", "Resources", "escape"));
    const before = fs.readFileSync(outside);
    assert.throws(() => measureDistributionSize(symlinkBundle, { platform: "darwin-arm64" }),
      (error) => error instanceof DistributionSizeError && error.code === "UNSAFE_PATH");
    assert.deepEqual(fs.readFileSync(outside), before);

    // Mismatched expected executable/pack paths fail.
    const bundle = makeMacBundle(dir, { name: "Expected", executableBytes: 40, packBytes: 20 });
    assert.throws(() => measureDistributionSize(bundle, {
      platform: "darwin-arm64", expectedExecutable: path.join(dir, "elsewhere"),
    }), (error) => error instanceof DistributionSizeError && error.code === "MISMATCH");
    assert.throws(() => measureDistributionSize(bundle, {
      platform: "darwin-arm64", expectedPack: path.join(dir, "elsewhere.oxpak"),
    }), (error) => error instanceof DistributionSizeError && error.code === "MISMATCH");

    const cliError = spawnSync(process.execPath, [scriptPath, "--output", path.join(dir, "missing")], {
      cwd: repoRoot, encoding: "utf8", timeout: 30_000,
    });
    assert.notEqual(cliError.status, 0);
    assert.match(cliError.stderr, /distribution-size: MISSING_FILE/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

const suffix = process.platform === "win32" ? ".exe" : "";
const runtime = (name) => path.resolve(repoRoot, "target/dist", name + suffix);
const cliBin = runtime("oxreact");
const referenceBin = runtime("oxreact-runtime");
const compactBin = runtime("oxreact-compact");
const distAvailable = [cliBin, referenceBin, compactBin].every((file) => fs.existsSync(file));

test("fixtures.mjs attaches validated complete distribution and compressed proxy measurements", {
  skip: distAvailable ? false : "requires dist binaries",
  timeout: 120_000,
}, (t) => {
  const dir = tempRoot();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const web = path.join(dir, "dist");
  fs.mkdirSync(web);
  writeFile(path.join(dir, "package.json"), JSON.stringify({ name: "probe", version: "0.0.1" }));
  writeFile(path.join(web, "index.html"), '<script type="module" src="./app.js"></script>');
  writeFile(path.join(web, "app.js"), "document.body.textContent = String(2 + 3)");
  const record = packageFixture({
    cli: cliBin,
    reference: referenceBin,
    compact: compactBin,
    name: "probe",
    variant: "C",
    dir,
    hooks: true,
    input: { project: dir, web, config: [] },
  });
  assert.ok(record.distributionSize);
  const platform = hostPlatformId();
  assert.equal(record.distributionSize.platform, platform);
  assert.equal(record.distributionSize.totalInstalledBytes, record.installedDistributionBytes);
  assert.equal(record.distributionSize.compressedDownloadProxyBytes, record.compressedDownloadProxyBytes);
  const distribution = record.distributionSize;
  assert.equal(distribution.executableBytes, fs.statSync(record.binary).size);
  assert.equal(distribution.totalInstalledBytes,
    distribution.executableBytes + distribution.splitPackBytes + distribution.ancillaryBytes);
  if (platform === "darwin-arm64") {
    assert.ok(distribution.ancillaryBytes > 0);
    assert.equal(distribution.splitPackBytes, record.packBytes);
  }
  assert.equal(record.distributionSize.executableSha256, record.executableSha256);
  assert.equal(record.distributionSize.compressedDownloadProxy.proxy, true);
  assert.equal(record.distributionSize.compressedDownloadProxy.name, "deterministic-compressed-download-proxy");
  assert.equal(validateDistributionMeasurement(record.distributionSize, { platform, row: record }).ok, true);
  const repeated = measureDistributionSize(record.binary, { platform });
  assert.equal(repeated.compressedDownloadProxyBytes, record.compressedDownloadProxyBytes);
});
