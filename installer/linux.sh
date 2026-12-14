#!/usr/bin/env bash
# Prépare un serveur Debian 13 pour piloter des iPhones (ios-scrcpy et scx).
# À lancer sur le serveur, avec un utilisateur qui a sudo. Peut être relancé : chaque étape vérifie avant d'agir.
#
#   curl -fsSL …/installer/linux.sh | bash        (ou : bash installer/linux.sh [options])
#
# Ce qu'il installe (V2, sans Python ni go-ios : la session Rust fait le mode wda seule) :
#   1. paquets Debian (compilation, libusb, mises à jour de sécurité automatiques)
#   2. usbmuxd et ses bibliothèques, compilés depuis libimobiledevice (les versions Debian sont trop anciennes
#      pour iOS 17+), dans /usr/local, lancés par systemd sous l'utilisateur usbmux
#   3. règles udev : accès aux appareils Apple, et pas de mise en veille USB (un hub suspendu fait perdre les iPhones)
#   4. Rust (rustup, utilisateur courant)
#   5. la ferme : scx compilé depuis le dépôt, ~/ios-ferme/ferme.json et le service systemd scx-ferme
#   6. allumage à distance : Wake-on-LAN gardé à chaque démarrage (ethtool, service scx-reveil)
#   7. Tailscale : pour joindre le serveur de partout (affiche le lien pour l'ajouter à ton compte)
#   8. droits de l'app : relancer la ferme, redémarrer ou éteindre le serveur sans mot de passe (systemctl)
#
# Options :
#   --python       ajoute la V1 archivée (moteur « python ») : Python 3, archive/v1/.venv (pymobiledevice3)
#                  et go-ios dans archive/v1/bin/ios. Seulement pour le mode vidéo quicktime, que la session Rust ne fait pas
#                  encore, ou un iPhone en « moteur »: "python".
#   --sans-ferme   n'installe ni ne relance le service scx-ferme (machine de compilation, par exemple)
#   --depot DIR    dépôt ios-scrcpy (défaut : ~/ios-scrcpy, cloné s'il manque)
#   --sans-reveil  pas de Wake-on-LAN
#   --sans-tailscale  pas de Tailscale
set -euo pipefail

PYTHON=0
FERME=1
REVEIL=1
TAILSCALE=1
DEPOT="$HOME/ios-scrcpy"
while [ $# -gt 0 ]; do
  case "$1" in
    --python) PYTHON=1 ;;
    --sans-ferme) FERME=0 ;;
    --sans-reveil) REVEIL=0 ;;
    --sans-tailscale) TAILSCALE=0 ;;
    --depot) [ $# -ge 2 ] || { echo "--depot demande un dossier"; exit 1; }; DEPOT="$2"; shift ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    *) echo "option inconnue : $1 (voir --help)"; exit 1 ;;
  esac
  shift
done

etape() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
ok() { printf '   \033[32m✓\033[0m %s\n' "$*"; }

[ "$(id -u)" -ne 0 ] || { echo "Lance-le avec ton utilisateur (il appelle sudo lui-même), pas en root."; exit 1; }
sudo -n true 2>/dev/null || { echo "Il faut sudo sans mot de passe (ou lance « sudo -v » avant)."; exit 1; }
. /etc/os-release
[ "${ID:-}" = debian ] || echo "Attention : prévu pour Debian, trouvé ${PRETTY_NAME:-?}."

etape "Paquets Debian"
export DEBIAN_FRONTEND=noninteractive
sudo -E apt-get update -qq
sudo -E apt-get install -y -qq build-essential autoconf automake libtool pkg-config git curl ca-certificates \
  libusb-1.0-0-dev libssl-dev libcurl4-openssl-dev libreadline-dev \
  cpio time rsync efibootmgr unattended-upgrades >/dev/null
if [ "$PYTHON" = 1 ]; then
  sudo -E apt-get install -y -qq python3 python3-venv python3-dev unzip >/dev/null
  ok "paquets de la V1 (Python 3, unzip)"
fi
sudo -E dpkg-reconfigure -f noninteractive unattended-upgrades >/dev/null 2>&1 || true
ok "paquets et mises à jour de sécurité automatiques"

etape "usbmuxd et libimobiledevice (dernières versions)"
mkdir -p ~/src && cd ~/src
for depot in libplist libimobiledevice-glue libusbmuxd libtatsu libimobiledevice usbmuxd; do
  if [ -d "$depot" ]; then (cd "$depot" && git pull -q); else git clone -q "https://github.com/libimobiledevice/$depot.git"; fi
  cd "$depot"
  extra=""
  case "$depot" in
    libplist|libimobiledevice) extra="--without-cython" ;;
    usbmuxd) extra="--with-udevrulesdir=/etc/udev/rules.d --with-systemdsystemunitdir=no" ;;
  esac
  ./autogen.sh --prefix=/usr/local $extra >/dev/null
  nice make -j"$(nproc)" >/dev/null
  sudo make install >/dev/null
  sudo ldconfig
  ok "$depot $(git describe --tags --always)"
  cd ..
