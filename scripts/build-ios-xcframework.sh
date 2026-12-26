#!/usr/bin/env bash
# Builds the iOS & iOS Simulator XCFramework and Swift UniFFI bindings for iosApp.
# Prerequisites on macOS: Xcode + rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_ROOT="$REPO_ROOT/rust"
MANIFEST="$RUST_ROOT/Cargo.toml"
SWIFT_OUT="$RUST_ROOT/bindings/swift"
BUILD_ROOT="$RUST_ROOT/target/uniffi-ios"
XCFRAMEWORK_OUT="$REPO_ROOT/iosApp/Shared/RecordLabsCore.xcframework"

cd "$RUST_ROOT"
cargo build --manifest-path "$MANIFEST" --release --target aarch64-apple-ios -p rl-uniffi --lib
cargo build --manifest-path "$MANIFEST" --release --target aarch64-apple-ios-sim -p rl-uniffi --lib
cargo build --manifest-path "$MANIFEST" --release --target x86_64-apple-ios -p rl-uniffi --lib

mkdir -p "$BUILD_ROOT/sim-universal" "$SWIFT_OUT"
lipo -create \
  "$RUST_ROOT/target/aarch64-apple-ios-sim/release/librl_uniffi.a" \
  "$RUST_ROOT/target/x86_64-apple-ios/release/librl_uniffi.a" \
  -output "$BUILD_ROOT/sim-universal/librl_uniffi.a"

cargo run --manifest-path "$MANIFEST" -p rl-uniffi --bin uniffi-bindgen -- generate \
  --library "$RUST_ROOT/target/aarch64-apple-ios/release/librl_uniffi.a" \
  --no-format \
  --language swift \
  --out-dir "$SWIFT_OUT"

mkdir -p "$BUILD_ROOT/headers"
cp "$SWIFT_OUT/RecordLabsCoreFFI.h" "$BUILD_ROOT/headers/"
cp "$SWIFT_OUT/RecordLabsCoreFFI.modulemap" "$BUILD_ROOT/headers/module.modulemap"

rm -rf "$XCFRAMEWORK_OUT"
xcodebuild -create-xcframework \
  -library "$REPO_ROOT/rust/target/aarch64-apple-ios/release/librl_uniffi.a" -headers "$BUILD_ROOT/headers" \
  -library "$BUILD_ROOT/sim-universal/librl_uniffi.a" -headers "$BUILD_ROOT/headers" \
  -output "$XCFRAMEWORK_OUT"

echo "Built XCFramework at $XCFRAMEWORK_OUT and Swift bindings at $SWIFT_OUT"
