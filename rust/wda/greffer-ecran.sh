#!/bin/sh
# Greffe l'écran de l'app « ios-scrcpy » de l'iPhone (crates/scx-iphone) dans le runner WDA, sans toucher à WDA :
# la bibliothèque Rust va dans Frameworks/, la page (ui/ de scx-iphone + style, icônes et traductions de l'app Mac)
# dans scx-ecran/, et le runner reçoit un chargement faible de la bibliothèque (crates/scx-iphone/src/macho.rs).
#
# Usage : sh wda/greffer-ecran.sh entree.ipa sortie.ipa            IPA non signée pour les iPhones (la ferme la signe)
#         sh wda/greffer-ecran.sh --simulateur Runner.app          app du simulateur, modifiée sur place (signée ad hoc)
set -e
ICI=$(cd "$(dirname "$0")" && pwd)
RUST="$ICI/.."
if [ "$1" = "--simulateur" ]; then SIM=1; CIBLE=aarch64-apple-ios-sim; APP=$2; else SIM=; CIBLE=aarch64-apple-ios; ENTREE=$1; SORTIE=$2; fi
usage() { echo "usage : $0 entree.ipa sortie.ipa | --simulateur Runner.app" >&2; exit 2; }
absolu() { case $1 in /*) echo "$1" ;; *) echo "$PWD/$1" ;; esac; }
if [ -n "$SIM" ]; then [ -d "$APP" ] || usage; else [ -f "$ENTREE" ] && [ -n "$SORTIE" ] || usage; ENTREE=$(absolu "$ENTREE"); SORTIE=$(absolu "$SORTIE"); fi

CHEMIN=@executable_path/Frameworks/libscx_iphone.dylib
(cd "$RUST" && IPHONEOS_DEPLOYMENT_TARGET=15.0 cargo build -q --release -p scx-iphone --lib --target "$CIBLE" && cargo build -q --release -p scx-iphone --bin greffer)
TD=$(cd "$RUST" && cargo metadata -q --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
LIB="$TD/$CIBLE/release/libscx_iphone.dylib"
GREFFER="$TD/release/greffer"

T=
if [ -z "$SIM" ]; then
  T=$(mktemp -d "${TMPDIR:-/tmp}/scx-greffe.XXXXXX")
  (cd "$T" && unzip -q "$ENTREE")
  APP=$(ls -d "$T"/Payload/*.app | head -1)
fi
EXE="$APP/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Info.plist")"

mkdir -p "$APP/Frameworks" "$APP/scx-ecran"
cp "$LIB" "$APP/Frameworks/libscx_iphone.dylib"
install_name_tool -id "$CHEMIN" "$APP/Frameworks/libscx_iphone.dylib" 2>/dev/null
UI="$RUST/crates/scx-app/ui"
cp "$RUST"/crates/scx-iphone/ui/index.html "$RUST"/crates/scx-iphone/ui/iphone.css "$RUST"/crates/scx-iphone/ui/iphone.js \
   "$UI/style.css" "$UI/icones.js" "$UI/langue.js" "$UI/langue-en.js" "$APP/scx-ecran/"

# Simulateur seulement : Testing.framework (Swift Testing, livré par Xcode dans le runner) charge
# @rpath/lib_TestingInterop.dylib, que le simulateur ne trouve que lancé par XCTest ; ouverte depuis l'écran d'accueil,
# l'app y mourait dans dyld avant son main. Sur l'iPhone, le chemin /System/Developer/usr/lib du runner (image
# développeur, montée sur les iPhones des fermes) le fournit déjà : l'IPA n'en embarque pas de copie, pour que WDA
# lancé par la ferme garde exactement la même bibliothèque qu'avant.
if [ -n "$SIM" ] && [ -d "$APP/Frameworks/Testing.framework" ] && [ ! -f "$APP/Frameworks/lib_TestingInterop.dylib" ]; then
  INTEROP="$(xcode-select -p)/Platforms/iPhoneSimulator.platform/Developer/usr/lib/lib_TestingInterop.dylib"
  if [ -f "$INTEROP" ]; then cp "$INTEROP" "$APP/Frameworks/"; else echo "lib_TestingInterop.dylib absent de Xcode : l'app ne s'ouvrira que lancée par XCTest" >&2; fi
fi

# l'icône de l'app Mac (crates/scx-iphone/icone, version iOS pleine de icons/icon.png) à la place de celle de Xcode :
# le catalogue du runner ne contient que AppIcon, et actool produit les mêmes noms (AppIcon60x60@2x.png…)
if [ -n "$SIM" ]; then PLATEFORME=iphonesimulator; else PLATEFORME=iphoneos; fi
IC=$(mktemp -d "${TMPDIR:-/tmp}/scx-icone.XXXXXX")
mkdir -p "$IC/Assets.xcassets" "$IC/sortie"
cp -R "$RUST"/crates/scx-iphone/icone/. "$IC/Assets.xcassets/"
xcrun actool "$IC/Assets.xcassets" --compile "$IC/sortie" --platform "$PLATEFORME" --minimum-deployment-target 15.0 \
  --app-icon AppIcon --target-device iphone --target-device ipad --output-partial-info-plist "$IC/partiel.plist" >/dev/null
rm -f "$APP"/AppIcon*.png
cp "$IC"/sortie/* "$APP/"
rm -rf "$IC"

# le nom sous l'icône (le runner s'appelle WebDriverAgentRunner-Runner)
/usr/libexec/PlistBuddy -c 'Set :CFBundleDisplayName ios-scrcpy' "$APP/Info.plist" 2>/dev/null || /usr/libexec/PlistBuddy -c 'Add :CFBundleDisplayName string ios-scrcpy' "$APP/Info.plist"

# sans écran de lancement déclaré, iOS ouvre l'app en mode compatibilité (petit cadre au milieu de l'écran)
/usr/libexec/PlistBuddy -c 'Print :UILaunchScreen' "$APP/Info.plist" >/dev/null 2>&1 || /usr/libexec/PlistBuddy -c 'Add :UILaunchScreen dict' "$APP/Info.plist"

# sans WDA, l'app se tient éveillée par un son muet (crates/scx-iphone/src/eveil.rs)
plutil -extract UIBackgroundModes json -o - "$APP/Info.plist" 2>/dev/null | grep -q '"audio"' || {
  plutil -extract UIBackgroundModes json -o - "$APP/Info.plist" >/dev/null 2>&1 || plutil -insert UIBackgroundModes -array "$APP/Info.plist"
  plutil -insert UIBackgroundModes -string audio -append "$APP/Info.plist"
}

# les questions d'autorisation d'iOS, en clair (Xcode y met un texte anglais sur les tests) ; les deux « FullAccess »
# manquent au runner, et sans elles iOS 17+ refuse l'accès complet aux calendriers et aux rappels
for cle in NSAppleMusic NSBluetoothAlways NSCalendars NSCalendarsFullAccess NSCamera NSContacts NSLocalNetwork \
  NSLocationAlwaysAndWhenInUse NSLocationWhenInUse NSMicrophone NSMotion NSPhotoLibrary NSReminders NSRemindersFullAccess \
  NSSpeechRecognition NSUserTracking; do
  plutil -replace "${cle}UsageDescription" -string "ios-scrcpy pilote cet iPhone depuis ta ferme." "$APP/Info.plist"
done

# le runner sans signature (celle d'Xcode, ou la signature du lieur dans le simulateur), puis la greffe
codesign --remove-signature "$EXE" 2>/dev/null || true
"$GREFFER" "$EXE" "$CHEMIN"

if [ -n "$SIM" ]; then
  codesign --force -s - "$APP/Frameworks/libscx_iphone.dylib" >/dev/null 2>&1
  [ -f "$APP/Frameworks/lib_TestingInterop.dylib" ] && codesign --force -s - "$APP/Frameworks/lib_TestingInterop.dylib" >/dev/null 2>&1
  codesign --force -s - "$EXE" >/dev/null 2>&1
  echo "$APP"
else
  # comme wda/construire.sh : tout part sans signature, la ferme signe pour ses iPhones
  codesign --remove-signature "$APP/Frameworks/libscx_iphone.dylib" 2>/dev/null || true
  rm -f "$SORTIE.envoi"
  (cd "$T" && zip -qry "$SORTIE.envoi" Payload)
  mv "$SORTIE.envoi" "$SORTIE"
  rm -rf "$T"
  echo "$SORTIE"
fi
