# SPDX-License-Identifier: MIT
param([Parameter(Mandatory)][string]$Uninstaller)
$ErrorActionPreference = 'Stop'
& signtool sign /fd SHA256 /sha1 $env:OXREACT_NSIS_CERT /tr $env:OXREACT_NSIS_TIMESTAMP /td SHA256 $Uninstaller
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& signtool verify /pa /all $Uninstaller
exit $LASTEXITCODE
