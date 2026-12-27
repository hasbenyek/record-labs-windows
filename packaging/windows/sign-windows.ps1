param(
    [Parameter(Mandatory = $true)]
    [string]$FilePath,
    [string]$PfxPath = $env:WINDOWS_SIGN_PFX,
    [string]$PfxPassword = $env:WINDOWS_SIGN_PASSWORD,
    [string]$CertThumbprint = $env:WINDOWS_SIGN_THUMBPRINT,
    [string]$TimestampUrl = "http://timestamp.digicert.com",
    [switch]$SelfSignedDev
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $FilePath)) {
    Write-Error "Target file not found: $FilePath"
    exit 1
}

$resolvedTarget = (Resolve-Path $FilePath).Path

function Find-SignTool {
    $cmd = Get-Command "signtool.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $kitRoot = "C:\Program Files (x86)\Windows Kits\10\bin"
    if (Test-Path $kitRoot) {
        $candidates = Get-ChildItem -Path $kitRoot -Filter "signtool.exe" -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match "\\x64\\signtool\.exe$" } |
            Sort-Object FullName -Descending
        if ($candidates) {
            return $candidates[0].FullName
        }
    }
    return $null
}

$signTool = Find-SignTool
if (-not $signTool) {
    Write-Error "signtool.exe not found. Install Windows 10/11 SDK ('Windows SDK Signing Tools for Desktop Apps') or add signtool.exe to PATH."
    exit 1
}

if (-not [string]::IsNullOrWhiteSpace($PfxPath)) {
    if (-not (Test-Path $PfxPath)) {
        Write-Error "PFX certificate file not found: $PfxPath"
        exit 1
    }
    $args = @("sign", "/fd", "SHA256", "/f", (Resolve-Path $PfxPath).Path)
    if (-not [string]::IsNullOrWhiteSpace($PfxPassword)) {
        $args += @("/p", $PfxPassword)
    }
    $args += @("/tr", $TimestampUrl, "/td", "SHA256", "/d", "Record Labs", $resolvedTarget)
    & $signTool @args
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & $signTool verify /pa /v $resolvedTarget
    exit $LASTEXITCODE
}

if (-not [string]::IsNullOrWhiteSpace($CertThumbprint)) {
    $args = @("sign", "/fd", "SHA256", "/sha1", $CertThumbprint, "/tr", $TimestampUrl, "/td", "SHA256", "/d", "Record Labs", $resolvedTarget)
    & $signTool @args
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & $signTool verify /pa /v $resolvedTarget
    exit $LASTEXITCODE
}

if ($SelfSignedDev) {
    $rustRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
    $distDir = Join-Path $rustRoot "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    $cerOut = Join-Path $distDir "RecordLabs-dev.cer"

    $existing = Get-ChildItem -Path "Cert:\CurrentUser\My" |
        Where-Object { $_.Subject -eq "CN=Record Labs" -and $_.EnhancedKeyUsageList.FriendlyName -contains "Code Signing" } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1

    if (-not $existing) {
        $existing = New-SelfSignedCertificate `
            -Type CodeSigningCert `
            -Subject "CN=Record Labs" `
            -FriendlyName "Record Labs Dev Code Signing" `
            -CertStoreLocation "Cert:\CurrentUser\My"
    }

    Export-Certificate -Cert $existing -FilePath $cerOut -Force | Out-Null

    # Attempt timestamped signature first; fall back cleanly if offline.
    & $signTool sign /fd SHA256 /sha1 $existing.Thumbprint /tr $TimestampUrl /td SHA256 /d "Record Labs" $resolvedTarget
    if ($LASTEXITCODE -ne 0) {
        Write-Warning "Timestamp server unavailable; signing without RFC 3161 timestamp."
        & $signTool sign /fd SHA256 /sha1 $existing.Thumbprint /d "Record Labs" $resolvedTarget
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    & $signTool verify /pa /v $resolvedTarget 2>$null
    if ($LASTEXITCODE -ne 0) {
        & $signTool verify /kp /v $resolvedTarget
    }

    Write-Output "SELF_SIGNED_CER=$cerOut"
    Write-Warning "Self-signed dev certificate applied. Windows SmartScreen warnings only clear on PCs where RecordLabs-dev.cer is explicitly installed into Trusted Root Certification Authorities & Trusted Publishers. Public distribution requires a CA-backed Authenticode cert (Azure Trusted Signing, SignPath OSS, DigiCert, or Sectigo)."
    exit 0
}

Write-Error "No signing credentials provided. Pass -PfxPath, -CertThumbprint, -SelfSignedDev, or set WINDOWS_SIGN_PFX / WINDOWS_SIGN_THUMBPRINT."
exit 1
