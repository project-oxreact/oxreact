# SPDX-License-Identifier: MIT
$ErrorActionPreference = 'Stop'
$fixture = Join-Path $env:RUNNER_TEMP ("sq-sign-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $fixture | Out-Null
$support = 'crates/squark-cli/tests/support'
$previousPath = $env:PATH
try {
    $sdk = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    $env:SQ_TEST_SIGNTOOL = (Get-ChildItem "$sdk\*\x64\signtool.exe" |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1).FullName
    if (!$env:SQ_TEST_SIGNTOOL) { throw 'Windows SDK SignTool missing' }
    rustc --edition=2024 -O "$support/nsis_probe.rs" -o "$fixture/probe.exe"
    if ($LASTEXITCODE) { throw 'Could not build probe' }
    rustc --edition=2024 -O "$support/nsis_test_signtool.rs" -o "$fixture/signtool.exe"
    if ($LASTEXITCODE) { throw 'Could not build offline signing fixture' }
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=SQ fixture $([guid]::NewGuid())" -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddDays(1)
    Export-Certificate -Cert $cert -FilePath "$fixture/trust.cer" | Out-Null
    Import-Certificate -FilePath "$fixture/trust.cer" -CertStoreLocation Cert:\CurrentUser\Root | Out-Null
    $env:SQUARK_WINDOWS_SIGN_THUMBPRINT = $cert.Thumbprint
    $env:SQUARK_WINDOWS_TIMESTAMP_URL = 'https://timestamp.invalid/fixture'
    $env:PATH = "$fixture;$previousPath"
    python "$support/windows_nsis.py" target/debug/squark.exe "$fixture/probe.exe"
    if ($LASTEXITCODE) { throw "NSIS lifecycle test failed ($LASTEXITCODE)" }
} finally {
    $env:PATH = $previousPath
    if ($cert) {
        Remove-Item "Cert:\CurrentUser\Root\$($cert.Thumbprint)" -ErrorAction SilentlyContinue
        Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey -ErrorAction SilentlyContinue
    }
    Remove-Item $fixture -Force -Recurse
}
