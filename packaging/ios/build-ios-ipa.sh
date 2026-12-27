#!/usr/bin/env bash
# Builds RecordLabs-3.0.0-ios-arm64-unsigned.ipa (unsigned, for Sideloadly / AltStore) on macOS.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
VERSION="3.0.0"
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
# and painting any corner-bevel / semi-transparent fringe pixels solid #F9F4F4 so neither Home Screen
# nor App Switcher / Recent Apps ever renders black borders around the icon).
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
// Inset 76/1024 per side to remove the macOS squircle transparent margin + dark outer bevel.
let insetX = Int((Double(w) * 76.0 / 1024.0).rounded())
let insetY = Int((Double(h) * 76.0 / 1024.0).rounded())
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
let bgR: UInt8 = 0xF9
let bgG: UInt8 = 0xF4
let bgB: UInt8 = 0xF4

// First render cropped image into an RGBA buffer so we can replace semi-transparent / corner-fringe pixels cleanly.
let bytesPerRow = outSize * 4
var pixels = [UInt8](repeating: 0, count: outSize * bytesPerRow)
guard let rgbaCtx = CGContext(
    data: &pixels,
    width: outSize,
    height: outSize,
    bitsPerComponent: 8,
    bytesPerRow: bytesPerRow,
    space: cs,
    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
) else {
    fputs("Failed to allocate RGBA CGContext\n", stderr)
    exit(1)
}
rgbaCtx.interpolationQuality = .high
rgbaCtx.draw(cropped, in: CGRect(x: 0, y: 0, width: outSize, height: outSize))

// Composite any pixel with alpha < 250 onto solid #F9F4F4, and flood/clean corner bevel fringe.
for y in 0..<outSize {
    for x in 0..<outSize {
        let i = y * bytesPerRow + x * 4
        let a = pixels[i + 3]
        let inCorner = (x < 120 || x >= outSize - 120) && (y < 120 || y >= outSize - 120)
        if a < 250 {
            if inCorner && a < 200 {
                pixels[i] = bgR
                pixels[i + 1] = bgG
                pixels[i + 2] = bgB
                pixels[i + 3] = 255
            } else {
                let af = Double(a) / 255.0
                let inv = 1.0 - af
                // Source is premultipliedLast
                let r = min(255.0, Double(pixels[i]) + Double(bgR) * inv)
                let g = min(255.0, Double(pixels[i + 1]) + Double(bgG) * inv)
                let b = min(255.0, Double(pixels[i + 2]) + Double(bgB) * inv)
                pixels[i] = UInt8(r.rounded())
                pixels[i + 1] = UInt8(g.rounded())
                pixels[i + 2] = UInt8(b.rounded())
                pixels[i + 3] = 255
            }
        } else if inCorner {
            // Paint dark anti-aliased bevel pixels in the very corners to solid #F9F4F4.
            let distCornerX = min(x, outSize - 1 - x)
            let distCornerY = min(y, outSize - 1 - y)
            let r = Int(pixels[i])
            let g = Int(pixels[i + 1])
            let b = Int(pixels[i + 2])
            let luma = (r * 299 + g * 587 + b * 114) / 1000
            if distCornerX + distCornerY < 130 && luma < 170 {
                pixels[i] = bgR
                pixels[i + 1] = bgG
                pixels[i + 2] = bgB
                pixels[i + 3] = 255
            }
        }
    }
}

// Verify all 4 corners are bright and opaque.
let cornerCoords = [(2, 2), (outSize - 3, 2), (2, outSize - 3), (outSize - 3, outSize - 3)]
for (cx, cy) in cornerCoords {
    let i = cy * bytesPerRow + cx * 4
    let r = Int(pixels[i]), g = Int(pixels[i + 1]), b = Int(pixels[i + 2]), a = Int(pixels[i + 3])
    if a != 255 || r < 220 || g < 220 || b < 220 {
        fputs("Corner (\(cx),\(cy)) failed check: RGBA=(\(r),\(g),\(b),\(a))\n", stderr)
        exit(1)
    }
}

// Write out opaque RGB (noneSkipLast) PNG.
guard let outCtx = CGContext(
    data: &pixels,
    width: outSize,
    height: outSize,
    bitsPerComponent: 8,
    bytesPerRow: bytesPerRow,
    space: cs,
    bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
),
      let outImg = outCtx.makeImage(),
      let dest = CGImageDestinationCreateWithURL(
          dstURL as CFURL,
          UTType.png.identifier as CFString,
          1,
          nil
      ) else {
    fputs("Failed to create opaque PNG destination\n", stderr)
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
# Generate every explicit iOS AppIcon slot so both Home Screen and App Switcher use exact full-bleed assets.
for sz in 40 58 60 80 87 120 152 167 180; do
  sips -z "$sz" "$sz" "$APPICON_DIR/AppIcon-1024.png" --out "$APPICON_DIR/AppIcon-${sz}.png" >/dev/null
done
cat > "$APPICON_DIR/Contents.json" <<'EOF'
{
  "images": [
    { "size": "20x20", "idiom": "iphone", "filename": "AppIcon-40.png", "scale": "2x" },
    { "size": "20x20", "idiom": "iphone", "filename": "AppIcon-60.png", "scale": "3x" },
    { "size": "29x29", "idiom": "iphone", "filename": "AppIcon-58.png", "scale": "2x" },
    { "size": "29x29", "idiom": "iphone", "filename": "AppIcon-87.png", "scale": "3x" },
    { "size": "40x40", "idiom": "iphone", "filename": "AppIcon-80.png", "scale": "2x" },
    { "size": "40x40", "idiom": "iphone", "filename": "AppIcon-120.png", "scale": "3x" },
    { "size": "60x60", "idiom": "iphone", "filename": "AppIcon-120.png", "scale": "2x" },
    { "size": "60x60", "idiom": "iphone", "filename": "AppIcon-180.png", "scale": "3x" },
    { "size": "20x20", "idiom": "ipad", "filename": "AppIcon-40.png", "scale": "2x" },
    { "size": "29x29", "idiom": "ipad", "filename": "AppIcon-58.png", "scale": "2x" },
    { "size": "40x40", "idiom": "ipad", "filename": "AppIcon-80.png", "scale": "2x" },
    { "size": "76x76", "idiom": "ipad", "filename": "AppIcon-152.png", "scale": "2x" },
    { "size": "83.5x83.5", "idiom": "ipad", "filename": "AppIcon-167.png", "scale": "2x" },
    {
      "filename": "AppIcon-1024.png",
      "idiom": "ios-marketing",
      "size": "1024x1024",
      "scale": "1x"
    },
    {
      "appearances": [
        { "appearance": "luminosity", "value": "dark" }
      ],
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
