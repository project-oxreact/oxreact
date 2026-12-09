// SPDX-License-Identifier: MIT
// Unit and process-level tests for the `oxreact` CLI shim and binary resolution.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  OxreactBinaryNotFoundError,
  PLATFORM_PACKAGES,
  getPlatformPackage,
  resolveOxreactBinary,
} from "../dist/resolve-bin.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const cliEntry = path.resolve(__dirname, "../dist/cli.js");

test("getPlatformPackage maps all six supported os+cpu targets", () => {
  const expected = [
    ["darwin", "arm64", "@oxreact/cli-darwin-arm64", "bin/oxreact"],
    ["darwin", "x64", "@oxreact/cli-darwin-x64", "bin/oxreact"],
    ["linux", "x64", "@oxreact/cli-linux-x64", "bin/oxreact"],
    ["linux", "arm64", "@oxreact/cli-linux-arm64", "bin/oxreact"],
    ["win32", "x64", "@oxreact/cli-win32-x64", "bin/oxreact.exe"],
    ["win32", "arm64", "@oxreact/cli-win32-arm64", "bin/oxreact.exe"],
  ];
  assert.equal(PLATFORM_PACKAGES.length, expected.length);
  for (const [platform, arch, packageName, binRelativePath] of expected) {
    const pkg = getPlatformPackage(platform, arch);
    assert.ok(pkg, `missing target for ${platform}-${arch}`);
    assert.equal(pkg.packageName, packageName);
    assert.equal(pkg.binRelativePath, binRelativePath);
  }
  assert.equal(getPlatformPackage("freebsd", "x64"), null);
});

test("resolveOxreactBinary prefers platform package over OXREACT_BIN and PATH", () => {
  const resolved = resolveOxreactBinary({
    platform: "darwin",
    arch: "arm64",
    env: { OXREACT_BIN: "/custom/oxreact", PATH: "/usr/local/bin" },
    resolvePackage: (specifier) => {
      assert.equal(specifier, "@oxreact/cli-darwin-arm64/bin/oxreact");
      return "/node_modules/@oxreact/cli-darwin-arm64/bin/oxreact";
    },
    existsSync: (p) => p === "/node_modules/@oxreact/cli-darwin-arm64/bin/oxreact",
    isExecutableFile: () => true,
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "/node_modules/@oxreact/cli-darwin-arm64/bin/oxreact",
    source: "platform-package",
    packageName: "@oxreact/cli-darwin-arm64",
  });
});

test("resolveOxreactBinary falls back to package.json resolution for Windows .exe", () => {
  const resolved = resolveOxreactBinary({
    platform: "win32",
    arch: "x64",
    env: {},
    resolvePackage: (specifier) => {
      if (specifier === "@oxreact/cli-win32-x64/package.json") {
        return "C:\\app\\node_modules\\@oxreact\\cli-win32-x64\\package.json";
      }
      throw new Error("not directly exported");
    },
    existsSync: (p) => p === "C:\\app\\node_modules\\@oxreact\\cli-win32-x64\\bin\\oxreact.exe",
    isExecutableFile: () => false,
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "C:\\app\\node_modules\\@oxreact\\cli-win32-x64\\bin\\oxreact.exe",
    source: "platform-package",
    packageName: "@oxreact/cli-win32-x64",
  });
});

test("resolveOxreactBinary falls back to OXREACT_BIN when platform package is absent", () => {
  const resolved = resolveOxreactBinary({
    platform: "linux",
    arch: "x64",
    env: { OXREACT_BIN: "/opt/oxreact/bin/oxreact", PATH: "/usr/bin" },
    resolvePackage: () => {
      throw new Error("MODULE_NOT_FOUND");
    },
    existsSync: (p) => p === "/opt/oxreact/bin/oxreact",
    isExecutableFile: () => false,
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "/opt/oxreact/bin/oxreact",
    source: "env",
  });

  assert.throws(
    () =>
      resolveOxreactBinary({
        platform: "linux",
        arch: "x64",
        env: { OXREACT_BIN: "/does/not/exist/oxreact" },
        resolvePackage: () => {
          throw new Error("MODULE_NOT_FOUND");
        },
        existsSync: () => false,
        isExecutableFile: () => false,
        realpathSync: (p) => p,
      }),
    /OXREACT_BIN is set to "\/does\/not\/exist\/oxreact", but that file does not exist/,
  );
});

