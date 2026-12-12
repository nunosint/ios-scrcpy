#!/bin/sh
# L'app iPhone d'ios-scrcpy : WebDriverAgent d'Appium (commit b3e0aa67) + fork.patch
# (flux H.264, réveil, verrouillage, connectivité /wda/scx/etat, clavier de l'iPhone laissé tel quel).
# Produit sortie/wda-non-signe.ipa, nommée « ios-scrcpy » sur l'iPhone ; la ferme la signe pour ses iPhones.
# Usage : sh wda/construire.sh   (Xcode et le SDK iOS requis ; aucune signature ici)
set -e
ICI=$(cd "$(dirname "$0")" && pwd)
T="$ICI/sortie/travail"
rm -rf "$T" && mkdir -p "$T"
git clone -q https://github.com/appium/WebDriverAgent.git "$T/src"
git -C "$T/src" checkout -q b3e0aa67
git -C "$T/src" apply "$ICI/fork.patch"
(cd "$T/src" && xcodebuild build-for-testing -project WebDriverAgent.xcodeproj -scheme WebDriverAgentRunner \
  -sdk iphoneos -configuration Release -derivedDataPath "$T/dd" \
  CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO CODE_SIGN_IDENTITY="" -quiet)
mkdir -p "$T/pk/Payload"
ditto "$T/dd/Build/Products/Release-iphoneos/WebDriverAgentRunner-Runner.app" "$T/pk/Payload/WebDriverAgentRunner-Runner.app"
find "$T/pk" -name "*.dSYM" -prune -exec rm -rf {} +   # apple-codesign refuse les symboles de débogage
P="$T/pk/Payload/WebDriverAgentRunner-Runner.app/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier com.nunosint.iphonecontrol.wda.xctrunner" -c "Add :CFBundleDisplayName string ios-scrcpy" "$P"
(cd "$T/pk" && rm -f "$ICI/sortie/wda-non-signe.ipa" && zip -qry "$ICI/sortie/wda-non-signe.ipa" Payload)
rm -rf "$T"
echo "$ICI/sortie/wda-non-signe.ipa"
