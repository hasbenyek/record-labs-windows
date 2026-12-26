#!/usr/bin/env bash
# Builds RecordLabs-0.2.5-rust-ios-arm64-unsigned.ipa (unsigned, for Sideloadly / AltStore) on macOS.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
VERSION="0.2.5-rust"
DIST_DIR="$RUST_ROOT/dist"
OUT_DIR="$DIST_DIR/ios-build"
ICON_SRC="$RUST_ROOT/assets/icons/icon_1024x1024.png"

cd "$RUST_ROOT"
cargo build --release --target aarch64-apple-ios -p record_labs_ios --lib

LIB_PATH="$RUST_ROOT/target/aarch64-apple-ios/release/librecord_labs_ios.a"
test -f "$LIB_PATH" || { echo "Missing staticlib: $LIB_PATH" >&2; exit 1; }
ls -lh "$LIB_PATH"

# Generate AppIcon.appiconset from the bundled 1024x1024 PNG
APPICON_DIR="$SCRIPT_DIR/Assets.xcassets/AppIcon.appiconset"
rm -rf "$SCRIPT_DIR/Assets.xcassets"
mkdir -p "$APPICON_DIR"
cat > "$SCRIPT_DIR/Assets.xcassets/Contents.json" <<'EOF'
{
  "info": { "version": 1, "author": "xcode" }
}
EOF
# Build a full-bleed 1024x1024 opaque RGB AppIcon (cropping macOS squircle transparent margin
# so iOS Dark Mode never renders a black border around the icon).
swift - "$ICON_SRC" "$APPICON_DIR/AppIcon-1024.png" <<'SWIFT'
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let args = CommandLine.arguments
guard args.count == 3 else {
    fputs("Usage: swift icon.swift <src> <dst>\n", stderr)
    exit(1)
}
let srcURL = URL(fileURLWithPath: args[1])
let dstURL = URL(fileURLWithPath: args[2])

guard let src = CGImageSourceCreateWithURL(srcURL as CFURL, nil),
      let img = CGImageSourceCreateImageAtIndex(src, 0, nil) else {
    fputs("Failed to load source icon\n", stderr)
    exit(1)
}

let w = img.width
let h = img.height
// Inset 74/1024 per side to remove the 64px transparent macOS squircle margin + corner bevels.
let insetX = Int((Double(w) * 74.0 / 1024.0).rounded())
let insetY = Int((Double(h) * 74.0 / 1024.0).rounded())
let cropRect = CGRect(
    x: insetX,
    y: insetY,
    width: max(1, w - insetX * 2),
    height: max(1, h - insetY * 2)
)
guard let cropped = img.cropping(to: cropRect) else {
    fputs("Failed to crop transparent padding\n", stderr)
    exit(1)
}

let outSize = 1024
let cs = CGColorSpaceCreateDeviceRGB()
guard let ctx = CGContext(
    data: nil,
    width: outSize,
    height: outSize,
    bitsPerComponent: 8,
    bytesPerRow: outSize * 4,
    space: cs,
    bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
) else {
    fputs("Failed to allocate CGContext\n", stderr)
    exit(1)
}
ctx.setFillColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0)
ctx.fill(CGRect(x: 0, y: 0, width: outSize, height: outSize))
ctx.interpolationQuality = .high
ctx.draw(cropped, in: CGRect(x: 0, y: 0, width: outSize, height: outSize))

guard let outImg = ctx.makeImage(),
      let dest = CGImageDestinationCreateWithURL(
          dstURL as CFURL,
          UTType.png.identifier as CFString,
          1,
          nil
      ) else {
    fputs("Failed to create PNG destination\n", stderr)
    exit(1)
}
CGImageDestinationAddImage(dest, outImg, nil)
if !CGImageDestinationFinalize(dest) {
    fputs("Failed to write opaque AppIcon PNG\n", stderr)
    exit(1)
}
SWIFT
sips -g pixelWidth -g pixelHeight -g hasAlpha "$APPICON_DIR/AppIcon-1024.png"
sips -g hasAlpha "$APPICON_DIR/AppIcon-1024.png" | grep -qi "hasAlpha: no" || {
  echo "ERROR: AppIcon-1024.png still has an alpha channel" >&2
  exit 1
}
cat > "$APPICON_DIR/Contents.json" <<'EOF'
{
  "images": [
    {
      "filename": "AppIcon-1024.png",
      "idiom": "universal",
      "platform": "ios",
      "size": "1024x1024"
    }
  ],
  "info": { "version": 1, "author": "xcode" }
}
EOF

command -v xcodegen >/dev/null || { echo "xcodegen is missing (brew install xcodegen)" >&2; exit 1; }
cd "$SCRIPT_DIR"
rm -rf RecordLabs.xcodeproj "$OUT_DIR"
mkdir -p "$OUT_DIR"
xcodegen generate

xcodebuild \
  -project RecordLabs.xcodeproj \
  -scheme RecordLabs \
  -configuration Release \
  -sdk iphoneos \
  -destination 'generic/platform=iOS' \
  -derivedDataPath "$OUT_DIR/DerivedData" \
  CODE_SIGNING_ALLOWED=NO \
  CODE_SIGNING_REQUIRED=NO \
  CODE_SIGN_IDENTITY="" \
  build

APP="$OUT_DIR/DerivedData/Build/Products/Release-iphoneos/RecordLabs.app"
test -d "$APP" || { echo "No iOS .app bundle was built at $APP" >&2; exit 1; }

# iOS rejects top-level Resources/Contents directories inside an app bundle.
if ls "$APP" | grep -qix -e resources -e contents; then
  echo "ERROR: Forbidden top-level Resources/Contents directory in $APP" >&2
  exit 1
fi
BUNDLE_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Info.plist")"
test -n "$BUNDLE_ID" || { echo "ERROR: Missing CFBundleIdentifier in $APP/Info.plist" >&2; exit 1; }
echo "iOS Bundle ID: $BUNDLE_ID"

rm -rf "$OUT_DIR/Payload"
mkdir -p "$OUT_DIR/Payload" "$DIST_DIR"
cp -R "$APP" "$OUT_DIR/Payload/"
IPA="$DIST_DIR/RecordLabs-$VERSION-ios-arm64-unsigned.ipa"
rm -f "$IPA"
(cd "$OUT_DIR" && zip -qry "$IPA" Payload)
rm -rf "$OUT_DIR/Payload"
ls -lh "$IPA"
echo "Built unsigned iOS IPA at $IPA"
