param(
    [switch]$Rebuild,
    [string]$Version = "0.2.5-rust",
    [string]$SignPfx = $env:WINDOWS_SIGN_PFX,
    [string]$SignPassword = $env:WINDOWS_SIGN_PASSWORD,
    [string]$SignThumbprint = $env:WINDOWS_SIGN_THUMBPRINT,
    [switch]$SelfSignedDev
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$rustRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$exePath = Join-Path $rustRoot "target\release\record-labs.exe"
$icoPath = Join-Path $rustRoot "assets\icons\record-labs-icon.ico"
$signScript = Join-Path $PSScriptRoot "sign-windows.ps1"
$distDir = Join-Path $rustRoot "dist"
$stageDir = Join-Path $distDir "RecordLabs-portable-stage"
$zipPath = Join-Path $distDir "RecordLabs-$Version-windows-x64-portable.zip"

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

if (Test-Path $stageDir) {
    Remove-Item -Recurse -Force $stageDir
}
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
New-Item -ItemType Directory -Force -Path $distDir | Out-Null

$stagedExe = Join-Path $stageDir "record-labs.exe"
Copy-Item -Path $exePath -Destination $stagedExe -Force

if ((-not [string]::IsNullOrWhiteSpace($SignPfx)) -or (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) -or $SelfSignedDev) {
    $signArgs = @{ FilePath = $stagedExe }
    if (-not [string]::IsNullOrWhiteSpace($SignPfx)) { $signArgs.PfxPath = $SignPfx }
    if (-not [string]::IsNullOrWhiteSpace($SignPassword)) { $signArgs.PfxPassword = $SignPassword }
    if (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) { $signArgs.CertThumbprint = $SignThumbprint }
    if ($SelfSignedDev) { $signArgs.SelfSignedDev = $true }
    & $signScript @signArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

if (Test-Path $icoPath) {
    Copy-Item -Path $icoPath -Destination (Join-Path $stageDir "record-labs-icon.ico") -Force
}

$readme = @"
Record Labs $Version (Portable Windows x64)
==============================================
Pure Rust desktop client (Iced 0.14 + wgpu + symphonia + WinRT SMTC).

Quick Start:
- Double-click record-labs.exe, or run from PowerShell:
  .\record-labs.exe
- Run automated headless check:
  .\record-labs.exe --self-test
"@
Set-Content -Path (Join-Path $stageDir "README.txt") -Value $readme -Encoding UTF8

if (Test-Path $zipPath) {
    Remove-Item -Force $zipPath
}
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipPath -CompressionLevel Optimal
Remove-Item -Recurse -Force $stageDir

$zipItem = Get-Item $zipPath
Write-Output ("PORTABLE_ZIP=" + $zipItem.FullName)
Write-Output ("PORTABLE_ZIP_BYTES=" + $zipItem.Length + " MB=" + [math]::Round($zipItem.Length / 1MB, 2))
