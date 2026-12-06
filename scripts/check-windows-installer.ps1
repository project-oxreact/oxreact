# SPDX-License-Identifier: MIT
# Run only on disposable GitHub Actions runners. This fixture temporarily adds
# its public signing certificate to the machine trust store.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true') {
    throw 'check-windows-installer.ps1 changes the machine trust store and runs only on CI runners'
}
$fixture = Join-Path $env:RUNNER_TEMP ("sq-sign-" + [guid]::NewGuid())
$support = 'crates/squark-cli/tests/support'
$previousPath = $env:PATH
$failures = [Collections.Generic.List[System.Management.Automation.ErrorRecord]]::new()
$keyAttempted = $false
$trustAttempted = $false

function Invoke-Step([string]$Name, [int]$Seconds, [string]$Program, [string[]]$Arguments) {
    python -u "$support/installer_process.py" $Name $Seconds $Program @Arguments
    if ($LASTEXITCODE) { throw "$Name failed ($LASTEXITCODE)" }
}

function Invoke-Cleanup([scriptblock]$Action) {
    try { & $Action } catch {
        Write-Warning "Fixture cleanup failed: $_"
        $failures.Add($_)
    }
}

Write-Host "[NSIS] Create signing fixture at $fixture"
New-Item -ItemType Directory -Path $fixture | Out-Null
$env:SQ_TEST_CERT_SUBJECT = "CN=$(Split-Path -Leaf $fixture)"
$env:SQ_TEST_PUBLIC_CERT = Join-Path $fixture 'trust.cer'
try {
    Write-Host '[NSIS] Locate Windows SDK SignTool'
    $sdk = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    $env:SQ_TEST_SIGNTOOL = (Get-ChildItem "$sdk\*\x64\signtool.exe" |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1).FullName
    if (!$env:SQ_TEST_SIGNTOOL) { throw 'Windows SDK SignTool missing' }
    Invoke-Step 'Check fixture process deadlines' 30 python @('-u', "$support/test_installer_process.py")
    Invoke-Step 'Compile the application probe' 90 rustc @('--edition=2024', '-O', "$support/nsis_probe.rs", '-o', "$fixture/probe.exe")
    Invoke-Step 'Compile the offline signing probe' 90 rustc @('--edition=2024', '-O', "$support/nsis_test_signtool.rs", '-o', "$fixture/signtool.exe")

    $create = {
        $ErrorActionPreference = 'Stop'
        Write-Host ('[NSIS] Load the Certificate provider in Windows PowerShell ' + $PSVersionTable.PSVersion)
        $security = Import-Module Microsoft.PowerShell.Security -PassThru
        Get-PSDrive -Name Cert -PSProvider Certificate | Out-Null
        Write-Host ('[NSIS] Certificate drive ready via ' + $security.Path + '. Load the PKI module')
        Import-Module PKI
        Write-Host '[NSIS] Generate the nonexportable key with the Microsoft Software Key Storage Provider'
        $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $env:SQ_TEST_CERT_SUBJECT -CertStoreLocation Cert:\CurrentUser\My -Provider 'Microsoft Software Key Storage Provider' -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddDays(1)
        Write-Host '[NSIS] Export the fixture public certificate'
        Export-Certificate -Cert $cert -FilePath $env:SQ_TEST_PUBLIC_CERT | Out-Null
    }
    $keyAttempted = $true
    Invoke-Step 'Create the current-user signing key' 90 powershell.exe @('-NoProfile', '-NonInteractive', '-Command', $create.ToString())
    Write-Host '[NSIS] Read the fixture signing thumbprint'
    $env:SQUARK_WINDOWS_SIGN_THUMBPRINT = [Security.Cryptography.X509Certificates.X509Certificate2]::new($env:SQ_TEST_PUBLIC_CERT).Thumbprint

    # CurrentUser\Root can display a consent dialog, even in a noninteractive
    # shell. Hosted runners are disposable and already elevated. Trust only the
    # public code-signing cert in the machine store; the private key stays per-user.
    $trustAttempted = $true
    Invoke-Step 'Trust fixture certificate on the disposable runner' 30 certutil.exe @('-silent', '-f', '-addstore', 'Root', $env:SQ_TEST_PUBLIC_CERT)
    $env:SQUARK_WINDOWS_TIMESTAMP_URL = 'https://timestamp.invalid/fixture'
    $env:PATH = "$fixture;$previousPath"
    Invoke-Step 'Run signed per-user installer lifecycle' 480 python @('-u', "$support/windows_nsis.py", 'target/debug/squark.exe', "$fixture/probe.exe")
} catch {
    $failures.Add($_)
} finally {
    $env:PATH = $previousPath
    $removeTrust = {
        $ErrorActionPreference = 'Stop'
        Import-Module Microsoft.PowerShell.Security
        $certs = @(Get-ChildItem Cert:\LocalMachine\Root | Where-Object Subject -eq $env:SQ_TEST_CERT_SUBJECT)
        if (!$certs.Count) { Write-Host '[NSIS] No fixture certificate in machine trust' }
        $certs | ForEach-Object { Remove-Item -LiteralPath $_.PSPath -Force -Confirm:$false }
    }
    $removeKey = {
        $ErrorActionPreference = 'Stop'
        Import-Module Microsoft.PowerShell.Security
        $certs = @(Get-ChildItem Cert:\CurrentUser\My | Where-Object Subject -eq $env:SQ_TEST_CERT_SUBJECT)
        if (!$certs.Count) { Write-Host '[NSIS] No fixture certificate in the current-user store' }
        $certs | ForEach-Object { Remove-Item -LiteralPath $_.PSPath -DeleteKey -Force -Confirm:$false }
    }
    if ($trustAttempted) {
        Invoke-Cleanup {
            Invoke-Step 'Remove fixture certificate from machine trust' 30 powershell.exe @('-NoProfile', '-NonInteractive', '-Command', $removeTrust.ToString())
        }
    }
    if ($keyAttempted) {
        Invoke-Cleanup {
            Invoke-Step 'Remove current-user signing key' 30 powershell.exe @('-NoProfile', '-NonInteractive', '-Command', $removeKey.ToString())
        }
    }
    Invoke-Cleanup {
        Write-Host '[NSIS] Remove temporary signing files'
        Remove-Item $fixture -Force -Recurse
    }
}
if ($failures.Count) { throw $failures[0] }
