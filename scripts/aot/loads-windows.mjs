// SPDX-License-Identifier: MIT
// Real Windows runtime load collector.
//
// A PowerShell supervisor starts the audited executable, samples the process
// tree through Win32_Process (CIM) so helper processes are accounted for, and
// reads each live process's module list through System.Diagnostics.Process.
// A process whose module list was never captured (including one that exited
// before observation), a helper that outlives the bounded run, or a failed
// module query fails the capture instead of being dropped. The raw capture is
// written separately and converted into the normalized trace with file
// digests by Node; the auditor never executes the target.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import {
  canonicalExistingFile,
  finalizeTrace,
  sha256File,
  timeoutSeconds,
  writeTraceExclusive,
} from "./loads-common.mjs";

const WINDOWS_SCRIPT = String.raw`
$ErrorActionPreference = 'Stop'
$exe = $env:OXREACT_AUDIT_WIN_EXE
$outPath = $env:OXREACT_AUDIT_WIN_OUT
$timeoutMs = [int]$env:OXREACT_AUDIT_WIN_TIMEOUT_MS
# Windows PowerShell 5.1 returns a top-level JSON array as a single
# pipeline item. Read an object property so quoting sees individual args.
$invocation = ConvertFrom-Json -InputObject $env:OXREACT_AUDIT_WIN_ARGS
$argList = $invocation.argv
if ($argList -isnot [array]) { throw 'invalid audit argument list' }

function Quote-Arg([string]$arg) {
  if ($arg.Length -eq 0) { return '""' }
  if ($arg -notmatch '[\s"]') { return $arg }
  $sb = New-Object System.Text.StringBuilder
  [void]$sb.Append('"')
  $bs = 0
  foreach ($ch in $arg.ToCharArray()) {
    if ($ch -eq '\') { $bs += 1 }
    elseif ($ch -eq '"') {
      [void]$sb.Append(('\' * (2 * $bs + 1)) + '"')
      $bs = 0
    } else {
      if ($bs -gt 0) { [void]$sb.Append('\' * $bs); $bs = 0 }
      [void]$sb.Append($ch)
    }
  }
  if ($bs -gt 0) { [void]$sb.Append('\' * (2 * $bs)) }
  [void]$sb.Append('"')
  return $sb.ToString()
}

function Write-Capture($capture) {
  $json = $capture | ConvertTo-Json -Depth 12 -Compress
  $enc = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($outPath, $json, $enc)
}

$known = @{}
$modules = @{}
$rootPid = 0
$rootExitCode = $null
$timedOut = $false
$rootProc = $null
$snapshots = 0

function Add-Known([int]$processId, [int]$ppid, [string]$procExe) {
  $key = [string]$processId
  if (-not $known.ContainsKey($key)) {
    $known[$key] = @{ pid = $processId; ppid = $ppid; exe = $procExe; exitCode = $null }
    $modules[$key] = @{}
  }
}

function Update-Known($snapshot) {
  $changed = $true
  while ($changed) {
    $changed = $false
    foreach ($entry in $snapshot) {
      $key = [string]$entry.ProcessId
      if ($known.ContainsKey($key)) { continue }
      $parentKey = [string]$entry.ParentProcessId
      if (-not $known.ContainsKey($parentKey)) { continue }
      $procExe = $entry.ExecutablePath
      if ([string]::IsNullOrWhiteSpace($procExe)) {
        throw "cannot resolve executable path for process $($entry.ProcessId)"
      }
      if (-not (Test-Path -LiteralPath $procExe -PathType Leaf)) {
        throw "process $($entry.ProcessId) executable does not exist: $procExe"
      }
      Add-Known ([int]$entry.ProcessId) ([int]$entry.ParentProcessId) ([string]$procExe)
      $changed = $true
    }
  }
}

function Update-Modules([string]$key) {
  try {
    $proc = [System.Diagnostics.Process]::GetProcessById([int]$key)
    if ($proc.HasExited) { return }
    $list = $proc.Modules
    foreach ($mod in $list) {
      $fileName = $mod.FileName
      if ([string]::IsNullOrWhiteSpace($fileName)) {
        throw "module without a file name in process $key"
      }
      $modules[$key][$fileName] = $true
    }
  } catch [System.ArgumentException] {
    return
  } catch {
    try {
      $probe = [System.Diagnostics.Process]::GetProcessById([int]$key)
      if ($probe.HasExited) { return }
    } catch {
      return
    }
    throw "cannot enumerate modules for process $key ($($_.Exception.Message))"
  }
}

function Snapshot {
  $script:snapshots += 1
  return @(Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,ExecutablePath -ErrorAction Stop)
}

function Build-Result {
  $procs = @()
  $procKeys = @($known.Keys | Sort-Object { [int]$_ })
  foreach ($key in $procKeys) {
    $p = $known[$key]
    $entry = @{ pid = [int]$p.pid; ppid = [int]$p.ppid; exe = [string]$p.exe; exitCode = $p.exitCode }
    if ([int]$p.pid -eq $rootPid) { $entry.exitCode = $rootExitCode }
    $procs += $entry
  }
  $mods = @{}
  foreach ($key in $procKeys) {
    $mods[$key] = @($modules[$key].Keys | Sort-Object)
  }
  return @{
    rootPid = $rootPid
    rootExe = $exe
    rootExitCode = $rootExitCode
    timedOut = $timedOut
    snapshots = $script:snapshots
    processes = $procs
    modules = $mods
    error = $null
  }
}

try {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $exe
  $psi.UseShellExecute = $false
  $psi.WorkingDirectory = [Environment]::CurrentDirectory
  $psi.Arguments = (($argList | ForEach-Object { Quote-Arg ([string]$_) }) -join ' ')
  $rootProc = [System.Diagnostics.Process]::Start($psi)
  $rootPid = $rootProc.Id
  Add-Known $rootPid 0 $exe
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  # Avoid missing the initial modules while the CIM provider warms up.
  Update-Modules ([string]$rootPid)
  do {
    if ($sw.ElapsedMilliseconds -gt $timeoutMs) { $timedOut = $true; break }
    $snapshot = Snapshot
    Update-Known $snapshot
    $keys = @($known.Keys)
    foreach ($key in $keys) { Update-Modules $key }
    Start-Sleep -Milliseconds 15
    try { $rootProc.Refresh() } catch {}
  } while (-not $rootProc.HasExited)
  if (-not $timedOut) {
    $rootProc.Refresh()
    $rootExitCode = $rootProc.ExitCode
    # Capture late helpers and wait for any observed helper to finish.
    $snapshot = Snapshot
    Update-Known $snapshot
    while ($true) {
      if ($sw.ElapsedMilliseconds -gt $timeoutMs) { $timedOut = $true; break }
      $alive = @()
      foreach ($key in @($known.Keys)) {
        if ([int]$key -eq $rootPid) { continue }
        try {
          $candidate = [System.Diagnostics.Process]::GetProcessById([int]$key)
          if (-not $candidate.HasExited) { $alive += $key; Update-Modules $key }
        } catch {}
      }
      if ($alive.Count -eq 0) { break }
      Start-Sleep -Milliseconds 15
    }
  }
  if ($timedOut) {
    & taskkill.exe /PID $rootPid /T /F 2>$null | Out-Null
    Write-Capture (Build-Result)
    exit 1
  }
  foreach ($key in @($known.Keys)) {
    if ($modules[$key].Count -eq 0) {
      throw "process $key had no loaded modules captured before exit (unverifiable capture)"
    }
  }
  if ($known.Count -eq 0 -or -not $known.ContainsKey([string]$rootPid)) {
    throw "root process was not observed"
  }
  Write-Capture (Build-Result)
  exit 0
} catch {
  $message = $_.Exception.Message
  if ($rootProc -and -not $rootProc.HasExited) {
    try { $rootProc.Kill() } catch {}
  }
  $capture = @{
    rootPid = $rootPid
    rootExe = $exe
    rootExitCode = $rootExitCode
    timedOut = $timedOut
    processes = @()
    modules = @{}
    error = $message
  }
  try { Write-Capture $capture } catch {}
  [Console]::Error.WriteLine("loads-windows capture error: $message")
  exit 1
}
`;

