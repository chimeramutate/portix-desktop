#!/bin/sh
# Builds target/release/Portix.app: the release binary, Info.plist and icon.
# The icon is assets/app-icon/portix-1024.png (transparent background),
# turned into an .icns here with the macOS tools sips and iconutil.
# Usage: scripts/bundle-macos.sh
# PORTIX_BIN=path/to/portix bundles a binary already built (CI: a universal one).
set -eu
cd "$(dirname "$0")/.."

bin=${PORTIX_BIN:-}
if [ -z "$bin" ]; then
  cargo build --release
  bin=target/release/portix
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=target/release/Portix.app

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/portix"
iconset=$(mktemp -d)/portix.iconset
mkdir "$iconset"
for size in 16 32 128 256 512; do
  sips -z $size $size assets/app-icon/portix-1024.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double assets/app-icon/portix-1024.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/portix.icns"
rm -rf "$(dirname "$iconset")"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Portix</string>
  <key>CFBundleDisplayName</key><string>Portix</string>
  <key>CFBundleIdentifier</key><string>portix.desktop</string>
  <key>CFBundleExecutable</key><string>portix</string>
  <key>CFBundleIconFile</key><string>portix</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHumanReadableCopyright</key><string>© 2026 The Portix Authors</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Ad-hoc signed so macOS runs it locally; sign with a Developer ID to distribute.
codesign --force --sign - "$app"
echo "Built $app"
