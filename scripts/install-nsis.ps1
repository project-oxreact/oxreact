# SPDX-License-Identifier: MIT
# Fetch the upstream portable compiler in CI. The CLI uses makensis on PATH.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false  # Handle curl failures in the retry loop.
$archive = Join-Path $env:RUNNER_TEMP 'nsis-3.11.zip'
$expected = 'c7d27f780ddb6cffb4730138cd1591e841f4b7edb155856901cdf5f214394fa1'
# MacPorts serves the upstream ZIP as a static file. SourceForge is the fallback.
$mirror = 'https://distfiles.macports.org/nsis/nsis-3.11.zip'
$upstream = 'https://sourceforge.net/projects/nsis/files/NSIS%203/3.11/nsis-3.11.zip/download'
$sources = @($mirror, $upstream, $mirror)
for ($i = 0; $i -lt $sources.Count; $i++) {
    $url = $sources[$i]
    $contentType = curl.exe --silent --show-error --fail --location --max-redirs 8 `
        --connect-timeout 15 --max-time 90 --output $archive --write-out '%{content_type}' $url
    if ($LASTEXITCODE -eq 0) {
        $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash
        if ($actual -eq $expected) { break }

        $size = (Get-Item -LiteralPath $archive).Length
        $prefix = [byte[]]@(Get-Content -LiteralPath $archive -AsByteStream -TotalCount 16)
        $hex = [BitConverter]::ToString($prefix)
        $reason = "checksum mismatch (SHA-256 $actual, $size bytes, Content-Type '$contentType', first bytes '$hex')"
    } else {
        $reason = "curl exited with code $LASTEXITCODE"
    }

    $message = "NSIS 3.11 download from $url failed: $reason"
    if ($i -eq $sources.Count - 1) { throw $message }
    Write-Warning $message
    Start-Sleep -Seconds ($i + 1)
}
Expand-Archive -LiteralPath $archive -DestinationPath $env:RUNNER_TEMP -Force
$dir = Join-Path $env:RUNNER_TEMP 'nsis-3.11'
if (!(Test-Path "$dir\makensis.exe")) { throw 'NSIS compiler missing from archive' }
$dir | Out-File -FilePath $env:GITHUB_PATH -Encoding utf8 -Append
