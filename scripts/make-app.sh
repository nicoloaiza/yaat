#!/bin/zsh
# Empaqueta Yaat.app (macOS): binario release + icono + Info.plist.
# Uso: scripts/make-app.sh  →  build/Yaat.app
set -euo pipefail
cd "$(dirname "$0")/.."

echo "▸ compilando release…"
cargo build --release

APP=build/Yaat.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp target/release/yaat "$APP/Contents/MacOS/yaat"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cp scripts/Info.plist "$APP/Contents/Info.plist"

echo "▸ bundle listo: $APP"
echo "  instala con:  cp -R $APP ~/Applications/"
