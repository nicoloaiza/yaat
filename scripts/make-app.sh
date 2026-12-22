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
LINE=$(security find-identity -v -p codesigning 2>/dev/null | grep "Developer ID Application" | head -1)
if [ -z "$LINE" ]; then
  LINE=$(security find-identity -v -p codesigning 2>/dev/null | grep "Apple Development" | head -1)
fi
if [ -n "$LINE" ]; then
  # el hash (SHA-1) identifica el cert sin ambigüedad de nombres
  HASH=$(echo "$LINE" | awk -F'"' '{print $1}' | awk '{print $2}')
  NAME=$(echo "$LINE" | awk -F'"' '{print $2}')
  echo "  identidad: $NAME"
  # sin --deep (Apple lo desaconseja): se firma de adentro hacia afuera —
  # primero el ejecutable, luego el bundle
  # con hardened runtime, el micrófono (dictado) necesita su entitlement
  codesign --force --options runtime --timestamp --entitlements scripts/yaat.entitlements --sign "$HASH" "$APP/Contents/MacOS/yaat"
  codesign --force --options runtime --timestamp --entitlements scripts/yaat.entitlements --sign "$HASH" "$APP"
else
  echo "  sin identidad en Keychain: firma ad-hoc"
  codesign --force -s - "$APP/Contents/MacOS/yaat"
  codesign --force -s - "$APP"
fi

echo "▸ instalando en ~/Applications…"
rm -rf ~/Applications/Yaat.app
cp -R "$APP" ~/Applications/Yaat.app
rm -rf "$APP"

echo "▸ listo: ~/Applications/Yaat.app (re ábrelo para ver el icono)"