export function buildWindowsTraceFromCapture(capture) {
  if (!capture || typeof capture !== "object" || Array.isArray(capture)) throw new Error("Windows capture is missing");
  if (capture.error) throw new Error(`Windows capture failed: ${capture.error}`);
  if (capture.timedOut) throw new Error("Windows capture timed out");
  if (!Number.isSafeInteger(capture.rootPid) || capture.rootPid <= 0) throw new Error("Windows capture lacks rootPid");
  if (!Number.isSafeInteger(capture.rootExitCode)) throw new Error("Windows capture lacks root exit code");
  if (capture.rootExitCode !== 0) throw new Error(`Windows capture root exited with code ${capture.rootExitCode}`);
  if (!Array.isArray(capture.processes) || capture.processes.length === 0) throw new Error("Windows capture lacks processes");
  if (!capture.modules || typeof capture.modules !== "object" || Array.isArray(capture.modules)) {
    throw new Error("Windows capture lacks module map");
  }
  const processes = capture.processes.map((proc) => {
    if (!proc || !Number.isSafeInteger(proc.pid) || !Number.isSafeInteger(proc.ppid)) {
      throw new Error("Windows capture process entry is malformed");
    }
    const key = String(proc.pid);
    if (!Object.hasOwn(capture.modules, key) || !Array.isArray(capture.modules[key])) {
      throw new Error(`Windows capture is missing the loaded module list for process ${proc.pid}`);
    }
    return {
      pid: proc.pid,
      ppid: proc.ppid,
      exe: proc.exe,
      state: "exited",
      exitCode: proc.pid === capture.rootPid ? capture.rootExitCode : (proc.exitCode ?? null),
      loadedComplete: true,
      loaded: capture.modules[key].map((filePath) => ({ path: filePath, kind: "library" })),
    };
  });
  return finalizeTrace({
    platform: "windows",
    rootPid: capture.rootPid,
    processes,
    command: capture.command,
    exitCode: capture.rootExitCode,
    target: capture.target ?? null,
    capturedAt: capture.capturedAt ?? new Date().toISOString(),
    extraCollector: capture.extraCollector ?? {},
    rawCapture: capture.rawCapture ?? null,
    accounting: capture.accounting ?? null,
  });
}