test("resolveOxreactBinary falls back to PATH and skips self-symlink shim", () => {
  const resolved = resolveOxreactBinary({
    platform: "darwin",
    arch: "arm64",
    env: { PATH: "/proj/node_modules/.bin:/usr/local/bin" },
    currentScriptPath: "/proj/node_modules/@oxreact/cli/dist/cli.js",
    resolvePackage: () => {
      throw new Error("MODULE_NOT_FOUND");
    },
    existsSync: () => false,
    isExecutableFile: (p) => p === "/proj/node_modules/.bin/oxreact" || p === "/usr/local/bin/oxreact",
    realpathSync: (p) =>
      p === "/proj/node_modules/.bin/oxreact" ? "/proj/node_modules/@oxreact/cli/dist/cli.js" : p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "/usr/local/bin/oxreact",
    source: "path",
  });
});

test("resolveOxreactBinary looks for oxreact.exe on Windows PATH", () => {
  const resolved = resolveOxreactBinary({
    platform: "win32",
    arch: "arm64",
    env: { Path: "C:\\tools\\oxreact;C:\\Windows\\System32" },
    currentScriptPath: "C:\\proj\\node_modules\\oxreact\\dist\\cli.js",
    resolvePackage: () => {
      throw new Error("MODULE_NOT_FOUND");
    },
    existsSync: () => false,
    isExecutableFile: (p) => p === "C:\\tools\\oxreact\\oxreact.exe",
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "C:\\tools\\oxreact\\oxreact.exe",
    source: "path",
  });
});

test("resolveOxreactBinary reports expected platform package and optional-dep hint when missing", () => {
  assert.throws(
    () =>
      resolveOxreactBinary({
        platform: "linux",
        arch: "x64",
        env: { PATH: "" },
        resolvePackage: () => {
          throw new Error("MODULE_NOT_FOUND");
        },
        existsSync: () => false,
        isExecutableFile: () => false,
        realpathSync: (p) => p,
        isLinuxGlibc: () => false,
      }),
    (err) => {
      assert.ok(err instanceof OxreactBinaryNotFoundError);
      assert.equal(err.expectedPackage, "@oxreact/cli-linux-x64");
      assert.match(err.message, /@oxreact\/cli-linux-x64/);
      assert.match(err.message, /--omit=optional/);
      assert.match(err.message, /--no-optional/);
      assert.match(err.message, /glibc/);
      return true;
    },
  );
});

test("resolveOxreactBinary explains unsupported platforms", () => {
  assert.throws(
    () =>
      resolveOxreactBinary({
        platform: "freebsd",
        arch: "x64",
        env: { PATH: "" },
        resolvePackage: () => {
          throw new Error("MODULE_NOT_FOUND");
        },
        existsSync: () => false,
        isExecutableFile: () => false,
        realpathSync: (p) => p,
      }),
    (err) => {
      assert.ok(err instanceof OxreactBinaryNotFoundError);
      assert.equal(err.expectedPackage, null);
      assert.match(err.message, /freebsd-x64/);
      assert.match(err.message, /darwin-arm64/);
      return true;
    },
  );
});

test("cli shim forwards arguments, exit codes, and signals from OXREACT_BIN", { skip: process.platform === "win32" }, () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-cli-shim-"));
  try {
    const fakeBin = path.join(dir, "fake-oxreact");
    fs.writeFileSync(
      fakeBin,
      `#!/bin/sh
if [ "$1" = "--exit" ]; then
  printf "args:%s\\n" "$*"
  exit "$2"
fi
if [ "$1" = "--kill-self" ]; then
  kill -TERM $$
  sleep 2
fi
echo "unexpected"
exit 99
`,
      { mode: 0o755 },
    );

    const okRun = spawnSync(process.execPath, [cliEntry, "--exit", "0"], {
      env: { ...process.env, OXREACT_BIN: fakeBin },
      encoding: "utf8",
    });
    assert.equal(okRun.status, 0);
    assert.equal(okRun.signal, null);
    assert.match(okRun.stdout, /args:--exit 0/);

    const errRun = spawnSync(process.execPath, [cliEntry, "--exit", "42"], {
      env: { ...process.env, OXREACT_BIN: fakeBin },
      encoding: "utf8",
    });
    assert.equal(errRun.status, 42);
    assert.equal(errRun.signal, null);

    const sigRun = spawnSync(process.execPath, [cliEntry, "--kill-self"], {
      env: { ...process.env, OXREACT_BIN: fakeBin },
      encoding: "utf8",
    });
    assert.equal(sigRun.signal, "SIGTERM");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
