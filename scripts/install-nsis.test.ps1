# SPDX-License-Identifier: MIT
# Reuse the verified CI download to exercise retries without a network request.
$ErrorActionPreference = 'Stop'
$runnerTemp = $env:RUNNER_TEMP
$githubPath = $env:GITHUB_PATH
$verified = Join-Path $runnerTemp 'nsis-3.11.zip'
$temp = [IO.Directory]::CreateTempSubdirectory('nsis-retry-').FullName
$requests = [Collections.Generic.List[string]]::new()

function curl.exe {
    $requests.Add($args[-1])
    $output = $args[$args.IndexOf('--output') + 1]
    $global:LASTEXITCODE = 0
    if ($recover -and $requests.Count -eq 1) {
        $global:LASTEXITCODE = 28  # curl timeout
        return
    }
    if ($recover) {
        Copy-Item -LiteralPath $verified -Destination $output -Force
        return 'application/zip'
    }
    [IO.File]::WriteAllText($output, '<html>')
    return 'text/html'
}

try {
    $env:RUNNER_TEMP = $temp
    $env:GITHUB_PATH = Join-Path $temp 'path'
    $recover = $false
    try {
        & "$PSScriptRoot/install-nsis.ps1"
        throw 'Accepted an HTML response'
    } catch {
        if ($_.Exception.Message -notlike "*checksum mismatch*6 bytes*text/html*3C-68-74-6D-6C-3E*") { throw }
    }
    if ($requests.Count -ne 3 -or (Test-Path $env:GITHUB_PATH)) {
        throw 'Expected three rejected downloads and no compiler on PATH'
    }

    $requests.Clear()
    $recover = $true
    & "$PSScriptRoot/install-nsis.ps1"
    $dir = Get-Content -LiteralPath $env:GITHUB_PATH
    if ($requests.Count -ne 2 -or $requests[0] -eq $requests[1] -or !(Test-Path (Join-Path $dir 'makensis.exe'))) {
        throw 'Expected the fallback to install the verified compiler'
    }
} finally {
    $env:RUNNER_TEMP = $runnerTemp
    $env:GITHUB_PATH = $githubPath
    Remove-Item -LiteralPath $temp -Recurse -Force
}
