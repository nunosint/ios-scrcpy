#!/bin/bash
# Fabrique ios-scrcpy-windows-setup.exe depuis ce Mac : cargo-xwin, llvm (llvm-rc) et makensis (brew install).
# Usage : paquet-windows.sh DOSSIER_DE_SORTIE
set -e
ICI=$(cd "$(dirname "$0")" && pwd)
SORTIE=$(mkdir -p "${1:?dossier de sortie}" && cd "$1" && pwd)
CIBLE=x86_64-pc-windows-msvc
export PATH="$(brew --prefix llvm)/bin:$PATH"
cd "$ICI/../.."
# runtime C dans les exe : rien à installer sur le PC. L'app le fait déjà (tauri-build) ; pour scx, c'est l'option
# crt-static, dans un dossier à part (elle ferait échouer l'app, et recompiler tout à chaque fois)
STATIC_VCRUNTIME=true cargo xwin build --release --target $CIBLE -p scx-app
# fdk-aac-sys réclame « c++ » d'après la machine qui compile (ce Mac), sans s'en servir : une bibliothèque vide
VIDE="$PWD/target/win-statique/vide"; mkdir -p "$VIDE"
echo 'int scx_vide;' > "$VIDE/vide.c"
clang --target=$CIBLE -c "$VIDE/vide.c" -o "$VIDE/vide.obj" && llvm-lib "/out:$VIDE/c++.lib" "$VIDE/vide.obj"
CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static -L native=$VIDE" \
  cargo xwin build --release --target $CIBLE --target-dir target/win-statique -p scx
VERSION=$(python3 -c "import json;print(json.load(open('$ICI/tauri.conf.json'))['version'])")
D=target/$CIBLE/release/ios-scrcpy-windows
rm -rf "$D"; mkdir -p "$D/Resources/ddi"
cp target/$CIBLE/release/scx-app.exe "$D/ios-scrcpy.exe"
cp target/win-statique/$CIBLE/release/scx.exe "$D/scx.exe"
DDI=${DDI:-$HOME/.local/share/scx/ddi}
cp "$ICI/pilote-apple.ps1" "$ICI/filtre-usb.ps1" "$D/Resources/"
for f in Image.dmg Image.trustcache BuildManifest.plist; do cp "$DDI/$f" "$D/Resources/ddi/"; done
[ -f "${WDA_NON_SIGNE:-}" ] && cp "$WDA_NON_SIGNE" "$D/Resources/wda.ipa" || { echo "WDA_NON_SIGNE manque" >&2; exit 1; }
# App du tunnel, faite par wda/tunnel/construire.sh
TUNNEL=${TUNNEL_NON_SIGNE:-wda/sortie/tunnel-non-signe.ipa}
[ -f "$TUNNEL" ] && cp "$TUNNEL" "$D/Resources/tunnel.ipa" || { echo "app du tunnel absente : wda/tunnel/construire.sh" >&2; exit 1; }
LC_ALL=en_US.UTF-8 makensis -V2 -INPUTCHARSET UTF8 -DVERSION="$VERSION" -DDOSSIER="$PWD/$D" -DICONE="$ICI/icons/icon.ico" -DSORTIE="$SORTIE/ios-scrcpy-windows-setup.exe" "$ICI/windows.nsi"
echo "$SORTIE/ios-scrcpy-windows-setup.exe"
