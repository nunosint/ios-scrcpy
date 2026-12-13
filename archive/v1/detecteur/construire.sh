#!/bin/sh
# Construit Detecteur.app et l'installe sur l'iPhone branché (ou celui donné en argument).
# Usage : ./construire.sh [UDID]
set -e
cd "$(dirname "$0")"
# L'équipe Apple et l'identifiant de l'app : dans l'environnement, ou dans local.yml (hors dépôt),
# par exemple : DEVELOPMENT_TEAM=ABCDE12345 / BUNDLE_ID=com.exemple.detecteur
[ -f local.yml ] && . ./local.yml
if [ -z "${DEVELOPMENT_TEAM:-}" ] || [ -z "${BUNDLE_ID:-}" ]; then
  echo "Il manque DEVELOPMENT_TEAM (ton équipe Apple, 10 caractères) et BUNDLE_ID (ex. com.exemple.detecteur)."
  echo "Mets-les dans detecteur/local.yml ou devant la commande :"
  echo "  DEVELOPMENT_TEAM=ABCDE12345 BUNDLE_ID=com.exemple.detecteur ./construire.sh"
  exit 2
fi
export DEVELOPMENT_TEAM BUNDLE_ID
xcodegen generate --quiet
xcodebuild -project Detecteur.xcodeproj -scheme Detecteur -sdk iphoneos -configuration Release \
  -derivedDataPath build -allowProvisioningUpdates -allowProvisioningDeviceRegistration build \
  | grep -E "error:|BUILD" || true
app="build/Build/Products/Release-iphoneos/Detecteur.app"
[ -d "$app" ] || { echo "construction ratée"; exit 1; }
udid="${1:-$(../bin/ios list 2>/dev/null | sed -n 's/.*"deviceList":\["\([^"]*\)".*/\1/p')}"
[ -n "$udid" ] || { echo "aucun iPhone branché"; exit 1; }
xcrun devicectl device install app --device "$udid" "$app" | tail -2
