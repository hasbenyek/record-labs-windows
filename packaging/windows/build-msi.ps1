param(
    [switch]$Rebuild,
    [string]$Version = "0.2.5",
    [string]$WixExe = "",
    [string]$SignPfx = $env:WINDOWS_SIGN_PFX,
    [string]$SignPassword = $env:WINDOWS_SIGN_PASSWORD,
    [string]$SignThumbprint = $env:WINDOWS_SIGN_THUMBPRINT,
    [switch]$SelfSignedDev
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$rustRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$exePath = Join-Path $rustRoot "target\release\record-labs.exe"
$wxsPath = Join-Path $PSScriptRoot "record-labs.wxs"
$signScript = Join-Path $PSScriptRoot "sign-windows.ps1"
$distDir = Join-Path $rustRoot "dist"
$msiPath = Join-Path $distDir "RecordLabs-$Version-rust-windows-x64.msi"

if ($Rebuild -or -not (Test-Path $exePath)) {
    Push-Location $rustRoot
    cargo build --release -p desktop --bin record-labs
    if ($LASTEXITCODE -ne 0) {
        Pop-Location
        exit $LASTEXITCODE
    }
    Pop-Location
}

if (-not (Test-Path $exePath)) {
    Write-Error "Missing release binary at $exePath"
    exit 1
}

$shouldSign = (-not [string]::IsNullOrWhiteSpace($SignPfx)) -or (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) -or $SelfSignedDev
if ($shouldSign) {
    $signArgs = @{ FilePath = $exePath }
    if (-not [string]::IsNullOrWhiteSpace($SignPfx)) { $signArgs.PfxPath = $SignPfx }
    if (-not [string]::IsNullOrWhiteSpace($SignPassword)) { $signArgs.PfxPassword = $SignPassword }
    if (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) { $signArgs.CertThumbprint = $SignThumbprint }
    if ($SelfSignedDev) { $signArgs.SelfSignedDev = $true }
    & $signScript @signArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$wixMode = "exe"
$wixExeResolved = $null
if (-not [string]::IsNullOrWhiteSpace($WixExe) -and (Test-Path $WixExe)) {
    $wixExeResolved = (Resolve-Path $WixExe).Path
    if ($wixExeResolved.EndsWith(".dll", [System.StringComparison]::OrdinalIgnoreCase)) {
        $wixMode = "dotnet"
    }
} else {
    $cmd = Get-Command wix -ErrorAction SilentlyContinue
    if ($cmd) {
        $wixExeResolved = $cmd.Source
    } else {
        $localWixRoot = "$env:LOCALAPPDATA\WiXToolset"
        if (Test-Path $localWixRoot) {
            $dllHit = Get-ChildItem -Path $localWixRoot -Recurse -Filter "wix.dll" -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($dllHit) {
                $wixExeResolved = $dllHit.FullName
                $wixMode = "dotnet"
            }
        }
        if (-not $wixExeResolved) {
            foreach ($pat in @(
                "${env:ProgramFiles}\WiX Toolset*\bin\wix.exe",
                "${env:ProgramFiles(x86)}\WiX Toolset*\bin\wix.exe",
                "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\*wix*\**\wix.exe"
            )) {
                $hit = Get-ChildItem -Path $pat -ErrorAction SilentlyContinue | Select-Object -First 1
                if ($hit) {
                    $wixExeResolved = $hit.FullName
                    break
                }
            }
        }
    }
}

if (-not $wixExeResolved) {
    Write-Error "wix.exe or wix.dll not found. Install WiX Toolset CLI or extract the NuGet package to $env:LOCALAPPDATA\WiXToolset."
    exit 1
}

New-Item -ItemType Directory -Force -Path $distDir | Out-Null
if (Test-Path $msiPath) {
    Remove-Item -Force $msiPath
}

$wixUiExtArg = "WixToolset.UI.wixext"
$localWixRoot = "$env:LOCALAPPDATA\WiXToolset"
if (Test-Path $localWixRoot) {
    $uiDllHit = Get-ChildItem -Path $localWixRoot -Recurse -Filter "WixToolset.UI.wixext.dll" -ErrorAction SilentlyContinue |
        Sort-Object FullName | Select-Object -First 1
    if ($uiDllHit) {
        $wixUiExtArg = $uiDllHit.FullName
    }
}

Write-Output ("Using WiX: " + $wixExeResolved)
Write-Output ("Using UI ext: " + $wixUiExtArg)
Push-Location $PSScriptRoot
try {
    if ($wixMode -eq "dotnet") {
        & dotnet $wixExeResolved build -arch x64 -ext $wixUiExtArg $wxsPath -o $msiPath
    } else {
        & $wixExeResolved build -arch x64 -ext $wixUiExtArg $wxsPath -o $msiPath
    }
    $wixExit = $LASTEXITCODE
} finally {
    Pop-Location
}
if ($wixExit -ne 0) {
    exit $wixExit
}

if ($shouldSign) {
    $signArgs = @{ FilePath = $msiPath }
    if (-not [string]::IsNullOrWhiteSpace($SignPfx)) { $signArgs.PfxPath = $SignPfx }
    if (-not [string]::IsNullOrWhiteSpace($SignPassword)) { $signArgs.PfxPassword = $SignPassword }
    if (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) { $signArgs.CertThumbprint = $SignThumbprint }
    if ($SelfSignedDev) { $signArgs.SelfSignedDev = $true }
    & $signScript @signArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$msiItem = Get-Item $msiPath
Write-Output ("MSI_PATH=" + $msiItem.FullName)
Write-Output ("MSI_BYTES=" + $msiItem.Length + " MB=" + [math]::Round($msiItem.Length / 1MB, 2))
