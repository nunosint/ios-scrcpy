#!/bin/sh
# Construit l'app compagnon non signée : compagnon/sortie/compagnon-non-signe.ipa (swiftc seul, sans projet Xcode).
set -eu
ici=$(cd "$(dirname "$0")" && pwd)
sortie="$ici/sortie"
app="$sortie/Payload/Compagnon.app"
rm -rf "$sortie" && mkdir -p "$app"
sdk=$(xcrun --sdk iphoneos --show-sdk-path)
xcrun --sdk iphoneos swiftc -sdk "$sdk" -target arm64-apple-ios17.0 -O -parse-as-library \
  "$ici/Compagnon.swift" -o "$app/Compagnon"
version=$(sed -n 's/.*static let version = \([0-9]*\).*/\1/p' "$ici/Compagnon.swift")
cat > "$app/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.nunosint.iphonecontrol.compagnon</string>
<key>CFBundleExecutable</key><string>Compagnon</string>
<key>CFBundleName</key><string>scx</string>
<key>CFBundleDisplayName</key><string>scx</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleShortVersionString</key><string>1.0.$version</string>
<key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>
<key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>scx-compagnon</string></array></dict></array>
<key>DTPlatformName</key><string>iphoneos</string>
<key>LSRequiresIPhoneOS</key><true/>
<key>MinimumOSVersion</key><string>17.0</string>
<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
<key>UIRequiredDeviceCapabilities</key><array><string>arm64</string></array>
<key>UILaunchScreen</key><dict/>
<key>UIFileSharingEnabled</key><true/>
<key>UIStatusBarStyle</key><string>UIStatusBarStyleLightContent</string>
</dict></plist>
P
plutil -convert binary1 "$app/Info.plist"
printf 'APPL????' > "$app/PkgInfo"
(cd "$sortie" && zip -qr compagnon-non-signe.ipa Payload)
echo "$sortie/compagnon-non-signe.ipa"
