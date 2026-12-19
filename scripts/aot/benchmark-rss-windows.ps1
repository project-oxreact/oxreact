# SPDX-License-Identifier: MIT
# One numeric PID per request. Never query paths, command lines or owners.
# Keep the CIM provider warm between requests. EOF ends the helper.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
while ($null -ne ($line = [Console]::ReadLine())) {
    $root = [int]::Parse($line)
    $rows = Get-CimInstance -ClassName Win32_Process -Property ProcessId,ParentProcessId,CreationDate,WorkingSetSize -OperationTimeoutSec 3 -ErrorAction Stop
    $table = [System.Text.StringBuilder]::new()
    $found = $false
    foreach ($row in $rows) {
        if ($row.ProcessId -eq 0) { continue }
        if ($row.ProcessId -eq $root) { $found = $true }
        $born = if ($null -eq $row.CreationDate) { 0 } else { $row.CreationDate.ToUniversalTime().Ticks }
        $parent = if ($null -eq $row.ParentProcessId) { -1 } else { $row.ParentProcessId }
        [void]$table.Append(('{0} {1} {2} {3};' -f $row.ProcessId,$parent,[uint64]$row.WorkingSetSize,$born))
    }
    if ($table.Length -eq 0) { throw 'CIM returned an empty process table' }
    if (!$found) {
        [Console]::WriteLine('exited')
        continue
    }
    # PeakWorkingSet64 is already in bytes. Never use virtual/private bytes
    # or add individual child lifetime peaks from different instants.
    try {
        $process = [System.Diagnostics.Process]::GetProcessById($root)
    } catch [System.ArgumentException] {
        [Console]::WriteLine('exited')
        continue
    }
    try {
        if ($process.HasExited) {
            [Console]::WriteLine('exited')
            continue
        }
        [Console]::WriteLine(('{0};{1}' -f $process.PeakWorkingSet64,$table.ToString()))
    } finally {
        $process.Dispose()
    }
}
