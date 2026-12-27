#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
VERSION="3.0.0"
HOST_ARCH="$(uname -m)"
RUST_TARGET="${RUST_TARGET:-}"
if [ -n "$RUST_TARGET" ]; then
  case "$RUST_TARGET" in
    aarch64-*) ARCH="arm64" ;;
    x86_64-*)  ARCH="x86_64" ;;
    *)         ARCH="$HOST_ARCH" ;;
  esac
  BIN_SRC="$RUST_ROOT/target/$RUST_TARGET/release/record-labs"
  cd "$RUST_ROOT"
  cargo build --release --target "$RUST_TARGET" -p desktop --bin record-labs
else
  ARCH="$HOST_ARCH"
  BIN_SRC="$RUST_ROOT/target/release/record-labs"
  cd "$RUST_ROOT"
  cargo build --release -p desktop --bin record-labs
fi

DIST_DIR="$RUST_ROOT/dist"
APP_BUNDLE="$DIST_DIR/Record Labs.app"
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"

cp "$BIN_SRC" "$APP_BUNDLE/Contents/MacOS/record-labs"
chmod +x "$APP_BUNDLE/Contents/MacOS/record-labs"

# Bundle ffmpeg next to the executable so Video Mode and Animated Artwork work
# out-of-the-box without requiring Homebrew ffmpeg.
RESOLVED_FFMPEG="${FFMPEG_BIN:-}"
if [ -z "$RESOLVED_FFMPEG" ] && command -v ffmpeg >/dev/null 2>&1; then
  RESOLVED_FFMPEG="$(command -v ffmpeg)"
fi
if [ -n "$RESOLVED_FFMPEG" ] && [ -f "$RESOLVED_FFMPEG" ]; then
  echo "Bundling ffmpeg from $RESOLVED_FFMPEG"
  cp "$RESOLVED_FFMPEG" "$APP_BUNDLE/Contents/MacOS/ffmpeg"
  chmod +x "$APP_BUNDLE/Contents/MacOS/ffmpeg"
  if [ "$HOST_ARCH" = "$ARCH" ]; then
    "$APP_BUNDLE/Contents/MacOS/ffmpeg" -version | head -n 1
  else
    file "$APP_BUNDLE/Contents/MacOS/record-labs"
    file "$APP_BUNDLE/Contents/MacOS/ffmpeg"
  fi
elif [ "${REQUIRE_BUNDLED_FFMPEG:-0}" = "1" ]; then
  echo "ERROR: REQUIRE_BUNDLED_FFMPEG=1 but no ffmpeg binary was found (FFMPEG_BIN=${FFMPEG_BIN:-<empty>})" >&2
  exit 1
fi

ICON_SRC="$RUST_ROOT/assets/icons/icon_1024x1024.png"
ICONSET_DIR="$DIST_DIR/RecordLabs.iconset"
rm -rf "$ICONSET_DIR"
mkdir -p "$ICONSET_DIR"

if command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$ICON_SRC" --out "$ICONSET_DIR/icon_${sz}x${sz}.png" >/dev/null
    dbl=$((sz * 2))
    sips -z "$dbl" "$dbl" "$ICON_SRC" --out "$ICONSET_DIR/icon_${sz}x${sz}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET_DIR" -o "$APP_BUNDLE/Contents/Resources/AppIcon.icns"
fi

cat > "$APP_BUNDLE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>Record Labs</string>
  <key>CFBundleDisplayName</key>
  <string>Record Labs</string>
  <key>CFBundleIdentifier</key>
  <string>com.recordlabs.desktop</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleExecutable</key>
  <string>record-labs</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleGetInfoString</key>
  <string>Record Labs for macOS $VERSION</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.music</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSLocalNetworkUsageDescription</key>
  <string>Record Labs uses your local Wi-Fi to discover Record Labs Connect, Google Cast, DLNA, and AirPlay devices so you can play music on them.</string>
  <key>NSBonjourServices</key>
  <array>
    <string>_recordlabs._tcp</string>
    <string>_googlecast._tcp</string>
    <string>_airplay._tcp</string>
    <string>_raop._tcp</string>
  </array>