done

etape "Service usbmuxd"
getent passwd usbmux >/dev/null || sudo useradd --system --no-create-home --gid plugdev --shell /usr/sbin/nologin usbmux
sudo install -d -m 755 -o usbmux -g plugdev /var/lib/lockdown
sudo tee /etc/systemd/system/usbmuxd.service >/dev/null <<'EOF'
[Unit]
Description=usbmuxd (appareils Apple, compilé depuis libimobiledevice)
After=network.target

[Service]
Type=simple
ExecStart=/usr/local/sbin/usbmuxd --user usbmux --no-preflight
Restart=always
RestartSec=2
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF
sudo tee /etc/udev/rules.d/39-usbmuxd-local.rules >/dev/null <<'EOF'
# Accès des appareils Apple pour usbmuxd.
SUBSYSTEM=="usb", ATTR{idVendor}=="05ac", MODE="0660", GROUP="plugdev"
EOF
sudo tee /etc/udev/rules.d/99-iphonefarm-nosuspend.rules >/dev/null <<'EOF'
# Les iPhones supportent mal la mise en veille USB : un hub suspendu fait réénumérer ce qui est derrière.
# Tout périphérique USB et tout hub restent alimentés.
ACTION=="add", SUBSYSTEM=="usb", TEST=="power/control", ATTR{power/control}="on"
ACTION=="add", SUBSYSTEM=="usb", ATTR{idVendor}=="05ac", TEST=="power/control", ATTR{power/control}="on"
EOF
sudo udevadm control --reload && sudo udevadm trigger --action=add --subsystem-match=usb
sudo systemctl daemon-reload && sudo systemctl enable --now usbmuxd >/dev/null 2>&1 && sudo systemctl restart usbmuxd
sudo usermod -aG plugdev "$USER"
sleep 1; systemctl is-active --quiet usbmuxd && ok "usbmuxd $(/usr/local/sbin/usbmuxd --version | awk '{print $2}') actif"

etape "Rust"
if [ ! -x ~/.cargo/bin/cargo ]; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null 2>&1
else
  ~/.cargo/bin/rustup update stable >/dev/null 2>&1 || true
fi
ok "$(~/.cargo/bin/rustc --version)"

if [ "$PYTHON" = 1 ] || [ "$FERME" = 1 ]; then
  etape "Dépôt ios-scrcpy"
  if [ ! -d "$DEPOT/rust" ]; then
    git clone -q https://github.com/nunosint/ios-scrcpy.git "$DEPOT"
    ok "cloné dans $DEPOT"
  else
    ok "$DEPOT (laissé tel quel)"
  fi
fi

