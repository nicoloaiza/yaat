#!/bin/zsh
# Notariza y engrapa ~/Applications/Yaat.app (macOS).
# Requisitos:
#   - app firmada con "Developer ID Application" (scripts/make-app.sh lo hace)
#   - perfil de notarytool creado una vez:
#       xcrun notarytool store-credentials "yaat-notary" \
#         --apple-id TU_APPLE_ID --team-id TU_TEAM_ID
#     (con una app-specific password de appleid.apple.com)
# Uso: scripts/notarize.sh [perfil]   (default: yaat-notary)
set -euo pipefail

PROFILE="${1:-yaat-notary}"
APP="$HOME/Applications/Yaat.app"
ZIP="$(mktemp -t yaat-notary).zip"

if [ ! -d "$APP" ]; then
  echo "no existe $APP — corre antes scripts/make-app.sh" >&2
  exit 1
fi

echo "▸ empaquetando para notarización…"
ditto -c -k --keepParent "$APP" "$ZIP"

echo "▸ enviando a Apple (puede tardar unos minutos)…"
xcrun notarytool submit "$ZIP" --keychain-profile "$PROFILE" --wait
rm -f "$ZIP"

echo "▸ engrappando el ticket…"
xcrun stapler staple "$APP"
xcrun stapler validate "$APP" | tail -1

echo "▸ verificación Gatekeeper:"
spctl -a -vv "$APP" 2>&1 | head -3
