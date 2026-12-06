# SPDX-License-Identifier: MIT
# Fetch the upstream portable compiler in CI. The CLI uses makensis on PATH.
$ErrorActionPreference = 'Stop'
$archive = Join-Path $env:RUNNER_TEMP 'nsis-3.11.zip'
$url = 'https://downloads.sourceforge.net/project/nsis/NSIS%203/3.11/nsis-3.11.zip'
Invoke-WebRequest -Uri $url -OutFile $archive -TimeoutSec 90
if ((Get-FileHash -Algorithm SHA256 $archive).Hash -ne 'c7d27f780ddb6cffb4730138cd1591e841f4b7edb155856901cdf5f214394fa1') {
    throw 'NSIS 3.11 download checksum mismatch'
}
Expand-Archive -LiteralPath $archive -DestinationPath $env:RUNNER_TEMP -Force
$dir = Join-Path $env:RUNNER_TEMP 'nsis-3.11'
if (!(Test-Path "$dir\makensis.exe")) { throw 'NSIS compiler missing from archive' }
$dir | Out-File -FilePath $env:GITHUB_PATH -Encoding utf8 -Append
