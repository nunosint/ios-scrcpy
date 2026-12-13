#!/bin/sh
# Construit bin/IosScrcpyCapture.app (capture QuickTime, macOS). ios_scrcpy le lance tout seul au besoin.
set -e
dossier="$(cd "$(dirname "$0")/.." && pwd)"
app="$dossier/bin/IosScrcpyCapture.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
xcrun swiftc -O "$dossier/capture/quicktime.swift" -o "$app/Contents/MacOS/IosScrcpyCapture"
cat > "$app/Contents/Info.plist" <<'FIN'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.ios-scrcpy.capture</string>
<key>CFBundleName</key><string>IosScrcpyCapture</string>
<key>CFBundleExecutable</key><string>IosScrcpyCapture</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>LSUIElement</key><true/>
<key>NSCameraUsageDescription</key><string>Afficher l'écran de l'iPhone branché (recopie QuickTime).</string>
</dict></plist>
FIN
# Signé avec le certificat de développement s'il existe : l'accès Caméra accordé une fois reste valable
# après chaque reconstruction (une signature ad hoc change à chaque fois, et macOS redemande l'accès).
identite=$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development: .*\)"/\1/p' | head -1)
codesign --force --sign "${identite:--}" "$app" >/dev/null 2>&1
echo "$app"
