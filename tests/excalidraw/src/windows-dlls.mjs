// SPDX-License-Identifier: MIT
// Which DLLs a shipped Windows executable may import: only those every
// Windows 10 or later install already has, so the one .exe runs on a clean
// machine with nothing installed beside it.
//
//   node tests/excalidraw/src/windows-dlls.mjs <file.exe>...
//
// prints each file's import tables and exits 1 when one imports a DLL that
// is not part of Windows.

import path from "node:path";
import { fileURLToPath } from "node:url";

import { readPeImports } from "./pe.mjs";

/**
 * The Windows DLLs the runtime imports, lower-cased, with what it uses each
 * for. The list is what the published 0.2.0 oxreact-runtime.exe imports on
 * x86-64 and ARM64, less the Visual C++ runtime. All are in System32 on
 * Windows 10 and later. A new import fails the check until it is added here
 * with the reason it is part of Windows.
 */
export const SYSTEM_DLLS = new Map([
  ["kernel32.dll", "Win32 base API: files, threads, memory (Rust std, V8)"],
  ["ntdll.dll", "NT native API: NtCreateFile, NtReadFile, RtlNtStatusToDosError (Rust std, named pipes)"],
  ["advapi32.dll", "registry, event tracing and process tokens"],
  ["user32.dll", "windows, messages and input (winit)"],
  ["gdi32.dll", "regions and device capabilities (winit)"],
  ["imm32.dll", "input method composition (winit text input)"],
  ["dwmapi.dll", "Desktop Window Manager window attributes (winit)"],
  ["uxtheme.dll", "window themes (winit)"],
  ["shell32.dll", "dropped files and shell items"],
  ["ole32.dll", "COM and OLE drag and drop"],
  ["oleaut32.dll", "COM error info and BSTRs (windows crate)"],
  ["combase.dll", "COM base: free-threaded marshaler, task memory (windows crate)"],
  ["dxgi.dll", "DXGI adapter enumeration (wgpu Direct3D 12)"],
  ["dwrite.dll", "DirectWrite factory (system fonts)"],
  ["bcrypt.dll", "BCryptGenRandom (random numbers)"],
  ["bcryptprimitives.dll", "ProcessPrng, Rust std's random source"],
  ["crypt32.dll", "certificate store (system root certificates)"],
  ["ws2_32.dll", "Winsock sockets (Rust std net)"],
  ["setupapi.dll", "SetupDi device enumeration"],
  ["dbghelp.dll", "stack trace symbols (V8 links it)"],
  ["winmm.dll", "timeGetTime (V8 links it)"],
  // API sets: the loader resolves them to the DLL that implements them
  // (kernelbase.dll and friends), so no file of that name has to exist.
  ["api-ms-win-core-synch-l1-2-0.dll", "API set for WaitOnAddress and WakeByAddress* (Rust std), Windows 8 and later"],
  ["api-ms-win-core-winrt-error-l1-1-0.dll", "API set for RoOriginateErrorW (windows crate), Windows 8.1 and later"],
]);

// The Universal CRT has been part of Windows since Windows 10, in
// ucrtbase.dll behind these API sets. Only the sets Windows 10 has match.
const UCRT_API_SET =
  /^api-ms-win-crt-(conio|convert|environment|filesystem|heap|locale|math|multibyte|private|process|runtime|stdio|string|time|utility)-l1-1-0\.dll$/;

// The Visual C++ runtime ships with Visual Studio's redistributable, not
// with Windows: a clean install lacks it, so an executable that imports it
// does not start there. Linking the static CRT (+crt-static) removes these.
const VISUAL_CPP_RUNTIME = /^(vcruntime|msvcp|concrt|vccorlib|vcomp|vcamp|mfc)\d+.*\.dll$|^ucrtbased\.dll$/;

/** Why `name` may or may not be imported: { system, reason }. */
export function classifyDll(name) {
  const lower = name.toLowerCase();
  if (SYSTEM_DLLS.has(lower)) return { system: true, reason: SYSTEM_DLLS.get(lower) };
  if (UCRT_API_SET.test(lower)) return { system: true, reason: "Universal CRT API set (ucrtbase.dll, Windows 10 and later)" };
  if (VISUAL_CPP_RUNTIME.test(lower)) {
    return { system: false, reason: "Visual C++ runtime: needs the MSVC redistributable, not part of Windows" };
  }
  return { system: false, reason: "not a Windows system DLL" };
}

/**
 * Classifies the DLLs that `tables` ({ imports, delayImports } from
 * readPeImports) name, once each whatever their case. `systemOnly` holds when
 * there is at least one and every one is part of Windows.
 */
export function checkImports(tables) {
  const resolved = [];
  const seen = new Set();
  const visit = (name, loadedAt) => {
    const key = name.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    resolved.push({ name, loadedAt, ...classifyDll(name) });
  };
  for (const name of tables.imports) visit(name, "startup");
  for (const name of tables.delayImports) visit(name, "first call");
  const rejected = resolved.filter((library) => !library.system);
  return { resolved, rejected, systemOnly: resolved.length > 0 && rejected.length === 0 };
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const files = process.argv.slice(2);
  if (files.length === 0) {
    console.error("usage: node tests/excalidraw/src/windows-dlls.mjs <file.exe>...");
    process.exit(2);
  }
  for (const file of files) {
    const tables = readPeImports(file);
    if (!tables) {
      console.log(`${file}: not a PE image`);
      process.exitCode = 1;
      continue;
    }
    const { resolved, rejected, systemOnly } = checkImports(tables);
    console.log(`${file}: ${tables.format}, ${resolved.length} DLLs, ${systemOnly ? "system DLLs only" : "NOT system DLLs only"}`);
    for (const library of resolved) {
      console.log(`  ${library.system ? "ok  " : "FAIL"} ${library.name} (${library.loadedAt}): ${library.reason}`);
    }
    if (rejected.length > 0) process.exitCode = 1;
  }
}