export function collect(output, executable, args, options = {}) {
  if (process.platform !== "win32") throw new Error("loads-windows.mjs is only supported on Windows");
  if (!output || !executable) throw new Error("usage on Windows: loads-windows.mjs OUT.json BINARY [ARGS...]");
  const exe = canonicalExistingFile(executable, "audited executable");
  const before = sha256File(exe, "audited executable");
  const outputPath = path.resolve(output);
  const rawPath = `${outputPath}.capture.json`;
  fs.mkdirSync(path.dirname(outputPath), { recursive: true });
  for (const file of [outputPath, rawPath]) if (fs.existsSync(file)) throw new Error(`refusing to overwrite ${file}`);
  const limit = timeoutSeconds(options.timeoutSeconds ?? 90);
  const timeoutMs = Math.round(Math.min(limit, 3600) * 1000);
  const powershell = process.env.OXREACT_POWERSHELL || "powershell.exe";
  const encoded = Buffer.from(WINDOWS_SCRIPT, "utf16le").toString("base64");
  const child = spawnSync(powershell, [
    "-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
    "-EncodedCommand", encoded,
  ], {
    stdio: ["ignore", "inherit", "inherit"],
    timeout: timeoutMs + 30000,
    env: {
      ...process.env,
      OXREACT_AUDIT_WIN_EXE: exe,
      OXREACT_AUDIT_WIN_ARGS: JSON.stringify({argv: args}),
      OXREACT_AUDIT_WIN_OUT: rawPath,
      OXREACT_AUDIT_WIN_TIMEOUT_MS: String(timeoutMs),
    },
  });
  if (child.error) throw child.error;
  let captureText = null;
  try {
    captureText = fs.readFileSync(rawPath, "utf8");
  } catch {
    captureText = null;
  }
  if (child.status !== 0) {
    let detail = `status ${child.status ?? "signal"}`;
    if (captureText) {
      try {
        const capture = JSON.parse(captureText);
        if (capture.error) detail = capture.error;
        else if (capture.timedOut) detail = "timed out";
      } catch {
        // Keep the process status as the diagnostic.
      }
    }
    throw new Error(`Windows capture failed: ${detail}`);
  }
  if (!captureText) throw new Error("Windows capture produced no raw capture file");
  let capture;
  try {
    capture = JSON.parse(captureText);
  } catch (error) {
    throw new Error(`Windows capture is not valid JSON: ${error.message}`);
  }
  if (capture.error) throw new Error(`Windows capture failed: ${capture.error}`);
  if (before !== sha256File(exe, "audited executable")) throw new Error("audited executable changed while running");
  const rawCapture = {
    format: "windows-capture",
    file: path.basename(rawPath),
    sha256: sha256File(rawPath, "Windows capture"),
    bytes: fs.statSync(rawPath).size,
  };
  const trace = buildWindowsTraceFromCapture({
    ...capture,
    command: [exe, ...args],
    target: options.target ?? process.env.OXREACT_AUDIT_TARGET ?? null,
    extraCollector: { moduleTracing: "powershell-process-modules", pollIntervalMs: 15 },
    rawCapture,
    accounting: {
      pollIntervalMs: 15,
      moduleListsComplete: true,
      ...(Number.isSafeInteger(capture.snapshots) ? { snapshots: capture.snapshots } : {}),
    },
  });
  writeTraceExclusive(outputPath, trace);
  return trace;
}

const isDirectRun =
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (isDirectRun) {
  try {
    collect(process.argv[2], process.argv[3], process.argv.slice(4));
  } catch (error) {
    console.error(`loads-windows: ${error.message}`);
    process.exitCode = 1;
  }
}
