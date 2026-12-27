param(
    [switch]$SkipDebug,
    [switch]$SkipRelease,
    [switch]$IncludeX86_64,
    [ValidateSet("arm64", "x86_64", "both", "universal")]
    [string]$Abi = "arm64"
)

$ErrorActionPreference = "Stop"

if ($IncludeX86_64) {
    $Abi = "universal"
}

$RustRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$AndroidProj = Join-Path $RustRoot "android"
$DistDir = Join-Path $RustRoot "dist\android"

$JavaCandidate = "C:\Users\Hasbiyek\Downloads\openlogic-openjdk-25.0.2+10-windows-x64\openlogic-openjdk-25.0.2+10-windows-x64"
if (-not $env:JAVA_HOME -and (Test-Path $JavaCandidate)) {
    $env:JAVA_HOME = $JavaCandidate
}
if (-not $env:ANDROID_HOME) {
    $SdkCandidate = Join-Path $env:LOCALAPPDATA "Android\Sdk"
    if (Test-Path $SdkCandidate) { $env:ANDROID_HOME = $SdkCandidate }
}
if (-not $env:ANDROID_HOME) {
    throw "ANDROID_HOME not found. Install Android SDK first."
}

$NdkDir = Get-ChildItem (Join-Path $env:ANDROID_HOME "ndk") -Directory | Sort-Object Name -Descending | Select-Object -First 1
if (-not $NdkDir) {
    throw "Android NDK not found under $($env:ANDROID_HOME)\ndk"
}
$env:ANDROID_NDK_HOME = $NdkDir.FullName
$LlvmBin = Join-Path $NdkDir.FullName "toolchains\llvm\prebuilt\windows-x86_64\bin"
$LlvmStrip = Join-Path $LlvmBin "llvm-strip.exe"

$env:CC_aarch64_linux_android = Join-Path $LlvmBin "aarch64-linux-android26-clang.cmd"
$env:CXX_aarch64_linux_android = Join-Path $LlvmBin "aarch64-linux-android26-clang++.cmd"
$env:AR_aarch64_linux_android = Join-Path $LlvmBin "llvm-ar.exe"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = Join-Path $LlvmBin "aarch64-linux-android26-clang.cmd"

$env:CC_x86_64_linux_android = Join-Path $LlvmBin "x86_64-linux-android26-clang.cmd"
$env:CXX_x86_64_linux_android = Join-Path $LlvmBin "x86_64-linux-android26-clang++.cmd"
$env:AR_x86_64_linux_android = Join-Path $LlvmBin "llvm-ar.exe"
$env:CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER = Join-Path $LlvmBin "x86_64-linux-android26-clang.cmd"

$Arm64Spec = @{ Triple = "aarch64-linux-android"; Abi = "arm64-v8a" }
$X86_64Spec = @{ Triple = "x86_64-linux-android"; Abi = "x86_64" }

$GradleTasks = @()
if (-not $SkipDebug) { $GradleTasks += "assembleDebug" }
if (-not $SkipRelease) { $GradleTasks += "assembleRelease" }
if ($GradleTasks.Count -eq 0) { $GradleTasks = @("assembleDebug", "assembleRelease") }

function Invoke-AbiPackage {
    param(
        [string]$Tag,
        [array]$Targets
    )

    $JniRoot = Join-Path $AndroidProj "app\src\main\jniLibs"
    if (Test-Path $JniRoot) {
        Get-ChildItem $JniRoot -Directory | Remove-Item -Recurse -Force
    }

    Push-Location $RustRoot
    try {
        foreach ($t in $Targets) {
            Write-Host "Building release .so for $($t.Triple)..."
            cargo build --release --target $t.Triple -p record_labs_android
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

            $SrcSo = Join-Path $RustRoot "target\$($t.Triple)\release\librecord_labs_android.so"
            $JniDir = Join-Path $JniRoot $t.Abi
            New-Item -ItemType Directory -Force -Path $JniDir | Out-Null
            $DstSo = Join-Path $JniDir "librecord_labs_android.so"
            Copy-Item $SrcSo $DstSo -Force
            if (Test-Path $LlvmStrip) {
                & $LlvmStrip --strip-unneeded $DstSo
            }
            $SoMb = [math]::Round((Get-Item $DstSo).Length / 1MB, 2)
            Write-Host "Stripped $($t.Abi) .so: $SoMb MB"
        }
    }
    finally {
        Pop-Location
    }

    Push-Location $AndroidProj
    try {
        Write-Host "Running Gradle ($Tag): $($GradleTasks -join ' ')..."
        & .\gradlew.bat @GradleTasks
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    finally {
        Pop-Location
    }

    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $DebugApk = Join-Path $AndroidProj "app\build\outputs\apk\debug\app-debug.apk"
    $ReleaseApk = Join-Path $AndroidProj "app\build\outputs\apk\release\app-release.apk"
    if (Test-Path $DebugApk) {
        Copy-Item $DebugApk (Join-Path $DistDir "record-labs-android-$Tag-debug.apk") -Force
        Copy-Item $DebugApk (Join-Path $DistDir "record-labs-android-debug.apk") -Force
    }
    if (Test-Path $ReleaseApk) {
        if ($Tag -eq "universal") {
            Copy-Item $ReleaseApk (Join-Path $DistDir "record-labs-android-release.apk") -Force
        } else {
            Copy-Item $ReleaseApk (Join-Path $DistDir "record-labs-android-$Tag-release.apk") -Force
            if ($Tag -eq "arm64") {
                Copy-Item $ReleaseApk (Join-Path $DistDir "record-labs-android-release.apk") -Force
            }
        }
    }
}

switch ($Abi) {
    "arm64" {
        Invoke-AbiPackage -Tag "arm64" -Targets @($Arm64Spec)
    }
    "x86_64" {
        Invoke-AbiPackage -Tag "x86_64" -Targets @($X86_64Spec)
    }
    "both" {
        Invoke-AbiPackage -Tag "arm64" -Targets @($Arm64Spec)
        Invoke-AbiPackage -Tag "x86_64" -Targets @($X86_64Spec)
    }
    "universal" {
        Invoke-AbiPackage -Tag "universal" -Targets @($Arm64Spec, $X86_64Spec)
    }
}

Write-Host "Android APKs ready in $DistDir"
Get-ChildItem $DistDir -File | Select-Object Name, @{N='MB';E={[math]::Round($_.Length / 1MB, 2)}}, Length | Format-Table -AutoSize