if [ "$PYTHON" = 1 ]; then
  etape "V1 : Python (pymobiledevice3) et go-ios"
  [ -x "$DEPOT/archive/v1/.venv/bin/python" ] || python3 -m venv "$DEPOT/archive/v1/.venv"
  "$DEPOT/archive/v1/.venv/bin/python" -m pip install --disable-pip-version-check -q -r "$DEPOT/archive/v1/requirements.txt"
  ok "pymobiledevice3 dans $DEPOT/archive/v1/.venv"
  if ! "$DEPOT/archive/v1/bin/ios" version >/dev/null 2>&1; then
    tmp=$(mktemp -d)
    curl -fsSL -o "$tmp/go-ios.zip" https://github.com/danielpaulus/go-ios/releases/latest/download/go-ios-linux.zip
    unzip -q "$tmp/go-ios.zip" -d "$tmp/x"
    # l'archive peut porter un binaire par architecture (ios-arm64…) ou un seul « ios »
    bin=$(find "$tmp/x" -type f -name "ios-$(dpkg --print-architecture)" | head -n 1)
    [ -n "$bin" ] || bin=$(find "$tmp/x" -type f -name ios | head -n 1)
    [ -n "$bin" ] || { echo "go-ios : binaire introuvable dans l'archive"; rm -rf "$tmp"; exit 1; }
    install -D -m 755 "$bin" "$DEPOT/archive/v1/bin/ios"
    rm -rf "$tmp"
  fi
  ok "go-ios $("$DEPOT/archive/v1/bin/ios" version 2>/dev/null | tail -n 1)"
fi

if [ "$FERME" = 1 ]; then
  etape "Ferme : scx et service scx-ferme"
  (cd "$DEPOT/rust" && nice ~/.cargo/bin/cargo build -q --profile essai -p scx -j"$(nproc)")
  SCX="$DEPOT/rust/target/essai/scx"
  ok "scx compilé : $SCX"
  install -d -m 700 "$HOME/ios-ferme"
  if [ ! -f "$HOME/ios-ferme/ferme.json" ]; then
    # Sans « moteur » : session Rust pour les modes qu'elle sait faire, V1 (Python) pour les autres.
    # Un iPhone branché attend un clic dans l'app avant que la ferme y touche (« adopter_nouveaux »: "demander").
    options='"--bundle", "com.nunosint.iphonecontrol.wda.xctrunner", "--garder-wda", "--verrouiller-a-la-fin", "--h264"'
    # V1 : un seul tunnel go-ios pour toutes les sessions Python, lancé par la ferme seulement si l'une en a besoin
    [ "$PYTHON" = 1 ] && options="$options, \"--tunnel-port\", \"60105\""
    cat > "$HOME/ios-ferme/ferme.json" <<EOF
{
  "adopter_nouveaux": "demander",
  "ecoute": "127.0.0.1",
  "ouvrir_au_demarrage": true,
  "ignorer": [],
  "options": [$options],
  "telephones": []
}
EOF
    ok "~/ios-ferme/ferme.json créé"
  fi
  if [ ! -s "$HOME/ios-ferme/scx.env" ]; then
    (umask 077; printf 'SCX_JETON=%s\n' "$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')" > "$HOME/ios-ferme/scx.env")
    ok "jeton de l'API dans ~/ios-ferme/scx.env"
  fi
  chmod 600 "$HOME/ios-ferme/scx.env"
  unite=$(mktemp)
  # L'API et les sessions restent sur 127.0.0.1 : l'app y passe par SSH.
  cat > "$unite" <<EOF
[Unit]
Description=Ferme d'iPhones (scx)
After=network.target usbmuxd.service
Wants=usbmuxd.service

[Service]
Type=simple
User=$USER
EnvironmentFile=$HOME/ios-ferme/scx.env
ExecStart=$SCX ferme $HOME/ios-ferme/ferme.json --port 8700 --ecoute 127.0.0.1
Restart=always
RestartSec=5
# process : à l'arrêt, systemd ne tue que la ferme. Elle ferme ses sessions elle-même ; les gardiens de WDA restent
# en vie, et un iPhone verrouillé repart sur son WDA (iOS refuse d'en relancer un tant qu'il est verrouillé).
KillMode=process
TimeoutStopSec=40

