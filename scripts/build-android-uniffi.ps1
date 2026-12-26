# Builds Android JNI libraries and Kotlin UniFFI bindings into the Android / KMP module.
# Prerequisites: rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
#                cargo install cargo-ndk
$ErrorActionPreference = 'Stop'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$RustRoot = Join-Path $RepoRoot "rust"
$RustManifest = Join-Path $RustRoot "Cargo.toml"
$JniLibsOut = Join-Path $RepoRoot "androidApp\src\main\jniLibs"
$KotlinOut = Join-Path $RepoRoot "shared\src\androidMain\kotlin"

Push-Location $RustRoot
try {
    cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -o $JniLibsOut build --manifest-path $RustManifest --release -p rl-uniffi --lib
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $HostLib = Join-Path $RustRoot "target\release\rl_uniffi.dll"
    if (-not (Test-Path $HostLib)) {
        cargo build --manifest-path $RustManifest --release -p rl-uniffi --lib
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    cargo run --manifest-path $RustManifest -p rl-uniffi --bin uniffi-bindgen -- generate `
        --library $HostLib `
        --no-format `
        --language kotlin `
        --out-dir $KotlinOut
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "Android UniFFI native libraries & Kotlin bindings updated."
} finally {
    Pop-Location
}
