// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";

import { checkImports, classifyDll, SYSTEM_DLLS } from "./windows-dlls.mjs";

// The import table of the published @strange-quark/cli-win32-x64@0.2.0
// bin/squark-runtime.exe, in table order (read with readPeImports and
// llvm-readobj --coff-imports, which agree).
const RUNTIME_0_2_0_X64 = [
  "bcryptprimitives.dll", "kernel32.dll", "user32.dll", "advapi32.dll", "gdi32.dll",
  "api-ms-win-core-synch-l1-2-0.dll", "oleaut32.dll", "bcrypt.dll", "ws2_32.dll", "ntdll.dll",
  "combase.dll", "shell32.dll", "ole32.dll", "crypt32.dll", "dwrite.dll", "dxgi.dll",
  "setupapi.dll", "dbghelp.dll", "api-ms-win-core-winrt-error-l1-1-0.dll", "KERNEL32.dll",
  "USER32.dll", "ADVAPI32.dll", "imm32.dll", "dwmapi.dll", "uxtheme.dll", "winmm.dll",
  "VCRUNTIME140.dll", "VCRUNTIME140_1.dll", "api-ms-win-crt-math-l1-1-0.dll",
  "api-ms-win-crt-runtime-l1-1-0.dll", "api-ms-win-crt-string-l1-1-0.dll",
  "api-ms-win-crt-convert-l1-1-0.dll", "api-ms-win-crt-stdio-l1-1-0.dll",
  "api-ms-win-crt-heap-l1-1-0.dll", "api-ms-win-crt-environment-l1-1-0.dll",
  "api-ms-win-crt-time-l1-1-0.dll", "api-ms-win-crt-locale-l1-1-0.dll",
  "api-ms-win-crt-multibyte-l1-1-0.dll", "api-ms-win-crt-utility-l1-1-0.dll",
];

test("the 0.2.0 runtime fails only on the Visual C++ runtime", () => {
  const { resolved, rejected, systemOnly } = checkImports({ imports: RUNTIME_0_2_0_X64, delayImports: [] });
  assert.equal(systemOnly, false);
  assert.deepEqual(
    rejected.map((library) => library.name),
    ["VCRUNTIME140.dll", "VCRUNTIME140_1.dll"],
  );
  assert.match(rejected[0].reason, /MSVC redistributable/);
  // kernel32, user32 and advapi32 appear twice, in two cases, and count once.
  assert.equal(resolved.length, RUNTIME_0_2_0_X64.length - 3);
});

test("without the Visual C++ runtime the 0.2.0 import list is system DLLs only", () => {
  const imports = RUNTIME_0_2_0_X64.filter((name) => !name.startsWith("VCRUNTIME"));
  const { rejected, systemOnly } = checkImports({ imports, delayImports: [] });
  assert.deepEqual(rejected, []);
  assert.equal(systemOnly, true);
});

test("every allowed DLL says what it is for and is lower-case", () => {
  for (const [name, reason] of SYSTEM_DLLS) {
    assert.equal(name, name.toLowerCase());
    assert.match(name, /\.dll$/);
    assert.ok(reason.length > 10, `${name} needs a reason`);
  }
});

test("classifyDll rejects redistributable, unknown and newer-than-Windows-10 DLLs", () => {
  for (const name of ["MSVCP140.dll", "vcruntime140d.dll", "ucrtbased.dll", "concrt140.dll"]) {
    assert.deepEqual(classifyDll(name), {
      system: false,
      reason: "Visual C++ runtime: needs the MSVC redistributable, not part of Windows",
    });
  }
  for (const name of ["dxcompiler.dll", "libEGL.dll", "api-ms-win-crt-made-up-l1-1-0.dll", "api-ms-win-core-synch-l1-3-0.dll"]) {
    assert.deepEqual(classifyDll(name), { system: false, reason: "not a Windows system DLL" });
  }
  assert.equal(classifyDll("API-MS-WIN-CRT-HEAP-L1-1-0.DLL").system, true);
  assert.equal(classifyDll("Kernel32.DLL").system, true);
});

test("checkImports marks delay-loaded DLLs and needs at least one", () => {
  const { resolved, systemOnly } = checkImports({ imports: ["KERNEL32.dll"], delayImports: ["dwmapi.dll", "kernel32.dll"] });
  assert.deepEqual(
    resolved.map(({ name, loadedAt }) => [name, loadedAt]),
    [["KERNEL32.dll", "startup"], ["dwmapi.dll", "first call"]],
  );
  assert.equal(systemOnly, true);
  assert.equal(checkImports({ imports: [], delayImports: [] }).systemOnly, false);
});