[Install]
WantedBy=multi-user.target
EOF
  if ! cmp -s "$unite" /etc/systemd/system/scx-ferme.service 2>/dev/null; then
    sudo install -m 644 "$unite" /etc/systemd/system/scx-ferme.service
    sudo systemctl daemon-reload
  fi
  rm -f "$unite"
  if systemctl is-active --quiet scx-ferme; then
    ok "scx-ferme tourne déjà (pour le nouveau scx : sudo systemctl restart scx-ferme)"
  else
    sudo systemctl enable --now scx-ferme >/dev/null 2>&1
    sleep 2
    systemctl is-active --quiet scx-ferme && ok "scx-ferme actif (API sur 127.0.0.1:8700)" \
      || echo "   scx-ferme ne démarre pas : journalctl -u scx-ferme -n 30"
  fi
fi

if [ "$REVEIL" = 1 ]; then
  etape "Allumage à distance (Wake-on-LAN)"
  sudo -E apt-get install -y -qq ethtool >/dev/null
  IF=$(ip route show default | awk '{print $5; exit}')
  if [ -n "$IF" ] && sudo ethtool "$IF" 2>/dev/null | grep -q "Supports Wake-on:.*g"; then
    printf '[Unit]\nDescription=Allumage a distance (Wake-on-LAN, scx)\nAfter=network.target\n[Service]\nType=oneshot\nExecStart=/bin/sh -c "echo enabled > /sys/class/net/%s/device/power/wakeup 2>/dev/null; ethtool -s %s wol g; true"\n[Install]\nWantedBy=multi-user.target\n' "$IF" "$IF" \
      | sudo tee /etc/systemd/system/scx-reveil.service >/dev/null
    sudo systemctl daemon-reload && sudo systemctl enable --now scx-reveil.service >/dev/null 2>&1
    ok "Wake-on-LAN actif sur $IF ($(cat "/sys/class/net/$IF/address")). S'il ne se rallume pas, active aussi « Wake on LAN » dans son BIOS."
  else
    echo "   La carte réseau ${IF:-?} ne sait pas réveiller le serveur (Wi-Fi ?) : branche-le en Ethernet pour l'allumer à distance."
  fi
fi

if [ "$TAILSCALE" = 1 ]; then
  etape "Tailscale (joindre le serveur de partout)"
  command -v tailscale >/dev/null || curl -fsSL https://tailscale.com/install.sh | sudo sh >/dev/null 2>&1 || true
  if ! command -v tailscale >/dev/null; then
    echo "   Installation de Tailscale impossible : relance plus tard, ou ajoute --sans-tailscale."
  else
    sudo systemctl enable --now tailscaled >/dev/null 2>&1
    if [ "$(sudo tailscale status --json 2>/dev/null | grep -o '"BackendState": *"[A-Za-z]*"' | grep -o '[A-Za-z]*"$')" = 'Running"' ]; then
      ok "Tailscale connecté : $(tailscale ip -4 | head -n 1)"
    else
      echo "   Ouvre le lien qui s'affiche pour ajouter ce serveur à ton compte Tailscale (gratuit) :"
      sudo tailscale up --timeout=10m && ok "Tailscale connecté : $(tailscale ip -4 | head -n 1)" \
        || echo "   Pas encore connecté : « sudo tailscale up » plus tard, ou depuis l'app (bouton Tailscale)."
    fi
  fi
fi

etape "Droits de l'app"
# L'app relance la ferme, redémarre ou éteint le serveur et règle le réveil avec « sudo -n » : sans mot de passe,
# seulement pour ces commandes.
regle="$USER ALL=(root) NOPASSWD: /usr/bin/systemctl, /usr/sbin/ethtool, /usr/bin/tailscale, /usr/bin/tee /etc/systemd/system/scx-reveil.service"
tmp=$(mktemp); echo "$regle" > "$tmp"
if sudo visudo -cqf "$tmp"; then sudo install -m 440 "$tmp" /etc/sudoers.d/scx; ok "ferme, redémarrage et extinction pilotables depuis l'app"; fi
rm -f "$tmp"

etape "Vérification"
printf '   iPhones branchés : %s\n' "$(/usr/local/bin/idevice_id -l 2>/dev/null | wc -l)"
[ "$PYTHON" = 1 ] || echo "   Sans la V1 : tout sauf le mode vidéo QuickTime. Pour lui : relance avec --python."
echo "Terminé. Branche un iPhone, déverrouille-le et touche « Se fier » quand il le demande."
