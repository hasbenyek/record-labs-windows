# Windows Code Signing & SmartScreen Guide

Windows Defender SmartScreen flags `.exe` and `.msi` installers as *"Windows protected your PC" / "Unknown publisher"* whenever:
1. The executable has no Authenticode digital signature from a publicly trusted Certificate Authority (CA), **or**
2. The certificate is new and has not built SmartScreen reputation yet (EV certificates & Azure Trusted Signing clear reputation immediately or fastest).

> **Important:** A self-signed certificate cannot bypass SmartScreen for other users; Windows only trusts it on machines where that `.cer` is manually imported into **Trusted Root Certification Authorities** and **Trusted Publishers**.

## 1. Recommended Public Signing Options

- **Azure Trusted Signing** (Microsoft's managed cloud code-signing service; recommended for Windows apps & GitHub Actions).
- **SignPath Foundation** (free Authenticode signing for qualifying open-source projects).
- **DigiCert / Sectigo / SSL.com** Authenticode EV or OV Code Signing certificate (exported `.pfx` or hardware token thumbprint).

## 2. Signing `record-labs.exe` & Portable Zip

```powershell
# Using a PFX file
.\packaging\windows\sign-windows.ps1 `
  -FilePath .\target\release\record-labs.exe `
  -PfxPath C:\certs\record-labs.pfx `
  -PfxPassword $env:WINDOWS_SIGN_PASSWORD

# Build a signed portable zip directly (or via WINDOWS_SIGN_PFX / WINDOWS_SIGN_THUMBPRINT env vars)
.\packaging\windows\build-portable-zip.ps1 `
  -Rebuild `
  -SignPfx C:\certs\record-labs.pfx `
  -SignPassword $env:WINDOWS_SIGN_PASSWORD
```

## 3. Signing the WiX `.msi` Installer (`record-labs.wxs`)

Always sign **both** `record-labs.exe` before building the MSI **and** the resulting `.msi`:

```powershell
.\packaging\windows\sign-windows.ps1 -FilePath .\target\release\record-labs.exe -PfxPath C:\certs\record-labs.pfx
wix build .\packaging\windows\record-labs.wxs -o .\dist\RecordLabs-0.2.0-rust-x64.msi
.\packaging\windows\sign-windows.ps1 -FilePath .\dist\RecordLabs-0.2.0-rust-x64.msi -PfxPath C:\certs\record-labs.pfx
```

## 4. Local Self-Signed Testing Only

For testing Authenticode signatures on your own PC only:

```powershell
.\packaging\windows\sign-windows.ps1 -FilePath .\target\release\record-labs.exe -SelfSignedDev
```

This creates/reuses a `CN=Record Labs` test cert in `Cert:\CurrentUser\My`, signs `record-labs.exe`, and exports `rust/dist/RecordLabs-dev.cer`. Default builds in `build-portable-zip.ps1` remain unsigned unless a signing flag or environment variable is passed.
