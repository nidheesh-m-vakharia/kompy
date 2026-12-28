#!/usr/bin/env bash
# Builds Kompy.app (app + icon) and installs it to /Applications, and the
# `kompy` CLI to ~/.local/bin. Needs rsvg-convert (brew install librsvg).
#
#   scripts/install-macos.sh [--no-build]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
apps="${KOMPY_APPS_DIR:-/Applications}"
bin_dir="${KOMPY_BIN_DIR:-$HOME/.local/bin}"

if [[ "${1:-}" != "--no-build" ]]; then
  cargo build --release -p kompy-app -p kompy
fi
command -v rsvg-convert >/dev/null || { echo "rsvg-convert is missing: brew install librsvg" >&2; exit 1; }

out="$root/target/bundle"
app="$out/Kompy.app"
rm -rf "$app" "$out/Kompy.iconset"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out/Kompy.iconset"

# Icon: every size macOS asks for, from the one SVG.
python3 assets/icon.py
for s in 16 32 128 256 512; do
  rsvg-convert -w "$s" -h "$s" assets/app_icon.svg -o "$out/Kompy.iconset/icon_${s}x${s}.png"
  rsvg-convert -w $((s * 2)) -h $((s * 2)) assets/app_icon.svg -o "$out/Kompy.iconset/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$out/Kompy.iconset" -o "$app/Contents/Resources/Kompy.icns"

cp target/release/kompy-app "$app/Contents/MacOS/Kompy"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Kompy</string>
  <key>CFBundleDisplayName</key><string>Kompy</string>
  <key>CFBundleIdentifier</key><string>dev.kompy.app</string>
  <key>CFBundleExecutable</key><string>Kompy</string>
  <key>CFBundleIconFile</key><string>Kompy</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Kompy records voice lines for your project.</string>
  <!-- Apps opened from Finder get a minimal PATH; ffmpeg and whisper.cpp
       usually live in Homebrew. -->
  <key>LSEnvironment</key>
  <dict>
    <key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
</dict>
</plist>
PLIST
codesign --force --deep --sign - "$app" >/dev/null

# Install: replace the app, refresh Launch Services so the icon shows.
rm -rf "$apps/Kompy.app"
cp -R "$app" "$apps/"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$apps/Kompy.app" || true
mkdir -p "$bin_dir"
cp target/release/kompy "$bin_dir/kompy"

echo "Installed $apps/Kompy.app ($version) and $bin_dir/kompy"
