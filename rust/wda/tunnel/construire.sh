#!/bin/sh
# L'app « tunnel » de l'iPhone et son extension : tout le trafic sort par le proxy du profil, sinon rien ne sort.
# Produit wda/sortie/tunnel-non-signe.ipa ; la ferme la signe (deux profils : l'app et l'extension).
# Usage : sh wda/tunnel/construire.sh   (Xcode et le SDK iOS requis ; aucune signature ici)
set -e
ICI=$(cd "$(dirname "$0")" && pwd)
RUST="$ICI/../.."
SORTIE="$RUST/wda/sortie"
T=$(mktemp -d "${TMPDIR:-/tmp}/scx-tunnel.XXXXXX")
trap 'rm -rf "$T"' EXIT
export IPHONEOS_DEPLOYMENT_TARGET=15.0
(cd "$RUST" && cargo build -q --release -p scx-tunnel --lib --target aarch64-apple-ios)
CIBLES=$(cd "$RUST" && cargo metadata -q --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$RUST/crates/scx-tunnel/Cargo.toml" | head -1)
SDK=$(xcrun --sdk iphoneos --show-sdk-path)
APP="$T/Payload/Tunnel.app"
EXT="$APP/PlugIns/TunnelExtension.appex"
mkdir -p "$EXT" "$SORTIE"

compiler() { xcrun --sdk iphoneos swiftc -sdk "$SDK" -target arm64-apple-ios15.0 -swift-version 5 -O -whole-module-optimization "$@"; }
compiler -module-name Tunnel -parse-as-library "$ICI/App.swift" "$ICI/Trousseau.swift" -o "$APP/Tunnel"
# une extension n'a pas de main : NSExtensionMain, celui de Foundation, crée la classe nommée dans son Info.plist
compiler -module-name TunnelExtension -parse-as-library -application-extension -import-objc-header "$ICI/scx_tunnel.h" \
  "$ICI/Extension.swift" "$ICI/Trousseau.swift" "$CIBLES/aarch64-apple-ios/release/libscx_tunnel.a" \
  -Xlinker -e -Xlinker _NSExtensionMain -Xlinker -dead_strip -o "$EXT/TunnelExtension"

infos() { # fichier, exécutable, identifiant, type
  cat > "$1" <<F
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$2</string>
<key>CFBundleIdentifier</key><string>$3</string>
<key>CFBundleName</key><string>$2</string>
<key>CFBundleDisplayName</key><string>scx tunnel</string>
<key>CFBundlePackageType</key><string>$4</string>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>
<key>DTPlatformName</key><string>iphoneos</string>
<key>LSRequiresIPhoneOS</key><true/>
<key>MinimumOSVersion</key><string>15.0</string>
<key>UIDeviceFamily</key><array><integer>1</integer></array>
$5
</dict></plist>
F
  plutil -lint -s "$1"
}
infos "$APP/Info.plist" Tunnel com.nunosint.iphonecontrol.tunnel APPL '<key>UILaunchScreen</key><dict/>
<key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><false/>
<key>UISceneConfigurations</key><dict><key>UIWindowSceneSessionRoleApplication</key><array><dict>
<key>UISceneConfigurationName</key><string>Tunnel</string><key>UISceneDelegateClassName</key><string>Scene</string></dict></array></dict></dict>
<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationPortrait</string></array>'
infos "$EXT/Info.plist" TunnelExtension com.nunosint.iphonecontrol.tunnel.extension 'XPC!' '<key>NSExtension</key><dict>
<key>NSExtensionPointIdentifier</key><string>com.apple.networkextension.packet-tunnel</string>
<key>NSExtensionPrincipalClass</key><string>TunnelProxy</string></dict>'

mkdir -p "$T/ic"
xcrun actool "$RUST/crates/scx-iphone/icone" --compile "$T/ic" --platform iphoneos --minimum-deployment-target 15.0 \
  --app-icon AppIcon --target-device iphone --output-partial-info-plist "$T/ic.plist" >/dev/null 2>&1 || true
[ -f "$T/ic/Assets.car" ] && cp "$T"/ic/* "$APP/" && /usr/libexec/PlistBuddy -c "Merge $T/ic.plist" "$APP/Info.plist"

codesign --remove-signature "$APP/Tunnel" "$EXT/TunnelExtension" 2>/dev/null || true
(cd "$T" && rm -f "$SORTIE/tunnel-non-signe.ipa" && zip -qry "$SORTIE/tunnel-non-signe.ipa" Payload)
echo "$SORTIE/tunnel-non-signe.ipa"
