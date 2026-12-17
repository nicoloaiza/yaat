#!/bin/zsh
# Empaqueta e instala Yaat.app (macOS): binario release + icono + Info.plist.
# Uso: scripts/make-app.sh  →  ~/Applications/Yaat.app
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

echo "▸ firmando…"
IDENTITY=$(security find-identity -v -p codesigning 2>/dev/null \
  | grep -E "Developer ID Application|Apple Development" \
  | head -1 | sed -E 's/.*"(.+)"/\1/')
if [ -n "$IDENTITY" ]; then
  echo "  identidad: $IDENTITY"
  codesign --force --deep --options runtime --timestamp --sign "$IDENTITY" "$APP"
else
  echo "  sin identidad en Keychain: firma ad-hoc"
  codesign --force --deep -s - "$APP"
fi

echo "▸ instalando en ~/Applications…"
rm -rf ~/Applications/Yaat.app
cp -R "$APP" ~/Applications/Yaat.app
rm -rf "$APP"

echo "▸ listo: ~/Applications/Yaat.app (re ábrelo para ver el icono)"
