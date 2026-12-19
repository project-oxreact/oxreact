# SPDX-License-Identifier: MIT
# The desktop workflow runs in a disposable Windows VM. Elevated Vulkan
# loaders can ignore VK_DRIVER_FILES. Register only the ICD from the pinned
# Chromium install and remove exactly that entry in the cleanup step.
param([switch]$Cleanup)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'This adapter is for disposable Windows CI runners only'
}
$registry = 'HKLM:\SOFTWARE\Khronos\Vulkan\Drivers'
if ($Cleanup) {
    if ($env:OXREACT_REGISTERED_ICD) {
        Remove-ItemProperty -Path $registry -Name $env:OXREACT_REGISTERED_ICD
    }
    return
}

$chrome = node -p "require('playwright-core').chromium.executablePath()"
if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $chrome -PathType Leaf)) {
    throw 'Install the Chromium revision pinned by the workspace first'
}
$bin = Split-Path $chrome
$icd = Join-Path $bin 'vk_swiftshader_icd.json'
foreach ($name in 'vk_swiftshader.dll', 'vulkan-1.dll', 'vk_swiftshader_icd.json') {
    if (!(Test-Path -LiteralPath (Join-Path $bin $name) -PathType Leaf)) {
        throw "Missing Chromium software rendering dependency $name"
    }
}
$manifest = Get-Content -Raw -LiteralPath $icd | ConvertFrom-Json
if ($manifest.ICD.library_path -ne '.\vk_swiftshader.dll') {
    throw 'Unexpected SwiftShader driver path'
}
if (!(Test-Path $registry)) {
    New-Item -Path $registry -Force | Out-Null
}
# No -Force here. An existing registration belongs to the runner.
New-ItemProperty -Path $registry -Name $icd -PropertyType DWord -Value 0 | Out-Null
try {
    Add-Content -LiteralPath $env:GITHUB_ENV -Value @(
        "OXREACT_REGISTERED_ICD=$icd",
        "VK_DRIVER_FILES=$icd",
        "VK_ICD_FILENAMES=$icd",
        'OXREACT_GPU_BACKEND=vulkan',
        'OXREACT_GPU_ADAPTER=software'
    )
    Add-Content -LiteralPath $env:GITHUB_PATH -Value $bin
} catch {
    Remove-ItemProperty -Path $registry -Name $icd
    throw
}
