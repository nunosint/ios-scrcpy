#!/bin/bash
# Fabrique ios-scrcpy.app (non signée) à partir du binaire compilé : icône, nom et identifiant.
set -e
ICI=$(cd "$(dirname "$0")" && pwd)
PROFIL=${1:-essai}
BIN="$ICI/../../target/$PROFIL/scx-app"
APP="$ICI/../../target/$PROFIL/ios-scrcpy.app"
ID=$(python3 -c "import json;print(json.load(open('$ICI/tauri.conf.json'))['identifier'])")
VERSION=$(python3 -c "import json;print(json.load(open('$ICI/tauri.conf.json')).get('version','0.1.0'))")
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/ios-scrcpy"
cp "$ICI/icons/icon.icns" "$APP/Contents/Resources/icon.icns"
# Tout dans l'app pour une version téléchargée : la ferme (scx, à côté de l'app) et WDA non signé s'ils existent
[ -f "$ICI/../../target/$PROFIL/scx" ] && cp "$ICI/../../target/$PROFIL/scx" "$APP/Contents/MacOS/scx"
[ -n "${WDA_NON_SIGNE:-}" ] && [ -f "$WDA_NON_SIGNE" ] && cp "$WDA_NON_SIGNE" "$APP/Contents/Resources/wda.ipa"
# App du tunnel, faite par wda/tunnel/construire.sh
TUNNEL=${TUNNEL_NON_SIGNE:-$ICI/../../wda/sortie/tunnel-non-signe.ipa}
if [ -f "$TUNNEL" ]; then cp "$TUNNEL" "$APP/Contents/Resources/tunnel.ipa"
elif [ "$PROFIL" = release ]; then echo "app du tunnel absente : wda/tunnel/construire.sh" >&2; exit 1; fi
# Image développeur (personnalisée, iOS 17+) : sans Xcode, la ferme n'a qu'elle pour monter le doigt, WDA et la vidéo
DDI=${DDI:-$HOME/.local/share/scx/ddi}
if [ -f "$DDI/Image.dmg" ] && [ -f "$DDI/Image.trustcache" ] && [ -f "$DDI/BuildManifest.plist" ]; then
  mkdir -p "$APP/Contents/Resources/ddi" && cp "$DDI/Image.dmg" "$DDI/Image.trustcache" "$DDI/BuildManifest.plist" "$APP/Contents/Resources/ddi/"
elif [ "$PROFIL" = release ]; then
  echo "image développeur introuvable dans $DDI : la version publiée doit la contenir" >&2; exit 1
fi
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>ios-scrcpy</string>
<key>CFBundleDisplayName</key><string>ios-scrcpy</string>
<key>CFBundleExecutable</key><string>ios-scrcpy</string>
<key>CFBundleIdentifier</key><string>$ID</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
# Signature ad hoc : rien à installer pour compiler soi-même (la session Apple est dans un fichier, pas dans
# le trousseau, donc rien ne redemande d'accord à chaque version)
codesign --force -s - "$APP" >/dev/null 2>&1 || true
echo "$APP"
