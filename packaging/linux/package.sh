#!/usr/bin/env bash
# Usage: package.sh <appimagetool> <output.AppImage>. Run after cargo build --release.
set -euo pipefail
tool=$(realpath "$1")
cd "$(dirname "$0")/../.."
dir=target/AppDir
rm -rf "$dir" && mkdir -p "$dir/usr/bin"
cp target/release/depotpipe "$dir/usr/bin/"
cp packaging/linux/depotpipe.desktop "$dir/"
cp ui/icons/logo.svg "$dir/depotpipe.svg"
ln -s usr/bin/depotpipe "$dir/AppRun"
ARCH=x86_64 "$tool" --appimage-extract-and-run --no-appstream "$dir" "$2"
