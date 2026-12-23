#!/usr/bin/env bash
# Usage: package.sh <version> <output.zip>. Run on macOS after building both targets.
set -euo pipefail
cd "$(dirname "$0")/../.."
app=target/macos/DepotPipe.app
rm -rf target/macos && mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" target/macos/depotpipe.iconset
lipo -create -output "$app/Contents/MacOS/depotpipe" \
  target/aarch64-apple-darwin/release/depotpipe target/x86_64-apple-darwin/release/depotpipe
sed "s/VERSION/$1/" packaging/macos/Info.plist > "$app/Contents/Info.plist"
for size in 16 32 128 256 512; do
  sips -z $size $size packaging/macos/icon.png --out "target/macos/depotpipe.iconset/icon_${size}x${size}.png" >/dev/null
  sips -z $((size * 2)) $((size * 2)) packaging/macos/icon.png --out "target/macos/depotpipe.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns target/macos/depotpipe.iconset -o "$app/Contents/Resources/depotpipe.icns"
# Ad hoc signature: Apple silicon refuses to run code without any.
codesign --force --sign - "$app"
ditto -c -k --keepParent "$app" "$2"