</dict>
</plist>
EOF

if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP_BUNDLE" || true
fi

if command -v hdiutil >/dev/null 2>&1; then
  DMG_VOLNAME="Record Labs"
  DMG_STAGE="$DIST_DIR/dmg-stage"
  DMG_RW="$DIST_DIR/RecordLabs-$VERSION-macos-$ARCH-rw.dmg"
  DMG_OUT="$DIST_DIR/RecordLabs-$VERSION-macos-$ARCH.dmg"

  rm -rf "$DMG_STAGE" "$DMG_RW" "$DMG_OUT"
  mkdir -p "$DMG_STAGE/.background"

  ditto "$APP_BUNDLE" "$DMG_STAGE/Record Labs.app"
  ln -s /Applications "$DMG_STAGE/Applications"

  if [ -f "$APP_BUNDLE/Contents/Resources/AppIcon.icns" ]; then
    cp "$APP_BUNDLE/Contents/Resources/AppIcon.icns" "$DMG_STAGE/.VolumeIcon.icns"
  fi

  # Generate a sleek 640x400 dark drag-and-drop installer background image.
  if command -v swift >/dev/null 2>&1; then
    swift - "$DMG_STAGE/.background/background.png" <<'SWIFT' || true
import AppKit
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

guard CommandLine.arguments.count == 2 else { exit(0) }
let outURL = URL(fileURLWithPath: CommandLine.arguments[1])
let w = 640
let h = 400
let cs = CGColorSpaceCreateDeviceRGB()
guard let ctx = CGContext(
    data: nil,
    width: w,
    height: h,
    bitsPerComponent: 8,
    bytesPerRow: w * 4,
    space: cs,
    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
) else { exit(0) }

// Subtle dark vertical gradient
let gradColors = [
    CGColor(red: 0.06, green: 0.06, blue: 0.085, alpha: 1.0),
    CGColor(red: 0.095, green: 0.095, blue: 0.13, alpha: 1.0),
] as CFArray
if let grad = CGGradient(colorsSpace: cs, colors: gradColors, locations: [0.0, 1.0]) {
    ctx.drawLinearGradient(grad, start: CGPoint(x: 0, y: 0), end: CGPoint(x: 0, y: CGFloat(h)), options: [])
}

// Soft blue radial glow near center arrow
let glowColors = [
    CGColor(red: 0.29, green: 0.56, blue: 0.99, alpha: 0.20),
    CGColor(red: 0.29, green: 0.56, blue: 0.99, alpha: 0.0),
] as CFArray
if let glow = CGGradient(colorsSpace: cs, colors: glowColors, locations: [0.0, 1.0]) {
    let c = CGPoint(x: CGFloat(w) / 2.0, y: 200.0)
    ctx.drawRadialGradient(glow, startCenter: c, startRadius: 0, endCenter: c, endRadius: 190, options: [])
}

// Center right-pointing arrow between Record Labs.app (x=170) and Applications (x=470)
ctx.setStrokeColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.55))
ctx.setLineWidth(4.0)
ctx.setLineCap(.round)
ctx.setLineJoin(.round)
ctx.move(to: CGPoint(x: 274, y: 200))
ctx.addLine(to: CGPoint(x: 364, y: 200))
ctx.move(to: CGPoint(x: 344, y: 220))
ctx.addLine(to: CGPoint(x: 366, y: 200))
ctx.addLine(to: CGPoint(x: 344, y: 180))
ctx.strokePath()

let nsCtx = NSGraphicsContext(cgContext: ctx, flipped: false)
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = nsCtx

let titleAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 24, weight: .semibold),
    .foregroundColor: NSColor(white: 1.0, alpha: 0.95),
]
let title = "Record Labs" as NSString
let titleSize = title.size(withAttributes: titleAttrs)
title.draw(at: NSPoint(x: (CGFloat(w) - titleSize.width) / 2.0, y: 336), withAttributes: titleAttrs)

let subAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 13.5, weight: .regular),
    .foregroundColor: NSColor(white: 1.0, alpha: 0.65),
]
let sub = "Drag Record Labs to Applications to install" as NSString
let subSize = sub.size(withAttributes: subAttrs)
sub.draw(at: NSPoint(x: (CGFloat(w) - subSize.width) / 2.0, y: 46), withAttributes: subAttrs)

NSGraphicsContext.restoreGraphicsState()

guard let img = ctx.makeImage(),
      let dest = CGImageDestinationCreateWithURL(outURL as CFURL, UTType.png.identifier as CFString, 1, nil) else {
    exit(0)
}
CGImageDestinationAddImage(dest, img, nil)
CGImageDestinationFinalize(dest)
SWIFT
  fi

  hdiutil create -volname "$DMG_VOLNAME" -srcfolder "$DMG_STAGE" -ov -format UDRW -fs HFS+ "$DMG_RW" || {
    sleep 3
    hdiutil create -volname "$DMG_VOLNAME" -srcfolder "$DMG_STAGE" -ov -format UDRW -fs HFS+ "$DMG_RW" || {
      sleep 5
      hdiutil create -volname "$DMG_VOLNAME" -srcfolder "$DMG_STAGE" -ov -format UDRW -fs HFS+ "$DMG_RW"
    }
  }

  MOUNT_DIR="$(mktemp -d /tmp/rl-dmg-mount.XXXXXX)"
  DEV_ENTRY=""
  cleanup_dmg() {
    if [ -n "$DEV_ENTRY" ]; then
      hdiutil detach "$DEV_ENTRY" -quiet 2>/dev/null || hdiutil detach "$DEV_ENTRY" -force -quiet 2>/dev/null || true
    fi
    rmdir "$MOUNT_DIR" 2>/dev/null || true
  }
  trap cleanup_dmg EXIT

  ATTACH_OUT=""
  for attempt in 1 2 3; do
    if ATTACH_OUT="$(hdiutil attach -readwrite -noverify -noautoopen -mountpoint "$MOUNT_DIR" "$DMG_RW")"; then
      break
    fi
    sleep 2
  done
  DEV_ENTRY="$(echo "$ATTACH_OUT" | awk '/^\/dev\// {print $1; exit}')"

  if [ -f "$MOUNT_DIR/.VolumeIcon.icns" ] && command -v SetFile >/dev/null 2>&1; then
    SetFile -a C "$MOUNT_DIR" || true
  fi

  if command -v osascript >/dev/null 2>&1; then
    sleep 1
    osascript <<OSA || true
tell application "Finder"
  tell disk "$DMG_VOLNAME"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {240, 180, 880, 580}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 128
    set text size of viewOptions to 13
    if exists file ".background:background.png" then
      set background picture of viewOptions to file ".background:background.png"
    end if
    set position of item "Record Labs.app" of container window to {170, 200}
    set position of item "Applications" of container window to {470, 200}
    update without registering applications
    delay 1
    close
  end tell
end tell
OSA
  fi

  sync
  sleep 1
  if [ -n "$DEV_ENTRY" ]; then
    hdiutil detach "$DEV_ENTRY" -quiet || hdiutil detach "$DEV_ENTRY" -force -quiet
    DEV_ENTRY=""
  fi
  trap - EXIT
  rmdir "$MOUNT_DIR" 2>/dev/null || true

  hdiutil convert "$DMG_RW" -format UDZO -imagekey zlib-level=9 -ov -o "$DMG_OUT"
  rm -rf "$DMG_RW" "$DMG_STAGE"
  ls -lh "$DMG_OUT"
fi

echo "macOS bundle created at $APP_BUNDLE"
