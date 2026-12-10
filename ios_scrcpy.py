#!/usr/bin/env python3
"""
ios_scrcpy : l'écran d'un iPhone dans une fenêtre, piloté à la souris et au clavier, comme scrcpy.
macOS, Linux et Windows.

Vidéo, au choix (--video) :
  wda        flux MJPEG de WebDriverAgent (toutes plateformes, ~30 i/s sur un iPhone récent)
  quicktime  la recopie USB de QuickTime, réencodée en H.264 par l'ordinateur (~60 i/s). macOS : module Swift
             (bin/IosScrcpyCapture.app, construit au besoin) ; Linux : qvh ; Windows : non disponible
  coredevice le service d'affichage de CoreDevice (celui de Xcode « View Screen »), HEVC
             (~60 i/s ; iOS 26+ et image développeur montée ; mosaïque possible aux glissés très rapides)
  captures   des captures d'écran CoreDevice à la chaîne (PNG, quelques i/s, sans WDA)
Aucun repli : si le mode choisi ne démarre pas, le programme le dit et s'arrête.

Toucher et clavier : doigt HID en direct (pymobiledevice3, par le tunnel iOS 17+).
Boutons, captures, ouverture d'app : par WDA quand il tourne (mode wda), sinon par CoreDevice.
WDA ne tourne qu'en mode wda : jamais WDA et CoreDevice à la fois.

Tunnel iOS 17+ (--tunnel) :
  natif   le tunnel de macOS lui-même (celui de Xcode), sans droits administrateur (défaut sur macOS)
  go-ios  « sudo ios tunnel start » lancé à part (défaut sous Linux et Windows)

Prérequis (une fois) :
  - pymobiledevice3 et pywebview : python3 -m pip install pymobiledevice3 pywebview ;
  - mode wda : WDA compilé avec son compte Apple et installé sur l'iPhone, go-ios 1.3+ (« ios »),
    qui lui ouvre son propre tunnel, sans sudo ;
  - modes coredevice et captures : image développeur montée (pymobiledevice3 mounter auto-mount) ;
  - mode quicktime sous Linux : qvh (github.com/danielpaulus/quicktime_video_hack), accès USB (root ou udev).

Usage courant :
  ios_scrcpy.py                          le seul iPhone branché, vidéo QuickTime sur macOS, WDA ailleurs
  ios_scrcpy.py --video coredevice       vidéo par le service d'affichage de CoreDevice
  ios_scrcpy.py -l                       lister les iPhones branchés
  ios_scrcpy.py -r session.mp4           afficher et enregistrer
  ios_scrcpy.py -c capture.png           une capture d'écran, puis quitter
  ios_scrcpy.py --stats                  afficher la cadence réelle dans la fenêtre (Ctrl+I)
  ios_scrcpy.py --infos                  fiche de l'iPhone (stockage, batterie, Wi-Fi…), puis quitter
  ios_scrcpy.py --journal FILTRE         journal système en direct
  ios_scrcpy.py --apps                   apps installées (--installer, --desinstaller, --fermer)
  ios_scrcpy.py --envoyer photo.jpg      déposer un fichier (--vers BUNDLE : dossier d'une app)
  ios_scrcpy.py --importer a.jpg dossier/   mettre des médias dans la pellicule (Photos), par WDA
  ios_scrcpy.py --son                    écouter le son de l'iPhone (mode quicktime)
  ios_scrcpy.py --arbre [FILTRE]         les éléments affichés, lus par WDA
  ios_scrcpy.py --video coredevice --avec-wda   vidéo CoreDevice et arbre des éléments ensemble

Souris : clic = toucher, glisser = balayer, maintenir = appui long, molette = défiler,
         clic droit = écran d'accueil.
Clavier : tapé dans le champ actif de l'iPhone ; ⌘V / Ctrl+Maj+V colle le presse-papiers.
Raccourcis : Ctrl+H accueil, Ctrl+L verrouiller, Ctrl+U déverrouiller, Ctrl+↑/↓ volume,
             Ctrl+T envoyer un texte, Ctrl+S capture d'écran, Ctrl+I cadence et fiche de l'iPhone,
             Ctrl+E arbre des éléments (avec WDA),
             Ctrl+Maj+C / Ctrl+Maj+V presse-papiers iPhone → ordinateur / ordinateur → iPhone.
             Un fichier glissé sur la fenêtre est envoyé à l'iPhone.
             Barre de boutons au survol du haut.

Code de l'iPhone : variable IPHONE_CODE, tapée au clavier HID quand iOS le demande au démarrage de WDA
(« Enable UI Automation ») ou au déverrouillage (Ctrl+U). Il n'est écrit nulle part.
"""
import argparse
import base64
import hashlib
import http.cookies
import json
import os
import platform
import queue
import re
import secrets
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from collections import deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

VERSION = "2.1"
VERBEUX = False
SYSTEME = platform.system()  # Darwin, Linux, Windows
MODES_VIDEO = ("wda", "quicktime", "coredevice", "captures")

# Ce que vaut chaque mode, et ce qu'une app de l'iPhone peut en voir (relevé avec l'app Détecteur, iOS 27).
# Commun à tous les modes, dès que l'iPhone est branché et préparé : image développeur visible (/Developer,
# libXCTestBundleInject.dylib), interface USB vers l'ordinateur (anpi0) et tunnels en adresse fd… .
INFOS_MODES = {
    "wda": [
        ("Images/s", "~15 à ~33 selon l'iPhone (une capture d'écran par image)"),
        ("Image max", "pleine résolution, JPEG qualité réglable"),
        ("Systèmes", "macOS, Linux, Windows"),
        ("Il faut", "WDA signé et installé sur l'iPhone, go-ios 1.3+ (tunnel propre, sans sudo)"),
        ("Écran vu enregistré", "non (isCaptured faux)"),
        ("Automatisation vue", "OUI : automatisation d'accessibilité active tant que WDA tourne"),
        ("Touchers vus", "--controle hid : rayon 3 900 pt, force 0 ; --controle wda : rayon réaliste (~20 pt)"),
        ("Clavier vu", "--controle hid : clavier et souris virtuels connectés, touches physiques ; "
                       "--controle wda : rien"),
    ],
    "quicktime": [
        ("Images/s", "~60 (l'iPhone envoie son écran, l'ordinateur l'encode en H.264)"),
        ("Image max", "pleine résolution, H.264"),
        ("Systèmes", "macOS (module Swift), Linux (qvh) ; pas Windows"),
        ("Il faut", "accès Caméra accordé à IosScrcpyCapture (macOS) ; rien sur l'iPhone"),
        ("Écran vu enregistré", "OUI : isCaptured vrai, sortie audio « Capture de système (HDMIOutput) »"),
        ("Automatisation vue", "non"),
        ("Touchers vus", "rayon 3 900 pt, force 0 (doigt HID)"),
        ("Clavier vu", "clavier et souris virtuels connectés, touches physiques"),
        ("Son", "oui, avec --son (AAC 48 kHz stéréo)"),
        ("Attention", "change le mode USB de l'iPhone : macOS peut demander « Autoriser la connexion de "
                      "l'accessoire ? » ; sans réponse, l'iPhone reste bloqué"),
    ],
    "coredevice": [
        ("Images/s", "~30 à ~58 selon l'iPhone (HEVC encodé par l'iPhone)"),
        ("Image max", "pleine résolution ; réduite parfois pendant un mouvement, mosaïque aux glissés très rapides"),
        ("Systèmes", "macOS, Linux, Windows (pare-feu : UDP entrant à ouvrir)"),
        ("Il faut", "iOS 26+ et l'image développeur d'iOS 26+ montée"),
        ("Écran vu enregistré", "OUI : isCaptured vrai ; pastille « recopie » sur les iPhone à encoche"),
        ("Automatisation vue", "non"),
        ("Touchers vus", "rayon 3 900 pt, force 0 (doigt HID)"),
        ("Clavier vu", "clavier et souris virtuels connectés, touches physiques"),
    ],
    "captures": [
        ("Images/s", "~1 (une capture PNG de plusieurs Mo par image)"),
        ("Image max", "pleine résolution, PNG sans perte"),
        ("Systèmes", "macOS, Linux, Windows"),
        ("Il faut", "iOS 17+ et l'image développeur montée"),
        ("Écran vu enregistré", "non (isCaptured faux, aucune capture d'écran signalée)"),
        ("Automatisation vue", "non"),
        ("Touchers vus", "rayon 3 900 pt, force 0 (doigt HID)"),
        ("Clavier vu", "clavier et souris virtuels connectés, touches physiques"),
        ("Attention", "fait chauffer l'iPhone et peut bloquer CoreDevice après un long moment : "
                      "redémarrer l'iPhone le débloque"),
    ],
}


def afficher_modes(seul=None):
    for mode in ([seul] if seul else MODES_VIDEO):
        print(f"\n--video {mode}")
        for cle, valeur in INFOS_MODES[mode]:
            print(f"  {cle:<32} {valeur}")

ARRETS = {signal.SIGINT, signal.SIGTERM}
BLOQUE = hasattr(signal, "pthread_sigmask")

# Le script bloque SIGINT/SIGTERM (un fil dédié les attend) et ses enfants en héritent. Plutôt qu'un
# preexec_fn (risqué quand plusieurs fils lancent des processus), un relais Python les débloque puis
# remplace son image par la vraie commande (même pid).
RELAIS = ("import os, signal, sys; signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGINT, signal.SIGTERM}); "
          "os.execvp(sys.argv[1], sys.argv[1:])")


def lancer(args, **options):
    """subprocess.Popen, l'enfant recevant normalement les signaux d'arrêt (POSIX)."""
    if BLOQUE:
        args = [sys.executable, "-c", RELAIS, *args]
    return subprocess.Popen(args, **options)


def journal(texte):
    """Détail, seulement avec -v."""
    if VERBEUX:
        print(f"[{time.strftime('%H:%M:%S')}] {texte}", flush=True)


def signaler(texte):
    """Erreur ou événement qui compte : toujours écrit, avec l'heure. Les instances de la ferme tournent
    sans -v ; avant, leurs erreurs (flux, doigt, WebSocket, WDA…) ne laissaient aucune trace."""
    print(f"[{time.strftime('%H:%M:%S')}] {texte}", flush=True)


class Echec(Exception):
    """Un démarrage impossible : le message est montré tel quel, puis le programme s'arrête."""


# --------------------------------------------------------------------------- WDA

class WDA:
    """Client minimal de l'API WebDriverAgent."""

    def __init__(self, hote, port):
        self.base = f"http://{hote}:{port}"
        self.sid = None
        self.taille = None  # (largeur, hauteur) en points iOS
        self.densite = 3    # pixels par point
        self.verrou = threading.Lock()  # un ordre à la fois, dans l'ordre

    def _appel(self, methode, chemin, corps=None, delai=30):
        donnees = None if corps is None else json.dumps(corps).encode()
        req = urllib.request.Request(self.base + chemin, data=donnees, method=methode,
                                     headers={"Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=delai) as r:
                return json.loads(r.read() or b"{}")
        except urllib.error.HTTPError as e:
            texte = e.read().decode(errors="replace")
            raise RuntimeError(f"WDA {e.code} sur {chemin} : {texte[:300]}") from None

    def pret(self, delai=3):
        try:
            self._appel("GET", "/status", delai=delai)
            return True
        except Exception:
            return False

    def _ouvrir_session(self):
        if self.sid:
            return self.sid
        rep = self._appel("POST", "/session", {"capabilities": {"alwaysMatch": {}}})
        self.sid = rep.get("sessionId") or rep.get("value", {}).get("sessionId")
        t = self._appel("GET", f"/session/{self.sid}/window/size")["value"]
        self.taille = (t["width"], t["height"])
        try:
            self.densite = self._appel("GET", f"/session/{self.sid}/wda/screen")["value"].get("scale") or 3
        except Exception:
            pass
        return self.sid

    def session(self, methode, chemin, corps=None):
        """Appel dans la session ; si WDA a redémarré, la session est recréée une fois."""
        with self.verrou:
            for essai in (1, 2):
                sid = self._ouvrir_session()
                try:
                    return self._appel(methode, f"/session/{sid}{chemin}", corps)
                except RuntimeError as e:
                    if essai == 2 or "session" not in str(e).lower():
                        raise
                    self.sid = None

    def preparer(self):
        with self.verrou:
            self._ouvrir_session()

    def geste(self, chemin, duree_ms):
        """chemin : [(x, y), ...] en points. Un seul point = toucher (durée = appui)."""
        x0, y0 = chemin[0]
        actions = [{"type": "pointerMove", "duration": 0, "x": x0, "y": y0},
                   {"type": "pointerDown", "button": 0}]
        if len(chemin) == 1:
            actions.append({"type": "pause", "duration": duree_ms})
        else:
            pas = max(10, duree_ms // (len(chemin) - 1))
            for x, y in chemin[1:]:
                actions.append({"type": "pointerMove", "duration": pas, "x": x, "y": y})
        actions.append({"type": "pointerUp", "button": 0})
        self.session("POST", "/actions", {"actions": [{
            "type": "pointer", "id": "doigt",
            "parameters": {"pointerType": "touch"}, "actions": actions}]})

    def taper(self, texte):
        self.session("POST", "/wda/keys", {"value": [texte]})

    def bouton(self, nom):
        if nom == "accueil":
            with self.verrou:
                self._appel("POST", "/wda/homescreen")
        elif nom == "verrouiller":
            self.session("POST", "/wda/lock")
        elif nom == "deverrouiller":
            self.session("POST", "/wda/unlock")
        elif nom in ("volumeUp", "volumeDown"):
            self.session("POST", "/wda/pressButton", {"name": nom})
        elif nom == "apps":  # sans doigt HID : glisser depuis le bas et s'arrêter à mi-hauteur
            l, h = self.taille
            self.geste([(l / 2, h - 2), (l / 2, h * 0.6), (l / 2, h * 0.6)], 900)
        else:
            raise RuntimeError(f"Bouton inconnu : {nom}")

    def reglages_video(self, ips, qualite, echelle):
        self.session("POST", "/appium/settings", {"settings": {
            "mjpegServerFramerate": ips,
            "mjpegServerScreenshotQuality": qualite,
            "mjpegScalingFactor": echelle}})

    def verrouille(self):
        try:
            return bool(self._appel("GET", "/wda/locked", delai=2)["value"])
        except Exception:
            return False

    def nom(self):
        try:
            return self._appel("GET", "/wda/device/info", delai=3)["value"].get("name") or "iPhone"
        except Exception:
            return "iPhone"

    def capture(self):
        return base64.b64decode(self._appel("GET", "/screenshot", delai=30)["value"])

    def touches_code(self):
        """Les touches 0 à 9 de l'écran du code, s'il est affiché : {chiffre: (x, y)} en fractions de l'écran."""
        try:
            ids = [e["ELEMENT"] for e in self.session("POST", "/elements", {
                "using": "class name", "value": "XCUIElementTypeKey"})["value"]]
            if len(ids) < 10 or not self.taille:
                return None
            l, h = self.taille
            touches = {}
            for i in ids:
                nom = self.session("GET", f"/element/{i}/attribute/label")["value"] or ""
                if len(nom) == 1 and nom.isdigit():
                    r = self.session("GET", f"/element/{i}/rect")["value"]
                    touches[nom] = ((r["x"] + r["width"] / 2) / l, (r["y"] + r["height"] / 2) / h)
            return touches if len(touches) == 10 else None
        except Exception:
            return None

    def ecran_eteint(self):
        """Vrai si la capture est toute noire : écran éteint, donc verrouillé sur un iPhone à code (/wda/locked
        répond toujours False sur iOS 27). L'écran verrouillé allumé, lui, montre au moins l'heure."""
        try:
            import io
            from PIL import Image
            return Image.open(io.BytesIO(self.capture())).convert("L").getextrema()[1] < 12
        except Exception:
            return False

    def importer_media(self, chemin):
        """Le fichier dans la pellicule, par PhotoKit (POST /wda/import-media du fork), avec le seul droit d'ajout.
        Un WDA d'origine répond 404 : voir construire.sh."""
        with open(chemin, "rb") as f:
            donnees = base64.b64encode(f.read()).decode()
        nom = os.path.basename(chemin)
        self._appel("POST", "/wda/import-media", {
            "name": nom, "mimeType": TYPES_MEDIAS[os.path.splitext(nom)[1].lower()], "data": donnees}, delai=240)

    def arbre(self, profondeur=8):
        """L'arbre des éléments affichés (type, nom, cadre) : ce que voit une app d'accessibilité.
        La profondeur pèse lourd : sur un iPhone 12 mini, 8 niveaux = 95 éléments en 4,6 s, 10 = 225 en 14 s,
        12 = 362 en 27 s. On attend aussi 0 s que l'écran se stabilise, au lieu des 10 s de WDA.
        « visible » et « accessible » ne sont pas demandés : WDA les calcule élément par élément (test de
        recouvrement à l'écran) et on ne s'en sert pas. Mesuré sur le 12 mini, 8 niveaux : 2,85 s avec, 0,52 s sans."""
        self.session("POST", "/appium/settings", {"settings": {
            "snapshotMaxDepth": profondeur, "customSnapshotTimeout": 120,
            "waitForIdleTimeout": 0, "animationCoolOffTimeout": 0}})
        return self.session("GET", "/source?format=json&excluded_attributes=visible,accessible")["value"]

    def arreter(self):
        """Demande à WDA de se fermer : sans ça, « Automation Running » reste affiché sur l'iPhone."""
        try:
            if self.sid:
                self._appel("DELETE", f"/session/{self.sid}", delai=5)
        except Exception:
            pass
        for methode, chemin in (("POST", "/wda/shutdown"), ("GET", "/wda/shutdown")):
            try:
                self._appel(methode, chemin, delai=5)
                return True
            except Exception:
                continue
        return False

    def lancer_app(self, bundle):
        self.session("POST", "/wda/apps/launch", {"bundleId": bundle})


# --------------------------------------------------------------------------- aides pymobiledevice3

# Début commun des aides : la connexion RSD, par le tunnel natif de macOS ou par une adresse donnée.
CONNEXION_RSD = r'''
import asyncio, base64, json, os, struct, sys, time


async def connecter_rsd(mode, a, b):
    if mode == "natif":
        from pymobiledevice3.remote import native_tunnel
        return await asyncio.wait_for(native_tunnel.establish_native_rsd(serial=a or None), 30)
    from pymobiledevice3.remote.remote_service_discovery import RemoteServiceDiscoveryService
    rsd = RemoteServiceDiscoveryService((a, int(b)))
    await asyncio.wait_for(rsd.connect(), 20)
    return rsd
'''

# Le doigt, le clavier, les boutons, les captures et l'ouverture d'apps, par CoreDevice.
# Ordres JSON sur l'entrée, une ligne chacun ; réponses JSON sur la sortie (« pret {...} » d'abord).
HID_AIDE = CONNEXION_RSD + r'''
from pymobiledevice3.remote.core_device import hid_service as H
from pymobiledevice3.remote.core_device.hid_service import (
    UniversalHIDServiceService, DIGITIZER_SURFACE_MAIN_TOUCHSCREEN,
    TOUCHSCREEN_STATE_CONTACT, TOUCHSCREEN_STATE_RELEASE)

PLEIN, HZ, CLAVIER = 65535, 120.0, 512  # 120 Hz : la cadence d'échantillonnage d'un vrai doigt ; 512 : clavier
AZERTY = sys.argv[4] == "azerty"
BOUTONS = {  # page d'usage, code, durée d'appui (s)
    # Bouton latéral : 0,25 s. À 0,1 s, iOS 27 l'ignore ; à 0,5 s, il y voit un appui long et ouvre Siri (2026-12-09).
    "accueil": (0x0C, 0x40, 0.05), "verrouiller": (0x0C, 0x30, 0.25),
    "volumeUp": (0x0C, 0xE9, 0.05), "volumeDown": (0x0C, 0xEA, 0.05),
}

def dire(**o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()

def table():
    """caractère -> (touche, majuscule). Le HID envoie des POSITIONS de touches :
    c'est la disposition réglée sur l'iPhone qui en fait des caractères."""
    t = {c: ("KEY_" + c.upper(), 0) for c in "abcdefghijklmnopqrstuvwxyz"}
    t.update({c: ("KEY_" + c, 1 if AZERTY else 0) for c in "1234567890"})
    t.update({" ": ("KEY_SPACE", 0), "\n": ("KEY_ENTER", 0), "\t": ("KEY_TAB", 0), "\b": ("KEY_BACKSPACE", 0)})
    # Touches spéciales, codées par la page en caractères de contrôle : Échap, Suppr, flèches.
    t.update({"\x1b": ("KEY_ESC", 0), "\x7f": (0x4C, 0), "\x1c": ("KEY_LEFT", 0), "\x1d": ("KEY_RIGHT", 0),
              "\x1e": ("KEY_UP", 0), "\x1f": ("KEY_DOWN", 0)})
    if AZERTY:  # AZERTY Apple
        t.update({
            "a": ("KEY_Q", 0), "z": ("KEY_W", 0), "q": ("KEY_A", 0), "w": ("KEY_Z", 0), "m": ("KEY_SEMICOLON", 0),
            ",": ("KEY_M", 0), "?": ("KEY_M", 1), ";": ("KEY_COMMA", 0), ".": ("KEY_COMMA", 1),
            ":": ("KEY_DOT", 0), "/": ("KEY_DOT", 1), "=": ("KEY_SLASH", 0), "+": ("KEY_SLASH", 1),
            "&": ("KEY_1", 0), "é": ("KEY_2", 0), '"': ("KEY_3", 0), "'": ("KEY_4", 0), "(": ("KEY_5", 0),
            "§": ("KEY_6", 0), "è": ("KEY_7", 0), "!": ("KEY_8", 0), "ç": ("KEY_9", 0),
            "à": ("KEY_0", 0), ")": ("KEY_MINUS", 0), "-": ("KEY_EQUAL", 0), "_": ("KEY_EQUAL", 1),
            "^": ("KEY_LBRACKET", 0), "$": ("KEY_RBRACKET", 0), "*": ("KEY_BACKSLASH", 0),
            "<": ("KEY_GRAVE", 0), ">": ("KEY_GRAVE", 1), "ù": ("KEY_APOSTROPHE", 0), "%": ("KEY_APOSTROPHE", 1),
            "@": (0x64, 0), "#": (0x64, 1),
        })
    else:
        for c, n, maj in [
            ("-", "KEY_MINUS", 0), ("_", "KEY_MINUS", 1), ("=", "KEY_EQUAL", 0), ("+", "KEY_EQUAL", 1),
            (";", "KEY_SEMICOLON", 0), (":", "KEY_SEMICOLON", 1), ("'", "KEY_APOSTROPHE", 0), ('"', "KEY_APOSTROPHE", 1),
            (",", "KEY_COMMA", 0), (".", "KEY_DOT", 0), ("/", "KEY_SLASH", 0), ("?", "KEY_SLASH", 1),
            ("!", "KEY_1", 1), ("@", "KEY_2", 1), ("#", "KEY_3", 1), ("$", "KEY_4", 1), ("%", "KEY_5", 1),
            ("&", "KEY_7", 1), ("*", "KEY_8", 1), ("(", "KEY_9", 1), (")", "KEY_0", 1),
        ]:
            t[c] = (n, maj)
    for c in "abcdefghijklmnopqrstuvwxyz":
        t[c.upper()] = (t[c][0], 1)
    out = {}
    for c, (n, m) in t.items():
        code = n if isinstance(n, int) else getattr(H, n, None)
        if code is not None:
            out[c] = (code, m)
    return out

class Doigt:
    def __init__(s, hid):
        s.hid, s.x, s.y, s.tenu, s.tache = hid, 0.5, 0.5, False, None

    async def envoyer(s, etat):
        await s.hid.send_touchscreen(etat, int(min(1, max(0, s.x)) * PLEIN), int(min(1, max(0, s.y)) * PLEIN),
                                     service_id=DIGITIZER_SURFACE_MAIN_TOUCHSCREEN)

    async def maintenir(s):
        # iOS veut des rapports « contact » continus tant que le doigt est posé : un toutes les 1/HZ s,
        # calés sur une horloge (pas de dérive ni d'à-coups dus aux attentes d'asyncio).
        debut = prochain = time.monotonic()
        try:
            while s.tenu and time.monotonic() - debut < 90:
                await s.envoyer(TOUCHSCREEN_STATE_CONTACT)
                prochain += 1 / HZ
                attente = prochain - time.monotonic()
                if attente > 0:
                    await asyncio.sleep(attente)
                else:
                    prochain = time.monotonic()
        finally:
            s.tenu = False
            try:
                await s.envoyer(TOUCHSCREEN_STATE_RELEASE)
            except Exception:
                pass

    async def poser(s, x, y):
        await s.lever()
        s.x, s.y, s.tenu = x, y, True
        await s.envoyer(TOUCHSCREEN_STATE_CONTACT)
        s.tache = asyncio.ensure_future(s.maintenir())

    async def lever(s, x=None, y=None):
        if x is not None and y is not None:
            s.x, s.y = x, y
        if s.tenu and s.tache:
            s.tenu = False
            await s.tache
            s.tache = None

    async def glisser(s, x1, y1, x2, y2, ms):
        await s.poser(x1, y1)
        n = max(2, int(ms / 1000 * HZ))
        for i in range(1, n + 1):
            s.x, s.y = x1 + (x2 - x1) * i / n, y1 + (y2 - y1) * i / n
            await asyncio.sleep(ms / 1000 / n)
        await s.lever()

async def taper(hid, texte, touches):
    """Tape le texte ; renvoie les caractères absents de la table (non tapés)."""
    maj = H.KEY_LEFT_SHIFT
    ignores = ""
    for c in texte:
        e = touches.get(c)
        if not e:
            ignores += c
            continue
        code, avec_maj = e
        # Délais réduits le 24/11/2026 (90 ms par lettre → 40 ms, ~25 lettres/s) : la frappe rapide depuis une
        # page prenait du retard. Une touche relâchée reste vue 20 ms : deux lettres pareilles de suite passent.
        if avec_maj:  # la majuscule doit être vue seule avant d'être combinée
            await hid.send_keyboard(CLAVIER, [maj]); await asyncio.sleep(0.015)
            await hid.send_keyboard(CLAVIER, [maj, code]); await asyncio.sleep(0.02)
            await hid.send_keyboard(CLAVIER, [maj]); await asyncio.sleep(0.01)
        else:
            await hid.send_keyboard(CLAVIER, [code]); await asyncio.sleep(0.02)
        await hid.send_keyboard(CLAVIER, []); await asyncio.sleep(0.02)
    return ignores

async def raccourci(hid, lettre):
    """Cmd + une lettre (Cmd+A pour tout sélectionner…), au clavier HID. Un client l'envoie comme le bouton
    « cmd+a » : le service des boutons (Indigo) ne le connaissait pas, d'où une erreur à chaque fois (HTTP 500
    dans des macros, 2026-10-19)."""
    code = getattr(H, f"KEY_{lettre.upper()}")
    cmd = H.KEY_LEFT_GUI
    await hid.send_keyboard(CLAVIER, [cmd]); await asyncio.sleep(0.03)
    await hid.send_keyboard(CLAVIER, [cmd, code]); await asyncio.sleep(0.05)
    await hid.send_keyboard(CLAVIER, [cmd]); await asyncio.sleep(0.03)
    await hid.send_keyboard(CLAVIER, []); await asyncio.sleep(0.03)

class Services:
    """Les services CoreDevice ouverts à la première demande, puis gardés : la liaison est déjà là,
    une action de la fenêtre répond alors tout de suite au lieu d'attendre un nouveau tunnel."""
    def __init__(s, rsd):
        s.rsd, s.boutons, s.ecran, s.apps, s.presse, s.rotation = rsd, None, None, None, None, None

    async def bouton(s, nom):
        if s.boutons is None:
            from pymobiledevice3.remote.core_device.hid_service import IndigoHIDService
            s.boutons = IndigoHIDService(s.rsd); await s.boutons.connect()
        page, code, duree = BOUTONS[nom]
        await s.boutons.send_button(page, code, H.HID_BUTTON_STATE_DOWN)
        await asyncio.sleep(duree)
        await s.boutons.send_button(page, code, H.HID_BUTTON_STATE_UP)

    async def capture(s):
        # Une connexion par capture : le service coupe la sienne après deux ou trois captures.
        from pymobiledevice3.remote.core_device.screen_capture_service import ScreenCaptureService
        ecran = ScreenCaptureService(s.rsd)
        await ecran.connect()
        try:
            return (await asyncio.wait_for(ecran.capture_screenshot(), 20))["image"]
        finally:
            await ecran.close()

    async def presse_papiers(s, texte=None):
        if s.presse is None:
            from pymobiledevice3.remote.core_device.pasteboard_service import PasteboardService
            s.presse = PasteboardService(s.rsd); await s.presse.connect()
        if texte is None:
            return await s.presse.get_text() or ""
        await s.presse.set_text(texte)
        return ""

    async def tourner(s, sens):
        if s.rotation is None:
            from pymobiledevice3.remote.core_device.orientation_service import OrientationService
            s.rotation = OrientationService(s.rsd); await s.rotation.connect()
        r = await s.rotation.rotate("left" if sens == "gauche" else "right")
        return r.get("currentDeviceOrientation")

    async def app(s, bundle):
        if s.apps is None:
            from pymobiledevice3.remote.core_device.app_service import AppServiceService
            s.apps = AppServiceService(s.rsd); await s.apps.connect()
        await s.apps.launch_application(bundle, kill_existing=False)

async def main():
    try:
        rsd = await connecter_rsd(sys.argv[1], sys.argv[2], sys.argv[3])
        if "com.apple.coredevice.hid.universalhidservice" not in rsd.peer_info.get("Services", {}):
            dire(erreur=f"service HID absent (iOS {rsd.product_version}) : il faut l'image développeur de la même "
                        "version d'iOS ; après un redémarrage, macOS monte parfois une image plus ancienne. "
                        "Remonter : pymobiledevice3 mounter umount-personalized, puis mounter auto-mount")
            return
        hid = UniversalHIDServiceService(rsd)
        await hid.connect()
    except Exception as e:
        dire(erreur=f"{type(e).__name__} : {e}")
        return
    doigt, touches, services = Doigt(hid), table(), Services(rsd)
    adresse = getattr(getattr(rsd, "service", None), "address", None) or ("", 0)
    sys.stdout.write("pret " + json.dumps({"adresse": adresse[0], "port": adresse[1],
                                           "ios": rsd.product_version}) + "\n")
    sys.stdout.flush()
    boucle = asyncio.get_running_loop()
    # Les ordres sont lus par un fil à part, qui vide le tuyau en continu et ne garde que le DERNIER mouvement
    # d'une suite (poser, lever et le reste ne sont jamais sautés). Lus un par un par la boucle, ils s'empilaient
    # dès qu'elle était chargée (19 iPhones pilotés ensemble, 120 rapports « doigt posé » par seconde chacun) :
    # le retard grandissait tant qu'on bougeait, puis l'écran rejouait tout.
    import collections, threading
    file, verrou, arrivee = collections.deque(), threading.Lock(), asyncio.Event()

    def lire():
        for ligne in sys.stdin:
            try:
                o = json.loads(ligne)
            except ValueError:
                continue
            o["_t"] = time.monotonic()
            with verrou:
                if o.get("op") == "m" and file and file[-1] and file[-1].get("op") == "m":
                    file[-1] = o
                else:
                    file.append(o)
            boucle.call_soon_threadsafe(arrivee.set)
        with verrou:
            file.append(None)  # le script est parti
        boucle.call_soon_threadsafe(arrivee.set)
    threading.Thread(target=lire, daemon=True).start()
    termine = False
    while not termine:
        await arrivee.wait()
        arrivee.clear()
        while True:
            with verrou:
                o = file.popleft() if file else False
            if o is False:
                break
            if o is None:
                termine = True
                break
            op, ident = o.get("op"), o.get("id")
            debut = time.monotonic()
            try:
                if op == "d":
                    await doigt.poser(o["x"], o["y"])
                elif op == "m":
                    doigt.x, doigt.y = o["x"], o["y"]
                elif op == "u":
                    await doigt.lever(o.get("x"), o.get("y"))
                elif op == "s":
                    await doigt.glisser(o["x1"], o["y1"], o["x2"], o["y2"], o.get("ms", 250))
                elif op == "k":
                    dire(id=ident, ok=True, ignores=await taper(hid, o["texte"], touches))
                    continue
                elif op == "code":
                    code = os.environ.get("IPHONE_CODE", "")
                    if code.isdigit():
                        # Pavé numérique : des chiffres quelle que soit la disposition réglée sur l'iPhone (la
                        # rangée du haut en AZERTY donne « &é"' » sur un iPhone en QWERTY : rien n'était tapé).
                        for c in code:
                            await hid.send_keyboard(CLAVIER, [0x62 if c == "0" else 0x58 + int(c)])
                            await asyncio.sleep(0.03)
                            await hid.send_keyboard(CLAVIER, []); await asyncio.sleep(0.05)
                    else:
                        await taper(hid, code + "\n", touches)
                elif op == "b":
                    if o["nom"].startswith("cmd+"):
                        await raccourci(hid, o["nom"][4:])
                    else:
                        await services.bouton(o["nom"])
                elif op == "shot":
                    dire(id=ident, png=base64.b64encode(await services.capture()).decode())
                elif op == "app":
                    await services.app(o["bundle"])
                elif op == "presse_lire":
                    dire(id=ident, texte=await services.presse_papiers())
                elif op == "presse_ecrire":
                    await services.presse_papiers(o["texte"])
                elif op == "tourner":
                    dire(id=ident, orientation=await services.tourner(o["sens"]))
                if ident is not None and op not in ("shot", "k", "presse_lire", "tourner"):
                    dire(id=ident, ok=True)
                # Un toucher en retard : combien il a attendu son tour, combien d'ordres restaient derrière lui, et
                # combien l'iPhone a mis à l'accepter. Pour savoir où les taps s'empilent (2026-10-20).
                if op in ("d", "u"):
                    fin = time.monotonic()
                    attente, iphone = (debut - o["_t"]) * 1000, (fin - debut) * 1000
                    if attente + iphone > 150:
                        with verrou:
                            derriere = len(file)
                        print(f"lent {op} : attendu {attente:.0f} ms, iPhone {iphone:.0f} ms, {derriere} ordre(s) derrière",
                              file=sys.stderr, flush=True)
            except Exception as e:
                if ident is not None:
                    dire(id=ident, erreur=f"{type(e).__name__} : {e}")
                print(f"erreur {op} : {type(e).__name__} {e}", file=sys.stderr, flush=True)
                # Connexion à l'iPhone coupée (iPhone débranché puis rebranché : nouvelle adresse dans le
                # tunnel) : ce doigt ne servira plus jamais, chaque geste répondait une erreur (HTTP 500 dans
                # un client, 2026-10-19). On s'arrête : l'instance le voit et refait un doigt sur la bonne adresse.
                if type(e).__name__ in ("ConnectionTerminatedError", "ConnectionResetError", "BrokenPipeError",
                                        "ConnectionAbortedError", "IncompleteReadError"):
                    os._exit(3)
    await doigt.lever()

asyncio.run(main())
'''

# La vidéo par CoreDevice : « coredevice » (le serveur de pymobiledevice3, HEVC) ou « captures » (PNG).
VIDEO_AIDE = CONNEXION_RSD + r'''
def dire(**o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()

async def coredevice(rsd, debit, motion_idr):
    from pymobiledevice3.remote.core_device.display_service import DisplayService
    from pymobiledevice3.remote.core_device.screen_stream import ScreenStreamServer
    if "com.apple.coredevice.displayservice" not in rsd.peer_info.get("Services", {}):
        dire(erreur=f"service d'affichage de CoreDevice absent (iOS {rsd.product_version} : il faut iOS 26+ "
                    "et l'image développeur montée : pymobiledevice3 mounter auto-mount)")
        return
    service = DisplayService(rsd)
    await service.connect()
    info = await service.get_media_support_info()
    await service.close()
    if "Primary video display" not in str(info.get("supportedFeaturesDescription", "")):
        dire(erreur=f"pas de flux vidéo CoreDevice sur cet iPhone (iOS {rsd.product_version})")
        return
    # Port 0 : le système en choisit un libre ; on le lit sur le serveur que crée pymobiledevice3.
    ouverts = []
    vrai_start_server = asyncio.start_server
    async def start_server(*a, **k):
        serveur_http = await vrai_start_server(*a, **k)
        # Le serveur HTTP de la page est celui dont le gestionnaire s'appelle _handle_http.
        rappel = a[0] if a else k.get("client_connected_cb")
        ouverts.append((getattr(rappel, "__name__", "") == "_handle_http", serveur_http))
        if ouverts[-1][0]:
            asyncio.start_server = vrai_start_server  # remis dès que le serveur HTTP est ouvert
        return serveur_http
    asyncio.start_server = start_server
    # motion_idr coupé par défaut : forcer une image clef chaque seconde pendant un mouvement peut bloquer
    # l'encodeur de l'iPhone (plafonné vers 6 Mbit/s), d'où des arrêts suivis de retard.
    # max_bitrate_kbps a disparu de pymobiledevice3 récent (débit réglé par l'iPhone) : passé seulement s'il existe.
    import inspect
    options = dict(bind="127.0.0.1", http_port=0, audio_default_on=False, motion_idr=motion_idr)
    if "max_bitrate_kbps" in inspect.signature(ScreenStreamServer.__init__).parameters:
        options["max_bitrate_kbps"] = debit
    serveur = ScreenStreamServer(rsd, **options)
    tache = asyncio.create_task(serveur.serve())
    for _ in range(300):
        if any(http for http, _ in ouverts) or tache.done():
            break
        await asyncio.sleep(0.1)
    asyncio.start_server = vrai_start_server
    serveurs = [srv for http, srv in ouverts if http] or [srv for _, srv in ouverts]
    if not serveurs:
        dire(erreur=f"serveur vidéo CoreDevice : {tache.exception() if tache.done() else 'pas démarré'}")
        return
    dire(ok=True, port=serveurs[0].sockets[0].getsockname()[1], ios=rsd.product_version)
    fin = asyncio.get_running_loop().run_in_executor(None, sys.stdin.read)
    await asyncio.wait([tache, asyncio.ensure_future(fin)], return_when=asyncio.FIRST_COMPLETED)
    tache.cancel()

async def son(rsd):
    """Le son seul, sans ouvrir la vidéo : messages [longueur sur 4 octets][PCM s16 48 kHz stéréo] sur la sortie."""
    from pymobiledevice3.remote.core_device.screen_stream import ScreenStreamServer
    serveur = ScreenStreamServer(rsd, bind="127.0.0.1", http_port=0)
    await serveur._ensure_audio_stream()
    file = asyncio.Queue(maxsize=64)
    serveur._audio_subscribers[file] = None
    dire(ok=True)
    sortie = sys.stdout.buffer
    async def copier():
        while True:
            sortie.write(await file.get()); sortie.flush()
    tache = asyncio.create_task(copier())
    fin = asyncio.get_running_loop().run_in_executor(None, sys.stdin.read)
    await asyncio.wait([tache, asyncio.ensure_future(fin)], return_when=asyncio.FIRST_COMPLETED)
    tache.cancel()

async def captures(rsd, ips):
    from pymobiledevice3.remote.core_device.screen_capture_service import ScreenCaptureService
    dire(ok=True, ios=rsd.product_version)
    sortie = sys.stdout.buffer
    def message(type_, corps):
        sortie.write(struct.pack(">IB", len(corps) + 1, type_) + corps); sortie.flush()
    message(16, json.dumps({"codec": "png"}).encode())
    while True:
        debut = time.time()
        # Une connexion par capture : le service coupe la sienne après deux ou trois captures (~1 s chacune).
        ecran = ScreenCaptureService(rsd)
        await ecran.connect()
        try:
            message(0, (await asyncio.wait_for(ecran.capture_screenshot(), 20))["image"])
        finally:
            await ecran.close()
        await asyncio.sleep(max(0, 1 / ips - (time.time() - debut)))

async def main():
    mode = sys.argv[4]
    try:
        rsd = await connecter_rsd(sys.argv[1], sys.argv[2], sys.argv[3])
    except Exception as e:
        dire(erreur=f"connexion à l'iPhone : {type(e).__name__} : {e}")
        return
    try:
        if mode == "coredevice":
            await coredevice(rsd, int(sys.argv[5]), sys.argv[6] == "1")
        elif mode == "son":
            await son(rsd)
        else:
            await captures(rsd, float(sys.argv[5]))
    except (BrokenPipeError, ConnectionResetError):
        pass
    except Exception as e:
        dire(erreur=f"{type(e).__name__} : {e}")

try:
    asyncio.run(main())
except KeyboardInterrupt:
    pass
'''


# Les outils de supervision (fiche, batterie, journaux, apps, presse-papiers) : une commande par appel,
# résultat en une ligne JSON (le journal, lui, envoie ses lignes au fil de l'eau).
OUTILS_AIDE = CONNEXION_RSD + r'''
def dire(**o):
    sys.stdout.write(json.dumps(o, ensure_ascii=False, default=str) + "\n"); sys.stdout.flush()

async def lockdown(udid):
    from pymobiledevice3.lockdown import create_using_usbmux
    return await create_using_usbmux(serial=udid or None)

async def infos(udid):
    from pymobiledevice3.services.diagnostics import DiagnosticsService
    ld = await lockdown(udid)
    v = ld.all_values
    disque = await ld.get_value(domain="com.apple.disk_usage")
    langue = await ld.get_value(domain="com.apple.international")
    diag = DiagnosticsService(ld)
    batterie = await diag.get_battery() or {}
    wifi = await diag.get_wifi() or {}
    donnees = batterie.get("BatteryData") or {}
    # « Capacité maximale » de Réglages : capacité nominale sur capacité d'origine, plafonnée à 100 %.
    sante = donnees.get("MaximumCapacityPercent")
    if sante is None and donnees.get("DesignCapacity") and donnees.get("NominalChargeCapacity"):
        sante = min(100, round(100 * donnees["NominalChargeCapacity"] / donnees["DesignCapacity"]))
    adaptateur = batterie.get("AdapterDetails") or {}
    operateurs = [c.get("CFBundleIdentifier", "").replace("com.apple.", "") for c in v.get("CarrierBundleInfoArray") or []]
    dire(ok=True, infos={
        "nom": v.get("DeviceName"), "modele": v.get("ProductType"), "ios": f"{v.get('ProductVersion')} ({v.get('BuildVersion')})",
        "serie": v.get("SerialNumber"), "udid": v.get("UniqueDeviceID"),
        "langue": langue.get("Locale"), "fuseau": v.get("TimeZone"),
        "decalage_horloge_s": round(v.get("TimeIntervalSince1970", time.time()) - time.time()),
        "stockage_libre_go": round(disque.get("AmountDataAvailable", 0) / 1e9, 1),
        "stockage_total_go": round(disque.get("TotalDiskCapacity", 0) / 1e9),
        "batterie_pct": batterie.get("CurrentCapacity"), "en_charge": batterie.get("IsCharging"),
        "branche": batterie.get("ExternalConnected"), "chargee": batterie.get("FullyCharged"),
        "sante_pct": sante, "cycles": batterie.get("CycleCount"), "tension_mv": batterie.get("Voltage"),
        "courant_ma": batterie.get("InstantAmperage"), "chargeur_w": adaptateur.get("Watts"),
        "temperature": "non fournie par iOS",
        "wifi_bande": wifi.get("IO80211Band"), "wifi_canal": wifi.get("IO80211Channel"),
        "wifi_largeur_mhz": wifi.get("IO80211ChannelBandwidth"), "wifi_reseau": "masqué par iOS",
        "wifi_mac": v.get("WiFiAddress"), "operateur": ", ".join(o for o in operateurs if o) or None,
        "sim": v.get("SIMStatus", "").replace("kCTSIMSupportSIMStatus", ""),
    })

async def journal(udid, filtre):
    from pymobiledevice3.services.syslog import SyslogService
    ld = await lockdown(udid)
    async for ligne in SyslogService(ld).watch():
        if isinstance(ligne, bytes):
            ligne = ligne.decode(errors="replace")
        if not filtre or filtre.lower() in ligne.lower():
            sys.stdout.write(ligne.rstrip() + "\n"); sys.stdout.flush()

async def redemarrer(udid):
    from pymobiledevice3.services.diagnostics import DiagnosticsService
    await DiagnosticsService(await lockdown(udid)).restart()
    dire(ok=True)

async def apps(udid):
    from pymobiledevice3.services.installation_proxy import InstallationProxyService
    liste = await InstallationProxyService(await lockdown(udid)).get_apps(application_type="User")
    dire(ok=True, apps=sorted(([b, a.get("CFBundleDisplayName") or a.get("CFBundleName") or "", a.get("CFBundleShortVersionString") or ""]
                               for b, a in liste.items()), key=lambda x: x[1].lower()))

async def installer(udid, chemin):
    from pymobiledevice3.services.installation_proxy import InstallationProxyService
    await InstallationProxyService(await lockdown(udid)).install_from_local(chemin)
    dire(ok=True)

async def desinstaller(udid, bundle):
    from pymobiledevice3.services.installation_proxy import InstallationProxyService
    await InstallationProxyService(await lockdown(udid)).uninstall(bundle)
    dire(ok=True)

async def fermer(rsd, udid, bundle):
    from pymobiledevice3.remote.core_device.app_service import AppServiceService
    from pymobiledevice3.services.installation_proxy import InstallationProxyService
    # Les processus ne portent que le chemin de leur exécutable : on le retrouve d'après l'identifiant de l'app.
    apps = await InstallationProxyService(await lockdown(udid)).get_apps(bundle_identifiers=[bundle])
    chemin = (apps.get(bundle) or {}).get("Path")
    if not chemin:
        dire(erreur=f"app introuvable : {bundle}")
        return
    service = AppServiceService(rsd)
    await service.connect()
    tues = 0
    for p in await service.list_processes():
        if chemin.rstrip("/") + "/" in str(p.get("executableURL", "")):
            await service.send_signal_to_process(p["processIdentifier"], 9)
            tues += 1
    dire(ok=True, fermes=tues)

async def tourner(rsd, sens):
    from pymobiledevice3.remote.core_device.orientation_service import OrientationService
    service = OrientationService(rsd)
    await service.connect()
    dire(ok=True, orientation=(await service.rotate("left" if sens == "gauche" else "right")).get("currentDeviceOrientation"))

async def orientation(rsd):
    from pymobiledevice3.remote.core_device.device_info import DeviceInfoService
    service = DeviceInfoService(rsd)
    await service.connect()
    info = await service.get_display_info()
    ecran = (info.get("displays") or [{}])[0]
    mode = ecran.get("currentMode") or {}
    # « size » = l'image que l'iPhone dessine (ce que la vidéo contient) ; « nativeSize » = la dalle, plus petite
    # sur certains modèles (12 mini : 1125×2436 dessinés pour 1080×2340 affichés).
    dire(ok=True, orientation=(info.get("orientation") or {}).get("currentDeviceOrientation"),
         taille=mode.get("size") or ecran.get("nativeSize"), dalle=ecran.get("nativeSize"),
         ips=mode.get("refreshRate"))

async def fichiers(udid, bundle):
    """Le dossier de l'iPhone : celui d'une app (bundle) ou l'espace média partagé (photos, vidéos)."""
    from pymobiledevice3.services.afc import AfcService
    from pymobiledevice3.services.house_arrest import HouseArrestService
    if bundle:
        return await HouseArrestService.create(await lockdown(udid), bundle)
    return AfcService(await lockdown(udid))

async def envoyer(udid, chemin, bundle, dossier):
    import os
    service = await fichiers(udid, bundle)
    nom = os.path.basename(chemin)
    if not dossier:
        media = os.path.splitext(nom)[1].lower() in (".jpg", ".jpeg", ".png", ".heic", ".mov", ".mp4", ".m4v", ".gif")
        dossier = "Documents" if bundle else ("/DCIM/100APPLE" if media else "/Downloads")
    try:
        await service.makedirs(dossier)
    except Exception:
        pass
    distant = f"{dossier}/{nom}"
    poignee = await service.fopen(distant, "w")
    try:
        with open(chemin, "rb") as f:  # par morceaux : un gros fichier ne passe pas par la mémoire
            while True:
                bloc = f.read(1 << 20)
                if not bloc:
                    break
                await service.fwrite(poignee, bloc)
    finally:
        await service.fclose(poignee)
    dire(ok=True, chemin=distant, app=bundle)

async def recuperer(udid, distant, bundle, local):
    import os
    service = await fichiers(udid, bundle)
    cible = local if local and not os.path.isdir(local) else os.path.join(local or ".", os.path.basename(distant))
    octets = 0
    poignee = await service.fopen(distant, "r")
    try:
        with open(cible, "wb") as f:
            while True:
                bloc = await service.fread(poignee, 1 << 20)
                if not bloc:
                    break
                f.write(bloc)
                octets += len(bloc)
    finally:
        await service.fclose(poignee)
    dire(ok=True, chemin=os.path.abspath(cible), octets=octets)

async def lister_fichiers(udid, dossier, bundle):
    service = await fichiers(udid, bundle)
    noms = await service.listdir(dossier or ("Documents" if bundle else "/"))
    details = []
    for nom in sorted(noms)[:400]:
        try:
            info = await service.stat(f"{(dossier or ('Documents' if bundle else '')).rstrip('/')}/{nom}")
            details.append([nom, info.get("st_ifmt") == "S_IFDIR", int(info.get("st_size") or 0)])
        except Exception:
            details.append([nom, False, 0])
    dire(ok=True, fichiers=details)

async def presse_papiers(rsd, texte=None):
    from pymobiledevice3.remote.core_device.pasteboard_service import PasteboardService
    service = PasteboardService(rsd)
    await service.connect()
    if texte is None:
        dire(ok=True, texte=await service.get_text() or "")
    else:
        await service.set_text(texte)
        dire(ok=True)

async def main():
    mode, a, b, commande, udid = sys.argv[1:6]
    arg = sys.argv[6] if len(sys.argv) > 6 else ""
    try:
        if commande == "infos":
            await infos(udid)
        elif commande == "journal":
            await journal(udid, arg)
        elif commande == "redemarrer":
            await redemarrer(udid)
        elif commande == "apps":
            await apps(udid)
        elif commande == "installer":
            await installer(udid, arg)
        elif commande == "desinstaller":
            await desinstaller(udid, arg)
        elif commande == "envoyer":
            chemin, bundle, dossier = json.loads(arg)
            await envoyer(udid, chemin, bundle, dossier)
        elif commande == "recuperer":
            distant, bundle, local = json.loads(arg)
            await recuperer(udid, distant, bundle, local)
        elif commande == "fichiers":
            dossier, bundle = json.loads(arg)
            await lister_fichiers(udid, dossier, bundle)
        else:
            rsd = await connecter_rsd(mode, a, b)
            if commande == "tourner":
                await tourner(rsd, arg)
            elif commande == "orientation":
                await orientation(rsd)
            elif commande == "fermer":
                await fermer(rsd, udid, arg)
            elif commande == "presse_lire":
                await presse_papiers(rsd)
            elif commande == "presse_ecrire":
                await presse_papiers(rsd, sys.stdin.read())
    except (BrokenPipeError, KeyboardInterrupt):
        pass
    except Exception as e:
        dire(erreur=f"{type(e).__name__} : {e}")

asyncio.run(main())
'''


def outil(args, tunnel, commande, arg="", entree=None, delai=120):
    """Lance une commande d'OUTILS_AIDE et rend sa réponse JSON."""
    try:
        r = subprocess.run([args.python_pmd3, "-c", OUTILS_AIDE, *(tunnel or ["natif", "", "0"]), commande,
                            args.udid or "", arg], input=entree, capture_output=True, text=True, timeout=delai)
    except subprocess.TimeoutExpired:
        raise Echec(f"{commande} : l'iPhone ne répond pas") from None
    for ligne in reversed(r.stdout.splitlines()):
        if ligne.startswith("{"):
            reponse = json.loads(ligne)
            if reponse.get("erreur"):
                raise Echec(f"{commande} : {reponse['erreur']}")
            return reponse
    raise Echec(f"{commande} : pas de réponse ({r.stderr.strip()[-300:]})")


ETIQUETTES_INFOS = [
    ("nom", "Nom"), ("modele", "Modèle"), ("ios", "iOS"), ("serie", "Numéro de série"), ("udid", "UDID"),
    ("langue", "Langue"), ("fuseau", "Fuseau horaire"), ("decalage_horloge_s", "Décalage d'horloge (s)"),
    ("stockage_libre_go", "Stockage libre (Go)"), ("stockage_total_go", "Stockage total (Go)"),
    ("batterie_pct", "Batterie (%)"), ("en_charge", "En charge"), ("branche", "Branché"), ("chargee", "Chargée"),
    ("sante_pct", "Capacité maximale (%)"), ("cycles", "Cycles de charge"), ("tension_mv", "Tension (mV)"),
    ("courant_ma", "Courant (mA)"), ("chargeur_w", "Chargeur (W)"), ("temperature", "Température"),
    ("wifi_bande", "Wi-Fi : bande"), ("wifi_canal", "Wi-Fi : canal"), ("wifi_largeur_mhz", "Wi-Fi : largeur (MHz)"),
    ("wifi_reseau", "Wi-Fi : réseau"), ("wifi_mac", "Wi-Fi : adresse"), ("operateur", "Opérateur"), ("sim", "Carte SIM"),
]


def presse_papiers_ordinateur(texte=None):
    """Lit (texte=None) ou écrit le presse-papiers de l'ordinateur."""
    if SYSTEME == "Darwin":
        lire, ecrire = ["pbpaste"], ["pbcopy"]
    elif SYSTEME == "Windows":
        lire, ecrire = ["powershell", "-NoProfile", "-Command", "Get-Clipboard"], ["clip"]
    else:
        lire, ecrire = (["wl-paste", "-n"], ["wl-copy"]) if os.environ.get("WAYLAND_DISPLAY") else \
            (["xclip", "-o", "-selection", "clipboard"], ["xclip", "-selection", "clipboard"])
    if texte is None:
        return subprocess.run(lire, capture_output=True, text=True, timeout=10).stdout
    subprocess.run(ecrire, input=texte, text=True, timeout=10)


def lire_reponse(proc, delai):
    """La première ligne JSON d'une aide (ou None si elle se tait)."""
    resultat = {}

    def lire():
        for ligne in proc.stdout:
            if isinstance(ligne, bytes):
                ligne = ligne.decode(errors="replace")
            ligne = ligne.strip()
            if ligne.startswith("pret "):
                resultat.update(json.loads(ligne[5:]), ok=True)
                return
            if ligne.startswith("{"):
                resultat.update(json.loads(ligne))
                return
    t = threading.Thread(target=lire, daemon=True)
    t.start()
    t.join(delai)
    return resultat or None


class Hid:
    """Le doigt, le clavier et les services CoreDevice, dans un sous-processus pymobiledevice3."""

    def __init__(self, python, tunnel, clavier):
        self.verrou = threading.Lock()
        self.attentes, self.reponses, self.numero = {}, {}, 0
        self.proc = lancer([python, "-c", HID_AIDE, *tunnel, clavier], stdin=subprocess.PIPE,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, bufsize=1, encoding="utf-8")
        threading.Thread(target=self._erreurs, daemon=True).start()
        info = lire_reponse(self.proc, 40)
        if not info or not info.get("ok"):
            self.fermer()
            cause = (info or {}).get("erreur") or "pas de réponse"
            raise Echec(f"Doigt HID impossible : {cause}. pymobiledevice3 installé ? iPhone iOS 17+ branché et "
                        "déverrouillé ? (sous Linux/Windows : « sudo ios tunnel start » lancé)")
        self.info = info
        threading.Thread(target=self._sortie, daemon=True).start()

    def _sortie(self):
        for ligne in self.proc.stdout:
            try:
                o = json.loads(ligne)
            except ValueError:
                continue
            evenement = self.attentes.pop(o.get("id"), None)
            if evenement:  # une réponse que plus personne n'attend est ignorée
                self.reponses[o["id"]] = o
                evenement.set()

    def _erreurs(self):
        for ligne in self.proc.stderr:
            ligne = ligne.rstrip()
            if ligne.startswith(("erreur", "lent")) or VERBEUX:
                print(f"[{time.strftime('%H:%M:%S')}] [doigt] {ligne[:300]}", flush=True)

    def envoyer(self, ordre):
        with self.verrou:
            if self.proc.poll() is not None:
                raise RuntimeError("le doigt HID s'est arrêté")
            self.proc.stdin.write(json.dumps(ordre) + "\n")
            self.proc.stdin.flush()

    def demander(self, ordre, delai=30):
        """Un ordre avec réponse (capture, bouton, app)."""
        with self.verrou:
            self.numero += 1
            ident = self.numero
        evenement = threading.Event()
        self.attentes[ident] = evenement
        self.envoyer(dict(ordre, id=ident))
        if not evenement.wait(delai):
            self.attentes.pop(ident, None)
            self.reponses.pop(ident, None)  # arrivée entre-temps : jetée
            raise RuntimeError("l'iPhone ne répond pas")
        reponse = self.reponses.pop(ident)
        if reponse.get("erreur"):
            raise RuntimeError(reponse["erreur"])
        return reponse

    def fermer(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(3)
        except Exception:
            self.proc.kill()


# --------------------------------------------------------------------------- go-ios

def tailscale_cli():
    """La commande Tailscale de cette machine, ou None."""
    for chemin in (shutil.which("tailscale"), "/Applications/Tailscale.app/Contents/MacOS/Tailscale"):
        if chemin and os.path.exists(chemin):
            return chemin
    return None


def publier_https(port):
    """Publie la page en HTTPS par Tailscale (certificat valide, réservé au réseau Tailscale).

    Un navigateur ne donne son décodeur vidéo qu'aux pages sécurisées : en http sur une adresse IP,
    la vidéo H.264/HEVC ne s'affiche pas. Rend (adresse, port https) ou (None, None)."""
    cli = tailscale_cli()
    if not cli:
        return None, None
    try:
        etat = json.loads(subprocess.run([cli, "status", "--json"], capture_output=True, text=True,
                                         timeout=10).stdout)
        nom = etat["Self"]["DNSName"].rstrip(".")
    except Exception:
        return None, None
    port_https = port + 1000
    commande = [cli, "serve", "--bg", f"--https={port_https}", f"http://127.0.0.1:{port}"]
    for essai in (commande, ["sudo", "-n", *commande]):  # sous Linux, serve demande les droits root
        try:
            if subprocess.run(essai, capture_output=True, text=True, timeout=30).returncode == 0:
                return f"https://{nom}:{port_https}/", port_https
        except Exception:
            continue
    return None, None


def retirer_https(port_https):
    cli = tailscale_cli()
    if not (cli and port_https):
        return
    for essai in ([cli, "serve", f"--https={port_https}", "off"],
                  ["sudo", "-n", cli, "serve", f"--https={port_https}", "off"]):
        try:
            if subprocess.run(essai, capture_output=True, timeout=15).returncode == 0:
                return
        except Exception:
            continue


def adresses_reseau():
    """Les adresses IPv4 de cette machine où joindre la page : réseau local et Tailscale."""
    trouvees = []
    try:  # l'adresse vers l'extérieur, sans rien envoyer
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.connect(("192.0.2.1", 9))
            trouvees.append(s.getsockname()[0])
    except OSError:
        pass
    commande = (["ipconfig"] if SYSTEME == "Windows" else
                ["ip", "-4", "-o", "addr"] if shutil.which("ip") else ["ifconfig"])
    try:
        sortie = subprocess.run(commande, capture_output=True, text=True, timeout=5).stdout
        for adresse in re.findall(r"(\d+\.\d+\.\d+\.\d+)", sortie):
            if adresse.startswith(("127.", "169.254.", "255.")) or adresse.endswith(".255"):
                continue
            if adresse.startswith(("192.168.", "10.", "172.", "100.")) and adresse not in trouvees:
                trouvees.append(adresse)
    except Exception:
        pass
    return trouvees or ["127.0.0.1"]


def version_ios(args):
    """La version d'iOS de l'iPhone, en nombres, ou None si on n'arrive pas à la lire."""
    try:
        sortie = go_ios(args, "info", *udid_arg(args), delai=12)
        ligne = next(l for l in sortie.splitlines() if '"ProductVersion"' in l)
        brut = json.loads(ligne[ligne.index("{"):]).get("ProductVersion", "")
        return tuple(int(n) for n in brut.split(".")) if brut else None
    except Exception:
        return None


def go_ios(args, *commande, delai=15):
    try:
        r = subprocess.run([args.ios, *commande],
                           capture_output=True, text=True, timeout=delai)
        return r.stdout + r.stderr
    except Exception as e:
        return str(e)


def lister_iphones(args):
    """Les iPhones branchés ; les détails demandent l'iPhone déverrouillé et confiant, sinon les seuls UDID."""
    for commande in (("list", "--details"), ("list",)):
        try:
            ligne = next(l for l in go_ios(args, *commande).splitlines() if l.strip().startswith("{"))
            liste = json.loads(ligne).get("deviceList") or []
        except Exception:
            continue
        if liste:
            return [d if isinstance(d, dict) else {"Udid": d} for d in liste]
    return []


def sudo():
    """sudo ne demande le mot de passe que dans un terminal ; hors terminal, seulement s'il n'en faut pas."""
    if sys.stdin.isatty():
        return ["sudo"]
    if subprocess.run(["sudo", "-n", "true"], capture_output=True).returncode == 0:
        return ["sudo", "-n"]
    return None


def relancer_usb(udid):
    """Relance la prise USB de l'iPhone, comme un débranchement-rebranchement (root : sudo)."""
    serie = (udid or "").replace("-", "").upper()
    if SYSTEME != "Windows" and sudo() is None:
        return "sudo demande un mot de passe : lance --relancer-usb depuis un terminal."
    if SYSTEME == "Darwin":
        dossier = os.path.dirname(os.path.abspath(__file__))
        outil = os.path.join(dossier, "bin", "usb-reset")
        if not os.path.exists(outil):
            r = subprocess.run(["cc", "-O2", "-framework", "IOKit", "-framework", "CoreFoundation",
                                os.path.join(dossier, "capture", "usb_reset.c"), "-o", outil],
                               capture_output=True, text=True)
            if r.returncode:
                return f"construction de usb-reset impossible (Xcode installé ?) : {r.stderr[-300:]}"
        r = subprocess.run([*sudo(), outil, serie], capture_output=True, text=True)
        return (r.stdout + r.stderr).strip()
    if SYSTEME == "Linux":  # débrancher puis rebrancher logiquement : /sys/bus/usb/devices/*/authorized
        for appareil in os.listdir("/sys/bus/usb/devices"):
            chemin = os.path.join("/sys/bus/usb/devices", appareil)
            try:
                with open(os.path.join(chemin, "serial")) as f:
                    if f.read().strip().upper() != serie:
                        continue
            except OSError:
                continue
            fichier = os.path.join(chemin, "authorized")
            for valeur in ("0", "1"):
                r = subprocess.run([*sudo(), "tee", fichier], input=valeur, capture_output=True, text=True)
                if r.returncode:
                    return f"échec : {r.stderr.strip()}"
                time.sleep(1)
            return f"relancé : {appareil}"
        return "aucun iPhone avec ce numéro sur l'USB"
    return "relance de la prise USB indisponible sous Windows (débranche et rebranche l'iPhone)"


def trouver_tunnel(args):
    """go-ios, iOS 17+ : adresse et port RSD du tunnel de l'iPhone, d'après « ios tunnel ls »."""
    try:
        ligne = next((l for l in go_ios(args, "tunnel", "ls").splitlines() if l.strip().startswith("[")), "[]")
        tunnels = [t for t in json.loads(ligne) if t.get("rsdPort")]
        for t in tunnels:
            if (args.udid and t.get("udid") == args.udid) or (not args.udid and len(tunnels) == 1):
                return t["address"], t["rsdPort"]
    except Exception:
        pass
    return None


DOSSIER_CONFIG = os.path.join(os.path.expanduser("~"), ".config", "ios-scrcpy")
MEMOIRE = os.path.join(os.path.expanduser("~"), ".config", "ios_scrcpy.json")


def memoire(cle, valeur=None):
    """Petit fichier de préférences : l'app WDA qui a marché pour chaque iPhone."""
    try:
        with open(MEMOIRE) as f:
            donnees = json.load(f)
    except Exception:
        donnees = {}
    if valeur is None:
        return donnees.get(cle)
    donnees[cle] = valeur
    try:
        os.makedirs(os.path.dirname(MEMOIRE), exist_ok=True)
        with open(MEMOIRE, "w") as f:
            json.dump(donnees, f, indent=1)
    except OSError:
        pass


def ipa_wda(args):
    """Le WDA signé à installer sur un iPhone qui ne l'a pas : --ipa-wda, $IOS_SCRCPY_WDA_IPA ou ~/.config/ios-scrcpy/wda.ipa."""
    for chemin in (getattr(args, "ipa_wda", None), os.environ.get("IOS_SCRCPY_WDA_IPA"),
                   os.path.join(DOSSIER_CONFIG, "wda.ipa")):
        if chemin and os.path.isfile(os.path.expanduser(chemin)):
            return os.path.expanduser(chemin)
    return None


def profil_ipa(ipa):
    """Le profil de signature d'une .ipa : (UDID autorisés, tous les appareils ?, date de fin UTC). None si illisible.
    Le profil est un plist signé (CMS) : le XML se lit tel quel au milieu, sans outil d'Apple (marche sous Linux)."""
    import plistlib
    import zipfile
    try:
        with zipfile.ZipFile(ipa) as z:
            nom = next(n for n in z.namelist()
                       if n.startswith("Payload/") and n.count("/") == 2 and n.endswith("/embedded.mobileprovision"))
            brut = z.read(nom)
        profil = plistlib.loads(brut[brut.index(b"<?xml"):brut.index(b"</plist>") + len(b"</plist>")])
        return (set(profil.get("ProvisionedDevices") or []), bool(profil.get("ProvisionsAllDevices")),
                profil.get("ExpirationDate"))
    except Exception:
        return None


def verifier_wda_installe(args):
    """Avant de lancer WDA : s'il manque sur l'iPhone, on l'installe depuis le WDA signé (ipa_wda), après avoir
    vérifié que cet iPhone est dans son profil. Sinon on dit clairement pourquoi, au lieu d'un « WDA ne répond
    pas » 90 s plus tard : iOS refuse d'installer une app signée pour d'autres iPhones."""
    if not args.udid:
        return
    try:
        installes = [b for b, _nom, _v in outil(args, None, "apps", delai=60)["apps"] if b.endswith(".xctrunner")]
    except Echec as e:
        journal(f"liste des apps impossible, WDA lancé sans vérifier : {e}")
        return
    if (args.bundle in installes) if args.bundle else installes:
        return
    ipa = ipa_wda(args)
    if not ipa:
        raise Echec(f"WDA n'est pas installé sur cet iPhone ({args.udid}). Installe un WDA signé pour lui "
                    f"(ios-scrcpy -u {args.udid} --installer WDA.ipa), ou range-le dans "
                    f"{os.path.join(DOSSIER_CONFIG, 'wda.ipa')} pour qu'il s'installe tout seul.")
    profil = profil_ipa(ipa)
    if profil:
        appareils, tous, fin = profil
        if not tous and args.udid not in appareils:
            raise Echec(f"Cet iPhone n'est pas signé : son UDID {args.udid} n'est pas dans le profil de WDA "
                        f"({ipa}, {len(appareils)} iPhones). Inscris-le dans le compte Apple développeur, "
                        f"régénère le profil puis re-signe WDA, et remplace ce fichier.")
        if fin and fin.replace(tzinfo=__import__("datetime").timezone.utc).timestamp() < time.time():
            raise Echec(f"Le profil de signature de WDA a expiré le {fin:%d/%m/%Y} ({ipa}) : re-signe WDA.")
    signaler(f"WDA absent de l'iPhone : installation de {os.path.basename(ipa)}…")
    try:
        outil(args, None, "installer", ipa, delai=600)
    except Echec as e:
        texte = str(e)
        if re.search(r"ApplicationVerificationFailed|provision|0xe8008015|0xe800801c", texte, re.I):
            raise Echec(f"iOS refuse WDA sur cet iPhone ({args.udid}) : il n'est pas dans le profil de signature, "
                        f"ou le profil a expiré. Inscris-le dans le compte Apple développeur puis re-signe WDA. "
                        f"Détail : {texte[-200:]}") from None
        raise
    signaler("WDA installé")
    memoire(f"wda:{args.udid}", "")


def runners_wda(args):
    """Les apps WDA à essayer : --bundle, sinon celle qui a marché la dernière fois, sinon les installées."""
    if args.bundle:
        return [args.bundle]
    connue = memoire(f"wda:{args.udid}")
    if connue:
        return [connue]
    trouves = []
    for ligne in go_ios(args, "apps", "--list", *udid_arg(args)).splitlines():
        morceaux = ligne.split()
        # Le WDA du fork s'affiche « WDA » (com.nunosint.iphonecontrol.wda.xctrunner), celui d'origine « WebDriverAgent… »
        if morceaux and morceaux[0].endswith(".xctrunner") and (
                "WebDriverAgent" in ligne or morceaux[1:2] == ["WDA"] or ".wda." in morceaux[0].lower()):
            trouves.append(morceaux[0])
    return trouves or ["com.facebook.WebDriverAgentRunner.xctrunner"]


def udid_arg(args):
    return [f"--udid={args.udid}"] if args.udid else []


def chemin_journal(args):
    return os.path.join(tempfile.gettempdir(), f"ios_scrcpy_{args.udid or 'iphone'}.log")


def arreter_wda(args, wda):
    """Ferme WDA sur l'iPhone : d'abord poliment, sinon on tue son app (le bandeau « Automation Running »
    reste tant que le testeur XCTest tourne, même après l'arrêt de runwda sur l'ordinateur)."""
    poli = wda.arreter()
    fin = time.time() + 4
    while poli and wda.pret(delai=1) and time.time() < fin:
        time.sleep(0.5)
    if wda.pret(delai=1):
        for bundle in ([args.bundle] if args.bundle else []) + [memoire(f"wda:{args.udid}")]:
            if bundle:
                signaler(f"arrêt de WDA : {go_ios(args, 'kill', bundle, *udid_arg(args), delai=10).strip()[:120]}")
                break


def forwards_orphelins(udid):
    """Les « ios forward » de cet iPhone dont l'instance qui les a lancés n'existe plus (tuée net : ses enfants lui
    survivent). Ils gardent les ports de l'ancienne instance, et la suivante devait en prendre d'autres au hasard
    (22 restes sur la ferme le 2026-10-19). [(pid, port local)]"""
    if not udid or SYSTEME == "Windows":
        return []
    try:
        lignes = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,args="], capture_output=True, text=True,
                                timeout=10).stdout.splitlines()
    except Exception:
        return []
    procs = {}
    for ligne in lignes:
        morceaux = ligne.split(None, 2)
        if len(morceaux) == 3 and morceaux[0].isdigit() and morceaux[1].isdigit():
            procs[int(morceaux[0])] = (int(morceaux[1]), morceaux[2])
    trouves = []
    for pid, (ppid, commande) in procs.items():
        mots = commande.split()
        if "forward" not in mots or f"--udid={udid}" not in mots or not mots[-2].isdigit():
            continue
        parent = procs.get(ppid, (0, ""))[1]
        if "ios_scrcpy" in parent:
            continue  # à une instance vivante : on n'y touche pas
        trouves.append((pid, int(mots[-2])))
    return trouves


def liberer_forwards_orphelins(args):
    """Arrête les « ios forward » orphelins de cet iPhone avant de prendre ses ports. Seulement eux : les testeurs
    WDA (runwda) restés en vie servent justement à retrouver WDA tout de suite après une relance."""
    orphelins = forwards_orphelins(args.udid)
    for pid, _port in orphelins:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
    if orphelins:
        signaler(f"{len(orphelins)} redirection(s) orpheline(s) arrêtée(s) : ports "
                f"{', '.join(str(p) for _, p in orphelins)}")
        fin = time.time() + 3
        while time.time() < fin and any(pid for pid, _ in forwards_orphelins(args.udid)):
            time.sleep(0.2)


def port_libre(prefere):
    """Le port demandé s'il est libre, sinon un autre : un reste d'une session précédente occupant 8100
    empêchait WDA de répondre, sans dire pourquoi."""
    for port in (prefere, 0):
        try:
            with socket.socket() as s:
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                s.bind(("127.0.0.1", port))
                return s.getsockname()[1]
        except OSError:
            continue
    return prefere


def pause_wda(debut):
    """Entre deux « WDA est-il prêt ? ». Chaque question ouvre une session usbmuxd vers le port 8100 de l'iPhone,
    qui échoue tant que WDA démarre. Trop rapprochées (0,3 s, ×19 iPhones qui démarrent ensemble), usbmuxd sature
    et se met à perdre des iPhones (« new session to port 8100 failed: 54 », mesuré le 2026-10-17 sur la ferme) :
    0,5 s les 6 premières secondes, puis 2 s — un démarrage de WDA prend de toute façon une dizaine de secondes."""
    time.sleep(0.5 if time.time() - debut < 6 else 2)


def demarrer_wda(args, wda, procs, hid_pret, local=True):
    """Lance WDA s'il ne répond pas déjà, puis ouvre sa session. Son tunnel est à lui."""
    if not wda.pret():
        if args.ne_pas_lancer or not local:
            raise Echec(f"WDA ne répond pas sur {args.hote}:{args.port_wda}.")
        verifier_wda_installe(args)
        signaler("Lancement de WDA…")
        port_tunnel = tunnel_wda(args, procs)
        args.tunnel_wda_port = port_tunnel  # pour une relance de WDA
        surveiller_code(args, wda, hid_pret)
        lancer_wda(args, port_tunnel, wda, procs)
        debut = time.time()
        fin = debut + 90
        runners = [p for p in procs if "runwda" in p.args]
        while not wda.pret() and time.time() < fin and any(p.poll() is None for p in runners):
            pause_wda(debut)
    if not wda.pret():
        raise Echec(f"WDA ne répond pas (journal : {chemin_journal(args)}).")
    # Un WDA lancé juste avant peut encore répondre en s'arrêtant : quelques essais avant d'abandonner.
    for essai in range(6):
        try:
            wda.preparer()
            return
        except Exception as e:
            if essai == 5:
                raise Echec(f"WDA répond mais la session a échoué : {e}") from None
            wda.sid = None
            time.sleep(2)


def tunnel_wda(args, procs):
    """Un tunnel go-ios à WDA seul, en espace utilisateur : sans sudo, et indépendant d'un tunnel système que
    la recopie QuickTime ou un redémarrage de l'iPhone peuvent rendre muet. Renvoie le port de son agent.

    Sur une ferme, un tunnel chiffré par iPhone coûte cher : --tunnel-port partage celui qui tourne déjà."""
    if args.tunnel_port:
        sortie = go_ios(args, "tunnel", "ls", f"--tunnel-info-port={args.tunnel_port}", delai=10)
        if (args.udid or '"rsdPort"') in sortie:
            return args.tunnel_port
        raise Echec(f"Aucun tunnel pour cet iPhone sur le port {args.tunnel_port} "
                    f"(« ios tunnel start » tourne-t-il ?).")
    port = 0
    for essai in range(20):  # go-ios prend aussi le port suivant pour le tunnel lui-même : deux ports libres
        port = 28200 + secrets.randbelow(3000) * 2
        try:
            for p in (port, port + 1):
                socket.create_server(("127.0.0.1", p)).close()
            break
        except OSError:
            continue
    with open(chemin_journal(args) + ".tunnel", "wb") as fichier:
        # --pair-record-path : l'identité de jumelage (une clé privée) est rangée dans ~/.config/ios-scrcpy
        # au lieu du dossier courant, où go-ios l'écrirait sinon.
        os.makedirs(DOSSIER_CONFIG, exist_ok=True)
        procs.append(lancer([args.ios, "tunnel", "start", "--userspace", f"--tunnel-info-port={port}",
                             f"--pair-record-path={DOSSIER_CONFIG}", *udid_arg(args)],
                            stdout=fichier, stderr=fichier))
    fin = time.time() + 20
    while time.time() < fin:
        if '"rsdPort"' in go_ios(args, "tunnel", "ls", f"--tunnel-info-port={port}", delai=5):
            return port
        time.sleep(0.5)
    raise Echec(f"Tunnel de WDA impossible (go-ios 1.3+ ? journal : {chemin_journal(args)}.tunnel).")


def lancer_wda(args, tunnel, wda, procs):
    """Redirige les ports et lance WDA avec go-ios ; essaie chaque app WDA installée.
    Juste après un branchement, le tunnel peut ne pas encore répondre : 3 tours au plus."""
    with open(chemin_journal(args), "wb") as fichier:  # les enfants gardent leur copie
        _lancer_wda(args, tunnel, wda, procs, fichier)


def _lancer_wda(args, tunnel, wda, procs, fichier):
    adresse = [f"--tunnel-info-port={tunnel}"]
    liberer_forwards_orphelins(args)
    # Les ports locaux : ceux demandés s'ils sont libres, sinon d'autres (et l'adresse de WDA suit).
    args.port_wda = port_libre(args.port_wda)
    args.port_video = port_libre(args.port_video)
    wda.base = f"http://{args.hote}:{args.port_wda}"
    if (args.port_wda, args.port_video) != (8100, 9100):
        journal(f"ports locaux : API {args.port_wda}, vidéo {args.port_video}")
    # Lancé depuis un terminal : groupe à part (comme runwda), le Ctrl+C ne les coupe pas avant que le script ait
    # fermé WDA par cette redirection ; ranger() les arrête ensuite, le gardien si le script meurt. Sous un
    # superviseur (ferme), ils restent dans le groupe : sa relance à froid (kill du groupe) doit les emporter.
    procs.extend(lancer([args.ios, "forward", *udid_arg(args), str(local), str(distant)],
                        stdout=fichier, stderr=fichier, start_new_session=sys.stdin.isatty())
                 for local, distant in ((args.port_wda, 8100), (args.port_video, 9100)))
    # Un WDA laissé en vie par l'instance précédente (--garder-wda) n'était pas visible avant cette redirection :
    # on le cherche maintenant, et on s'y rebranche au lieu de relancer XCTest (~15 s, et l'ancien testeur tué).
    debut = time.time()
    while time.time() - debut < 2:
        if wda.pret(delai=1):
            signaler("WDA tournait déjà sur l'iPhone : on s'y rebranche")
            return
        time.sleep(0.5)
    if not _lancer_runners(args, adresse, wda, procs, fichier):
        print(f"WDA n'a pas démarré (journal : {chemin_journal(args)}).", flush=True)


def _lancer_runners(args, adresse, wda, procs, fichier):
    """Lance runwda avec chaque app WDA installée jusqu'à ce que l'une tienne. True si l'une tourne."""
    bundles = runners_wda(args)
    for tour in range(3):
        for bundle in bundles:
            signaler(f"lancement de WDA : {bundle}")
            runner = lancer([args.ios, "runwda", *udid_arg(args), *adresse, f"--bundleid={bundle}",
                             f"--testrunnerbundleid={bundle}", "--xctestconfig=WebDriverAgentRunner.xctest"],
                            stdout=fichier, stderr=fichier, start_new_session=sys.stdin.isatty())
            procs.append(runner)
            debut = time.time()
            fin = debut + 12
            while time.time() < fin and runner.poll() is None and not wda.pret():
                pause_wda(debut)
            if runner.poll() is None:
                memoire(f"wda:{args.udid}", bundle)
                return True  # il tourne (WDA prêt, ou en attente du code)
            procs.remove(runner)
            signaler(f"{bundle} n'a pas démarré (tour {tour + 1})")
        time.sleep(1.5)
    if memoire(f"wda:{args.udid}") in bundles:
        memoire(f"wda:{args.udid}", "")
    return False


def relancer_wda(args, wda, procs):
    """WDA s'est arrêté en cours de route (app WDA quittée sur l'iPhone, XCTest tué par iOS) : on relance son
    testeur sur le même tunnel et les mêmes redirections de ports, puis on rouvre une session."""
    for p in [p for p in procs if "runwda" in p.args]:
        if p.poll() is None:
            p.terminate()
        procs.remove(p)
    # Un testeur relancé aussitôt après la mort du précédent était tué à son tour ~6 s plus tard (mesuré) :
    # on laisse à iOS le temps de finir de fermer l'ancien.
    time.sleep(2)
    tunnel = getattr(args, "tunnel_wda_port", None) or args.tunnel_port or tunnel_wda(args, procs)
    with open(chemin_journal(args), "ab") as fichier:
        if not _lancer_runners(args, [f"--tunnel-info-port={tunnel}"], wda, procs, fichier):
            raise Echec(f"WDA n'a pas redémarré (journal : {chemin_journal(args)})")
    debut = time.time()
    fin = debut + 25
    runners = [p for p in procs if "runwda" in p.args]
    while not wda.pret() and time.time() < fin and any(p.poll() is None for p in runners):
        pause_wda(debut)
    if not wda.pret():
        raise Echec("WDA ne répond pas après la relance")
    for essai in range(6):
        try:
            wda.sid = None
            wda.preparer()
            return
        except Exception:
            if essai == 5:
                raise
            time.sleep(2)


def surveiller_code(args, wda, hid_pret):
    """WDA autorisé mais encore muet 2,5 s plus tard : l'iPhone attend son code ; tapé au clavier HID.
    Un 2e essai 12 s après le 1er si WDA ne répond toujours pas (code mal saisi, écran pas encore là)."""
    if not os.environ.get("IPHONE_CODE"):
        return
    delais = (2.5, 14.5)  # secondes après « authorized »

    def boucle():
        autorise, essais = None, 0
        while essais < len(delais):
            time.sleep(0.25)
            if wda.pret(delai=0.8):
                return
            if autorise is None:
                try:
                    with open(chemin_journal(args), errors="replace") as f:
                        if '"authorized"' in f.read():
                            autorise = time.time()
                except OSError:
                    pass
                continue
            if time.time() - autorise < delais[essais]:
                continue
            essais += 1
            print("L'iPhone attend son code pour XCTest : saisie au clavier HID…", flush=True)
            attente = time.time() + 20  # le doigt HID peut démarrer après WDA
            while not hid_pret.get("hid") and time.time() < attente:
                time.sleep(0.5)
            hid = hid_pret.get("hid")
            if not hid:
                print("IPHONE_CODE ignoré : pas de doigt HID pour le taper.")
                return
            try:
                hid.envoyer({"op": "code"})
            except Exception as e:
                print(f"Saisie du code impossible : {e}")

    threading.Thread(target=boucle, daemon=True).start()


# --------------------------------------------------------------------------- diffusion de la vidéo

def message(type_, corps):
    """[longueur 4 octets = 1 + n][type][n octets] : 16 = réglages (JSON), 0 = image clef, 1 = delta,
    2 = image clef + décodeur neuf."""
    return struct.pack(">IB", len(corps) + 1, type_) + corps


class Abonne:
    """Une fenêtre (ou l'enregistrement) qui reçoit la vidéo ; repart d'une image clef s'il prend du retard."""

    def __init__(self, diffuseur):
        self.diffuseur = diffuseur
        self.file = deque()
        self.signal = threading.Condition()
        self.attend_clef = True
        self.ferme = False

    def pousser(self, msg, type_):
        with self.signal:
            if type_ in (16, 17, 20):  # réglages du décodeur, du son, messages : toujours gardés
                self.file.append(msg)
            elif type_ == 3:  # son : jeté seulement si la file déborde vraiment
                if len(self.file) < 150:
                    self.file.append(msg)
            elif self.diffuseur.images_seules():  # JPEG/PNG : chaque image est complète, seule la dernière compte
                self.file = deque(m for m in self.file if m[4] == 16)
                self.file.append(msg)
            elif type_ in (0, 2):
                self.attend_clef = False
                self.file.append(msg)
            elif not self.attend_clef:
                # Vider la file oblige à attendre la prochaine image clef : l'écran coupe, puis
                # revient d'un coup. On ne le fait donc qu'en dernier recours, quand le spectateur a
                # vraiment décroché (plusieurs secondes), pas au moindre à-coup.
                if len(self.file) > 300:
                    self.file = deque(m for m in self.file if m[4] in (16, 17))
                    self.attend_clef = True
                    self.diffuseur.demander_clef()
                else:
                    self.file.append(msg)
            self.signal.notify()

    def suivant(self, delai=5):
        with self.signal:
            if not self.file and not self.ferme:
                self.signal.wait(delai)
            return self.file.popleft() if self.file else None

    def fermer(self):
        self.ferme = True
        self.diffuseur.desabonner(self)
        with self.signal:
            self.signal.notify()


class Diffuseur:
    def __init__(self):
        self.config = None
        self.config_son = None
        self.abonnes = set()
        self.verrou = threading.Lock()
        self.sur_clef = None
        self.images = 0
        self.derniere = None  # la dernière image JPEG : servie tout de suite au nouvel arrivant
        self.premiere = threading.Event()
        self.echec = None
        self.sur_reveil = None
        self.dernier_reveil = 0.0
        self.sur_relance = None
        self.derniere_image = 0.0

    def reveiller(self):
        """Un toucher ou une touche vient de partir. Le WDA du fork capture au ralenti un écran immobile (4 i/s) ;
        le doigt HID passe à côté de lui, il faut donc le prévenir pour que l'image suive tout de suite."""
        maintenant = time.time()
        if self.sur_reveil and maintenant - self.dernier_reveil > 0.1:
            self.dernier_reveil = maintenant
            try:
                self.sur_reveil()
            except Exception:
                pass

    def publier(self, type_, corps):
        msg = message(type_, corps)
        if type_ == 16:
            self.config = json.loads(corps)
            self.config_msg = msg
        elif type_ == 17:
            self.config_son = msg
        elif type_ not in (3, 20):
            self.images += 1
            self.derniere_image = time.time()
            if self.images_seules():
                self.derniere = msg
            self.premiere.set()
        with self.verrou:
            abonnes = list(self.abonnes)
        for a in abonnes:
            a.pousser(msg, type_)

    def images_seules(self):
        return bool(self.config) and self.config.get("codec") in ("jpeg", "png")

    def abonner(self):
        a = Abonne(self)
        if self.config:
            a.pousser(self.config_msg, 16)
        if self.config_son:
            a.pousser(self.config_son, 17)
        if self.config and self.config.get("codec") in ("jpeg", "png"):
            a.attend_clef = False
            # WDA n'envoie une image que quand l'écran change : sans ça, un iPhone au repos
            # laisse une fenêtre vide jusqu'au premier mouvement.
            if self.derniere:
                a.pousser(self.derniere, 0)
        with self.verrou:
            self.abonnes.add(a)
        self.demander_clef()
        return a

    def desabonner(self, a):
        with self.verrou:
            self.abonnes.discard(a)

    def demander_clef(self):
        if self.sur_clef:
            try:
                self.sur_clef()
            except Exception:
                pass


def lire_messages(flux, diffuseur):
    """Recopie un flux de messages [longueur][type][données] dans le diffuseur."""
    while True:
        tete = flux.read(5)
        if len(tete) < 5:
            return
        n, type_ = struct.unpack(">IB", tete)
        corps = flux.read(n - 1)
        if len(corps) < n - 1:
            return
        diffuseur.publier(type_, corps)


# --------------------------------------------------------------------------- sources vidéo

def source_wda(args, diffuseur):
    """Le flux MJPEG de WDA, découpé en images JPEG.

    On ne s'y branche que si quelqu'un regarde : tant qu'un client est branché, WDA capture l'écran
    sans arrêt, même immobile. Mesuré sur la ferme : 13 images/s et 16,5 Mbit/s par iPhone que
    personne ne regardait, plus de 300 Mbit/s pour 19 iPhones. Au démarrage on se branche le temps
    d'avoir une première image ; ensuite seulement quand il y a un spectateur, et on se débranche
    quelques secondes après le départ du dernier (un rechargement de page ne coupe donc rien). Le
    spectateur suivant reçoit tout de suite la dernière image gardée, puis le direct."""
    diffuseur.publier(16, json.dumps({"codec": "jpeg"}).encode())
    grace = 5
    prise = {"s": None}

    def reveil():
        if prise["s"]:
            prise["s"].sendall(b"R")
    diffuseur.sur_reveil = reveil

    def regarde():
        return bool(diffuseur.abonnes) or not diffuseur.premiere.is_set()

    # Après un échec (WDA pas encore là, ou relancé), on recule : 0,2 s puis le double jusqu'à 3 s. Chaque essai
    # est une session usbmuxd vers le port 9100 qui échoue ; à 0,2 s fixes et ×19 iPhones, usbmuxd saturait.
    attente = {"s": 0.2}

    def boucle():
        while True:
            if not regarde():
                time.sleep(0.3)
                continue
            s = None
            recu = False
            try:
                s = socket.create_connection((args.hote, args.port_video), timeout=10)
                s.settimeout(1.0)
                s.sendall(b"GET / HTTP/1.1\r\nHost: wda\r\n\r\n")
                prise["s"] = s
                tampon, seul_depuis = b"", None
                while True:
                    if regarde():
                        seul_depuis = None
                    elif seul_depuis is None:
                        seul_depuis = time.time()
                    elif time.time() - seul_depuis > grace:
                        break  # plus personne : en se débranchant, WDA cesse de capturer
                    try:
                        bloc = s.recv(262144)
                    except socket.timeout:
                        continue
                    if not bloc:
                        break
                    recu = True
                    attente["s"] = 0.2
                    tampon += bloc
                    while True:
                        a = tampon.find(b"\xff\xd8")
                        b = tampon.find(b"\xff\xd9", a + 2) if a >= 0 else -1
                        if a < 0 or b < 0:
                            # Un \xff\xd8 peut être coupé entre deux paquets : on garde le dernier octet.
                            tampon = tampon[a:] if a >= 0 else tampon[-1:]
                            break
                        diffuseur.publier(0, tampon[a:b + 2])
                        tampon = tampon[b + 2:]
            except OSError as e:
                if attente["s"] == 0.2:  # le premier échec seulement : la suite irait inonder le journal
                    signaler(f"flux WDA : {e}")
            finally:
                prise["s"] = None
                if s:
                    try:
                        s.close()
                    except OSError:
                        pass
            if not recu:  # rien reçu (refus, ou connexion refermée aussitôt) : on recule
                attente["s"] = min(attente["s"] * 2, 3)
            time.sleep(attente["s"])

    threading.Thread(target=boucle, daemon=True).start()


# --------------------------------------------------------------------------- H.264 : en-tête sans réserve d'images

class _LecteurBits:
    def __init__(self, d): self.d, self.p = d, 0
    def u(self, n):
        v = 0
        for _ in range(n):
            v = (v << 1) | ((self.d[self.p >> 3] >> (7 - (self.p & 7))) & 1); self.p += 1
        return v
    def ue(self):
        z = 0
        while self.u(1) == 0: z += 1
        return (1 << z) - 1 + self.u(z)
    def se(self):
        k = self.ue(); return (k + 1) // 2 if k & 1 else -(k // 2)

class _EcrivainBits:
    def __init__(self): self.bits = []
    def u(self, n, v): self.bits += [(v >> (n - 1 - i)) & 1 for i in range(n)]
    def ue(self, v):
        v += 1; n = v.bit_length(); self.u(n - 1, 0); self.u(n, v)
    def octets(self):
        b = self.bits + [1]; b += [0] * (-len(b) % 8)
        return bytes(int("".join(map(str, b[i:i + 8])), 2) for i in range(0, len(b), 8))

def _rbsp(nal):
    out, zeros = bytearray(), 0
    for x in nal:
        if zeros >= 2 and x == 3: zeros = 0; continue
        out.append(x); zeros = zeros + 1 if x == 0 else 0
    return bytes(out)

def _ebsp(rbsp):
    out, zeros = bytearray(), 0
    for x in rbsp:
        if zeros >= 2 and x <= 3: out.append(3); zeros = 0
        out.append(x); zeros = zeros + 1 if x == 0 else 0
    return bytes(out)

def _hrd(l):
    n = l.ue() + 1; l.u(4); l.u(4)
    for _ in range(n): l.ue(); l.ue(); l.u(1)
    l.u(20)

def sps_sans_reordre(nal):
    """SPS H.264 (en-tête NAL compris) -> le même, annonçant 0 image réordonnée et une réserve d'une image
    (VUI bitstream_restriction). Sans cette mention, le décodeur garde la réserve maximale de la norme pour
    la taille de l'image (jusqu'à 16 images, ~500 ms à 30 i/s) avant de rendre quoi que ce soit."""
    d = _rbsp(nal[1:])
    l = _LecteurBits(d)
    profil = l.u(8); l.u(16); l.ue()
    if profil in (100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135):
        chroma = l.ue()
        if chroma == 3: l.u(1)
        l.ue(); l.ue(); l.u(1)
        if l.u(1):
            for i in range(8 if chroma != 3 else 12):
                if l.u(1):
                    taille, dernier, suivant = (16 if i < 6 else 64), 8, 8
                    for _ in range(taille):
                        if suivant: suivant = (dernier + l.se() + 256) % 256
                        dernier = suivant or dernier
    l.ue()
    poc = l.ue()
    if poc == 0: l.ue()
    elif poc == 1:
        l.u(1); l.se(); l.se()
        for _ in range(l.ue()): l.se()
    refs = l.ue(); l.u(1); l.ue(); l.ue()
    if not l.u(1): l.u(1)
    l.u(1)
    if l.u(1): l.ue(); l.ue(); l.ue(); l.ue()
    avant_vui = l.p
    vui = l.u(1)
    if vui:
        if l.u(1) and l.u(8) == 255: l.u(32)
        if l.u(1): l.u(1)
        if l.u(1):
            l.u(4)
            if l.u(1): l.u(24)
        if l.u(1): l.ue(); l.ue()
        if l.u(1): l.u(65)
        nal_hrd = l.u(1)
        if nal_hrd: _hrd(l)
        vcl_hrd = l.u(1)
        if vcl_hrd: _hrd(l)
        if nal_hrd or vcl_hrd: l.u(1)
        l.u(1)
        coupe = l.p          # juste avant bitstream_restriction_flag
    e = _EcrivainBits()
    r = _LecteurBits(d)
    if vui:
        e.u(coupe, r.u(coupe))
    else:
        e.u(avant_vui, r.u(avant_vui))
        e.u(1, 1)            # vui_parameters_present_flag
        # aspect, overscan, signal vidéo, chroma, timing, HRD NAL, HRD VCL, pic_struct : tous absents
        e.u(8, 0)
    e.u(1, 1)                # bitstream_restriction_flag
    e.u(1, 1)                # motion_vectors_over_pic_boundaries_flag
    e.ue(2); e.ue(1); e.ue(16); e.ue(16)
    e.ue(0)                  # max_num_reorder_frames
    e.ue(max(1, refs))       # max_dec_frame_buffering
    return nal[:1] + _ebsp(e.octets())


def annexb_sans_reordre(image, cache):
    """Image Annex B (codes de départ sur 4 octets, comme WDA les écrit) : son SPS réécrit par sps_sans_reordre."""
    morceaux = image.split(b"\x00\x00\x00\x01")
    for i, nal in enumerate(morceaux):
        if nal and nal[0] & 0x1F == 7:
            if nal not in cache:
                try:
                    cache[nal] = sps_sans_reordre(nal)
                except Exception as e:  # SPS inattendu : on le laisse tel quel plutôt que de couper la vidéo
                    signaler(f"SPS non réécrit : {e}")
                    cache[nal] = nal
            morceaux[i] = cache[nal]
    return b"\x00\x00\x00\x01".join(morceaux)


def source_wda_h264(args, diffuseur, echelle):
    """Le H.264 du WDA du fork (GET /h264 sur le port vidéo) : les captures de WDA passent par l'encodeur
    matériel de l'iPhone, comme scrcpy sur Android. Un écran qui bouge coûte quelques Mbit/s au lieu de 40 à 76
    en MJPEG, un écran immobile presque rien. WDA envoie déjà des messages [taille][type][données] au format
    du diffuseur (16 = codec, 0 = image-clé, 1 = image). Branché seulement quand quelqu'un regarde, comme
    source_wda ; « K » sur la même connexion demande une image-clé."""
    debit = int((args.debit or 6) * 1_000_000)
    grace = 5
    prise = {"s": None}
    sps_cache = {}
    # Vignette (aucune page ne regarde en grand) : image plus petite et débit plus bas. Une page qui
    # affiche 19 iPhones décode 19 flux ; en pleine résolution (1124×2436) c'est ~780 Mpixels/s à
    # 15 i/s, au-delà du décodeur vidéo d'un Mac. La bascule rebranche le flux de WDA avec les
    # nouveaux réglages (nouvelle image-clé, ~0,2 s).
    mode = {"vignette": False, "bascule": False}
    vignette_echelle = args.echelle_cache or echelle
    vignette_debit = int((args.debit_cache or args.debit or 6) * 1_000_000)

    def clef():
        s = prise["s"]
        if s:
            try:
                s.sendall(b"K")
            except OSError:
                pass
    diffuseur.sur_clef = clef

    def reveil():
        if prise["s"]:
            prise["s"].sendall(b"R")
    diffuseur.sur_reveil = reveil

    def regarde():
        return bool(diffuseur.abonnes) or not diffuseur.premiere.is_set()

    # Après un échec (WDA pas encore là, ou relancé), on recule : 0,2 s puis le double jusqu'à 3 s. Chaque essai
    # est une session usbmuxd vers le port 9100 qui échoue ; à 0,2 s fixes et ×19 iPhones, usbmuxd saturait.
    attente = {"s": 0.2}

    def boucle():
        while True:
            if not regarde():
                time.sleep(0.3)
                continue
            s = None
            recu = False
            try:
                s = socket.create_connection((args.hote, args.port_video), timeout=10)
                d, e = (vignette_debit, vignette_echelle) if mode["vignette"] else (debit, echelle)
                s.sendall(f"GET /h264?debit={d}&echelle={e} HTTP/1.1\r\nHost: wda\r\n\r\n".encode())
                s.settimeout(1.0)
                tampon, entete, seul_depuis = b"", False, None
                while True:
                    if regarde():
                        seul_depuis = None
                    elif seul_depuis is None:
                        seul_depuis = time.time()
                    elif time.time() - seul_depuis > grace:
                        break  # plus personne : WDA rend son encodeur et cesse de capturer
                    try:
                        bloc = s.recv(262144)
                    except socket.timeout:
                        continue
                    if not bloc:
                        break
                    recu = True
                    attente["s"] = 0.2
                    tampon += bloc
                    if not entete:
                        i = tampon.find(b"\r\n\r\n")
                        if i < 0:
                            continue
                        if b"multipart" in tampon[:i]:
                            raise Echec("Ce WDA ne sait pas faire de H.264 (c'est le WDA standard, pas le fork) : "
                                        "installe le fork ou lance sans --h264.")
                        tampon, entete = tampon[i + 4:], True
                        prise["s"] = s
                    while len(tampon) >= 5:
                        n, type_ = struct.unpack(">IB", tampon[:5])
                        if len(tampon) < 4 + n:
                            break
                        corps = tampon[5:4 + n]
                        if type_ == 0:
                            # Sans cette réécriture, le décodeur du navigateur garde jusqu'à 16 images en
                            # réserve : 300 à 500 ms de retard mesurés, et les dernières images d'un geste
                            # n'apparaissaient qu'au geste suivant.
                            corps = annexb_sans_reordre(corps, sps_cache)
                        diffuseur.publier(type_, corps)
                        tampon = tampon[4 + n:]
            except Echec as e:
                diffuseur.echec = str(e)
                journal(str(e))
                return
            except OSError as e:
                if attente["s"] == 0.2:  # le premier échec seulement : la suite irait inonder le journal
                    signaler(f"flux H.264 de WDA : {e}")
            finally:
                prise["s"] = None
                if s:
                    try:
                        s.close()
                    except OSError:
                        pass
            if mode["bascule"]:
                mode["bascule"] = False  # rebranchement voulu : tout de suite
            else:
                if not recu:  # rien reçu (refus, ou connexion refermée aussitôt) : on recule
                    attente["s"] = min(attente["s"] * 2, 3)
                time.sleep(attente["s"])

    threading.Thread(target=boucle, daemon=True).start()

    def basculer(vignette):
        if vignette == mode["vignette"]:
            return
        mode["vignette"] = vignette
        if (vignette_echelle, vignette_debit) == (echelle, debit):
            return
        s = prise["s"]
        if s:
            mode["bascule"] = True
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
    return basculer


# La recopie change le mode USB de l'iPhone : macOS le prend pour un nouvel accessoire et peut attendre un accord.
ACCESSOIRE_MACOS = ("Si macOS affiche « Autoriser la connexion de l'accessoire ? », clique sur Autoriser : sans "
                    "réponse, l'iPhone reste bloqué. Pour ne plus avoir la question : Réglages Système › "
                    "Confidentialité et sécurité › Autoriser la connexion des accessoires › Automatiquement si "
                    "déverrouillé.")


def chemin_app_capture():
    return os.path.join(os.path.dirname(os.path.abspath(__file__)), "bin", "IosScrcpyCapture.app")


def activer_recopie(args):
    """macOS reste parfois sans la configuration USB « recopie d'écran » (après un redémarrage de l'iPhone) :
    on la redemande nous-mêmes, comme macOS le fait. Sans droits administrateur, on laisse faire."""
    dossier = os.path.dirname(os.path.abspath(__file__))
    outil_usb = os.path.join(dossier, "bin", "usb-config")
    if not os.path.exists(outil_usb):
        r = subprocess.run(["cc", "-O2", "-framework", "IOKit", "-framework", "CoreFoundation",
                            os.path.join(dossier, "capture", "usb_config.c"), "-o", outil_usb], capture_output=True)
        if r.returncode:
            return
    prefixe = sudo()
    if not prefixe:
        return
    serie = (args.udid or "").replace("-", "")
    print("L'iPhone ne propose pas la recopie d'écran : droits administrateur demandés pour la réactiver "
          f"({outil_usb}). Sans mot de passe, lance plutôt --video coredevice ou --video wda.", flush=True)
    subprocess.run([*prefixe, outil_usb, "--activer-recopie", serie], capture_output=True, timeout=60)
    time.sleep(3)


def source_quicktime_macos(args, diffuseur, procs, pids, reessai=False):
    """Le module Swift : recopie QuickTime (AVFoundation) réencodée en H.264 par le Mac."""
    app = chemin_app_capture()
    if not os.path.isdir(app):
        print("Construction du module de capture QuickTime (une seule fois)…", flush=True)
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "capture", "construire.sh")
        r = subprocess.run(["sh", script], capture_output=True, text=True)
        if r.returncode != 0 or not os.path.isdir(app):
            raise Echec(f"Construction du module QuickTime impossible (Xcode installé ?) : {r.stderr[-400:]}")
    ecoute = socket.socket()
    ecoute.bind(("127.0.0.1", 0))
    ecoute.listen(1)
    reglages = ["--port", str(ecoute.getsockname()[1]), "--ips", str(args.ips), "--debit", str(args.debit or 20)]
    if args.son:
        reglages.append("--son")
    if args.udid:
        reglages += ["--udid", args.udid]
    if args.max_taille:
        reglages += ["--taille", str(args.max_taille)]
    else:
        reglages += ["--echelle", str(args.echelle or 100)]
    subprocess.run(["open", "-n", "-g", app, "--args", *reglages])
    ecoute.settimeout(120)  # la première fois, macOS demande l'accès Caméra
    try:
        prise, _ = ecoute.accept()
    except socket.timeout:
        raise Echec("Le module de capture QuickTime n'a pas répondu.") from None
    finally:
        ecoute.close()
    prise.settimeout(60)
    prise.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    flux = prise.makefile("rb")
    try:
        tete = json.loads(flux.readline() or b"{}")
    except (socket.timeout, ValueError):
        tete = {}
    if tete.get("erreur", "").startswith("écran de l'iPhone introuvable"):
        # L'iPhone n'expose pas (encore) sa configuration « recopie d'écran » : on la redemande et on réessaie.
        signaler("recopie QuickTime absente : activation de la configuration USB")
        prise.close()
        activer_recopie(args)
        if reessai:
            raise Echec(f"Capture QuickTime : {tete['erreur']}.\n{ACCESSOIRE_MACOS}")
        return source_quicktime_macos(args, diffuseur, procs, pids, reessai=True)
    if not tete.get("ok"):
        raise Echec(f"Capture QuickTime : {tete.get('erreur', 'pas de réponse')}.\n{ACCESSOIRE_MACOS}")
    prise.settimeout(None)
    pids.append(int(tete["pid"]))
    diffuseur.sur_clef = lambda: prise.sendall(b"K")
    threading.Thread(target=lire_messages, args=(flux, diffuseur), daemon=True).start()


def decouper_annexb(diffuseur, flux):
    """H.264 Annex B brut (qvh) -> une image par message. Une image peut tenir en plusieurs tranches : elle est
    publiée quand la suivante commence (tranche avec first_mb_in_slice == 0, ou AUD, SPS, PPS), et la dernière
    quand le flux s'arrête. Sans AUD dans le flux, cela ajoute une image de retard (~16 ms à 60 i/s)."""
    diffuseur.publier(16, json.dumps({"codec": "avc1.640033"}).encode())
    etat = {"image": b"", "tranches": False, "clef": False, "config": False}

    def publier_image():
        if etat["tranches"] and etat["config"]:
            diffuseur.publier(0 if etat["clef"] else 1, etat["image"])
        etat.update(image=b"", tranches=False, clef=False)

    def traiter_nal(nal):
        if not nal.strip(b"\x00"):
            return
        i = nal.find(b"\x00\x00\x01") + 3
        if i >= len(nal):
            return
        type_nal = nal[i] & 0x1F
        # first_mb_in_slice est le 1er champ (ue(v)) de l'en-tête de tranche : il vaut 0 si son 1er bit est 1.
        nouvelle = type_nal in (7, 8, 9) or (type_nal in (1, 5) and i + 1 < len(nal) and nal[i + 1] & 0x80)
        if nouvelle and etat["tranches"]:
            publier_image()
        if type_nal == 7 and not etat["config"] and len(nal) >= i + 4:  # SPS : profil et niveau du décodeur
            diffuseur.publier(16, json.dumps({"codec": "avc1.%02x%02x%02x" % tuple(nal[i + 1:i + 4])}).encode())
            etat["config"] = True
        etat["image"] += nal if nal.startswith(b"\x00\x00\x00\x01") else b"\x00" + nal
        if type_nal in (1, 5):
            etat["tranches"] = True
            etat["clef"] = etat["clef"] or type_nal == 5

    tampon = b""
    while True:
        bloc = flux.read(65536)
        if not bloc:
            traiter_nal(tampon)  # le dernier NAL n'est suivi d'aucun code de début
            publier_image()
            return
        tampon += bloc
        while True:
            # On cherche APRÈS le code de début courant : partir de 1 retombait dessus (le code sur 4 octets
            # contient celui sur 3) et le découpage tournait en rond.
            suivant = tampon.find(b"\x00\x00\x01", 3)
            if suivant < 0:
                break
            if tampon[suivant - 1:suivant] == b"\x00":
                suivant -= 1
            nal, tampon = tampon[:suivant], tampon[suivant:]
            traiter_nal(nal)


# Les dossiers de travail (tube de qvh, journaux) : supprimés à la fermeture.
DOSSIERS_TEMPORAIRES = []


def source_quicktime_linux(args, diffuseur, procs):
    """qvh (quicktime_video_hack) : la même recopie USB, lue par libusb, H.264 vers un tube nommé."""
    qvh = args.qvh or shutil.which("qvh")
    if not qvh:
        raise Echec("Mode quicktime sous Linux : qvh introuvable (github.com/danielpaulus/quicktime_video_hack, "
                    "puis --qvh /chemin/qvh ; accès USB root ou règle udev).")
    dossier = tempfile.mkdtemp(prefix="ios_scrcpy_")
    DOSSIERS_TEMPORAIRES.append(dossier)
    tube = os.path.join(dossier, "video.h264")
    os.mkfifo(tube)
    udid = ["--udid=" + args.udid.replace("-", "")] if args.udid else []
    chemin_qvh = os.path.join(dossier, "qvh.log")
    with open(chemin_qvh, "wb") as journal_qvh:
        procs.append(lancer([qvh, "record", tube, os.path.join(dossier, "son.wav"), *udid],
                            stdout=journal_qvh, stderr=journal_qvh))
    resultat = {}

    def ouvrir():
        try:
            resultat["flux"] = open(tube, "rb")
        except OSError as e:
            resultat["erreur"] = e
    t = threading.Thread(target=ouvrir, daemon=True)
    t.start()
    t.join(30)
    if "flux" not in resultat:
        raise Echec(f"qvh n'a rien envoyé (journal : {chemin_qvh}).")
    threading.Thread(target=decouper_annexb, args=(diffuseur, resultat["flux"]), daemon=True).start()


def source_coredevice(args, tunnel, diffuseur, procs):
    """Le serveur vidéo CoreDevice de pymobiledevice3, relayé tel quel."""
    debit = int((args.debit or 60) * 1000)
    proc = lancer([args.python_pmd3, "-c", VIDEO_AIDE, *tunnel, "coredevice", str(debit), str(int(args.motion_idr))],
                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=None if VERBEUX else subprocess.DEVNULL)
    procs.append(proc)
    info = lire_reponse(proc, 40)
    if not info or not info.get("ok"):
        raise Echec(f"Vidéo CoreDevice : {(info or {}).get('erreur', 'pas de réponse')}")
    base = f"http://127.0.0.1:{info['port']}"
    codec = None
    fin = time.time() + 30
    while time.time() < fin and not codec:
        try:
            with urllib.request.urlopen(base + "/codec", timeout=10) as r:
                codec = json.loads(r.read())
        except Exception:
            time.sleep(0.5)
    if not codec or not codec.get("codec"):
        raise Echec("Vidéo CoreDevice : l'iPhone n'envoie pas d'image (service occupé ? réessaie dans une minute).")
    diffuseur.publier(16, json.dumps({"codec": codec["codec"].strip(), "description": codec.get("description")}).encode())

    def pli():
        try:
            urllib.request.urlopen(urllib.request.Request(base + "/pli", data=b"", method="POST"), timeout=3).close()
        except Exception:
            pass
    diffuseur.sur_clef = lambda: threading.Thread(target=pli, daemon=True).start()

    def relance():  # la recopie repart sur l'iPhone ; la nouvelle image clef arrive par le flux déjà ouvert
        urllib.request.urlopen(urllib.request.Request(base + "/restart", data=b"", method="POST"), timeout=10).close()
    diffuseur.sur_relance = relance

    def boucle():
        while proc.poll() is None:
            try:
                with urllib.request.urlopen(base + "/stream.bin", timeout=30) as r:
                    lire_messages(r, diffuseur)
            except Exception as e:
                signaler(f"flux CoreDevice : {e}")
            time.sleep(0.5)
    threading.Thread(target=boucle, daemon=True).start()
    return base


def source_captures(args, tunnel, diffuseur, procs):
    """Des captures d'écran CoreDevice à la chaîne (PNG)."""
    proc = lancer([args.python_pmd3, "-c", VIDEO_AIDE, *tunnel, "captures", str(args.ips)],
                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=None if VERBEUX else subprocess.DEVNULL)
    procs.append(proc)
    info = lire_reponse(proc, 40)
    if not info or not info.get("ok"):
        raise Echec(f"Captures CoreDevice : {(info or {}).get('erreur', 'pas de réponse')}")
    threading.Thread(target=lire_messages, args=(proc.stdout, diffuseur), daemon=True).start()


# --------------------------------------------------------------------------- son, activité, mode maître

class Son:
    """Le son de l'iPhone pour la page, à la demande : CoreDevice le donne sans passer par ses haut-parleurs, il
    s'entend donc même volume à zéro. `ouvrir` rend (lire(n), fermer). Sans auditeur depuis ATTENTE s, la liaison
    est coupée ; muette SILENCE s (l'iPhone envoie du silence en continu quand rien ne joue), elle est refaite."""
    ATTENTE = 30
    SILENCE = 4

    def __init__(self, ouvrir):
        self.ouvrir = ouvrir
        self.abonnes = set()
        self.verrou = threading.Lock()
        self.fil = None
        self.dernier_auditeur = 0.0

    def abonner(self):
        file = queue.Queue(maxsize=50)
        with self.verrou:
            self.abonnes.add(file)
            if not self.fil or not self.fil.is_alive():
                self.fil = threading.Thread(target=self._boucle, daemon=True)
                self.fil.start()
        return file

    def desabonner(self, file):
        with self.verrou:
            self.abonnes.discard(file)
            self.dernier_auditeur = time.time()

    def _pousser(self, msg):
        with self.verrou:
            abonnes = list(self.abonnes)
        for file in abonnes:
            try:
                file.put_nowait(msg)
            except queue.Full:  # une page en retard perd du son plutôt que d'en accumuler
                pass

    def _ecoutee(self):
        with self.verrou:
            return bool(self.abonnes) or time.time() - self.dernier_auditeur < self.ATTENTE

    def _boucle(self):
        while self._ecoutee():
            fermer = None
            try:
                lire, fermer = self.ouvrir()
                while self._ecoutee():
                    tete = lire(4)
                    corps = lire(struct.unpack(">I", tete)[0])
                    self._pousser(tete + corps)
            except Exception as e:
                signaler(f"son : {type(e).__name__} {e}")
                time.sleep(1)
            finally:
                if fermer:
                    fermer()


def lecture_exacte(lire_morceau):
    """lire(n) qui rend exactement n octets, à partir d'une lecture qui peut en rendre moins."""
    def lire(n):
        tampon = b""
        while len(tampon) < n:
            morceau = lire_morceau(n - len(tampon))
            if not morceau:
                raise EOFError("liaison du son fermée")
            tampon += morceau
        return tampon
    return lire


def son_par_serveur(base):
    """Le son du serveur vidéo CoreDevice déjà ouvert."""
    def ouvrir():
        r = urllib.request.urlopen(base + "/audio.bin", timeout=Son.SILENCE)
        return lecture_exacte(r.read), r.close
    return ouvrir


def son_par_aide(args, etat):
    """Le son d'une aide à part, quand la vidéo vient d'ailleurs (WDA, captures)."""
    def ouvrir():
        proc = lancer([args.python_pmd3, "-c", VIDEO_AIDE, *etat["tunnel"], "son"], stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, stderr=None if VERBEUX else subprocess.DEVNULL)
        info = lire_reponse(proc, 30)
        if not info or not info.get("ok"):
            proc.kill()
            raise Echec(f"son : {(info or {}).get('erreur', 'pas de réponse')}")

        def lire_morceau(n):
            if not select.select([proc.stdout], [], [], Son.SILENCE)[0]:
                raise TimeoutError("son muet")
            return os.read(proc.stdout.fileno(), n)

        def fermer():
            proc.terminate()
            proc.wait()
        return lecture_exacte(lire_morceau), fermer
    return ouvrir


class Activite:
    """Ce qui a été fait sur l'iPhone, jour par jour et par rôle (touchers, boutons, textes, secondes regardées)."""
    JOURS = 60

    def __init__(self, udid):
        self.fichier = os.path.join(DOSSIER_CONFIG, f"activite-{udid or 'iphone'}.json")
        self.verrou = threading.Lock()
        self.modifiee = False
        self.derniere = None  # heure du dernier toucher, texte ou bouton (pas les secondes regardées)
        try:
            with open(self.fichier) as f:
                self.jours = json.load(f)
        except (OSError, ValueError):
            self.jours = {}

    def compter(self, quoi, role="proprietaire", n=1):
        jour = time.strftime("%Y-%m-%d")
        with self.verrou:
            compteurs = self.jours.setdefault(jour, {}).setdefault(role, {})
            compteurs[quoi] = compteurs.get(quoi, 0) + n
            self.modifiee = True
            if quoi != "secondes":
                self.derniere = time.time()

    def ecrire(self):
        with self.verrou:
            if not self.modifiee:
                return
            for jour in sorted(self.jours)[:-self.JOURS]:
                del self.jours[jour]
            contenu = json.dumps(self.jours, indent=1)
            self.modifiee = False
        try:
            os.makedirs(DOSSIER_CONFIG, exist_ok=True)
            with open(self.fichier, "w") as f:
                f.write(contenu)
        except OSError as e:
            signaler(f"activité non écrite : {e}")

    def resume(self):
        with self.verrou:
            return json.loads(json.dumps(self.jours))


def afficher_activite(jours):
    if not jours:
        print("Aucune activité notée.")
    for jour in sorted(jours)[-14:]:
        for role, c in sorted(jours[jour].items()):
            print(f"{jour}  {role:<13} {c.get('touchers', 0):>6} touchers  {c.get('boutons', 0):>4} boutons  "
                  f"{c.get('textes', 0):>4} textes  {c.get('secondes', 0) // 60:>5} min regardées")


TYPES_MEDIAS = {".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".png": "image/png", ".heic": "image/heic",
                ".mp4": "video/mp4", ".mov": "video/quicktime", ".m4v": "video/x-m4v"}
TAILLE_MAX_MEDIA = 300 * 1024 * 1024  # l'import passe en base64 dans un JSON : WDA le tient en mémoire
BOUTONS_ACCES_PHOTOS = ("Autoriser", "Allow")  # le droit d'ajouter, jamais l'accès à toute la photothèque


def medias_a_importer(entrees):
    """Les fichiers à importer : ceux donnés, et le contenu direct des dossiers donnés, triés par nom."""
    chemins = []
    for entree in entrees:
        if os.path.isdir(entree):
            trouves = sorted(os.path.join(entree, n) for n in os.listdir(entree)
                             if not n.startswith(".") and os.path.splitext(n)[1].lower() in TYPES_MEDIAS)
            if not trouves:
                raise Echec(f"Aucun média dans {entree}")
            chemins += trouves
        else:
            chemins.append(entree)
    for chemin in chemins:
        if not os.path.isfile(chemin):
            raise Echec(f"Fichier introuvable : {chemin}")
        if os.path.splitext(chemin)[1].lower() not in TYPES_MEDIAS:
            raise Echec(f"{chemin} : types acceptés {', '.join(sorted(e[1:] for e in TYPES_MEDIAS))}")
        if os.path.getsize(chemin) > TAILLE_MAX_MEDIA:
            raise Echec(f"{chemin} : plus de {TAILLE_MAX_MEDIA >> 20} Mo")
    return chemins


def accepter_acces_photos(wda):
    """L'invite d'ajout à Photos : la première fois seulement pour cet iPhone. WDA reste muet tant qu'il attend la
    réponse, puis répond de nouveau au bout d'une trentaine de secondes, l'invite toujours affichée."""
    try:
        for e in elements_de(wda.arbre(30)):
            cadre = e.get("rect") or {}
            if e.get("label") in BOUTONS_ACCES_PHOTOS and cadre.get("height"):
                wda.geste([(cadre["x"] + cadre["width"] / 2, cadre["y"] + cadre["height"] / 2)], 60)
                return True
    except Exception:
        pass
    return False


def importer_dans_photos(wda, chemins, suivi, compter):
    """Les fichiers dans la pellicule, un par un et confirmés. Dans l'ordre inverse : Photos classe du plus récent au
    plus ancien, le premier choisi doit arriver en tête. compter() rend le nombre de fichiers de /DCIM."""
    avant = compter()
    for fait, chemin in enumerate(reversed(chemins)):
        suivi(fait, f"Import de {os.path.basename(chemin)}…")
        for essai in range(3):
            resultat = {}

            def importer():
                try:
                    wda.importer_media(chemin)
                except Exception as e:
                    resultat["erreur"] = e

            fil = threading.Thread(target=importer, daemon=True)
            fil.start()
            fil.join(8)
            accepte = False
            while fil.is_alive():  # lent seulement si l'invite d'accès est à l'écran
                accepte = accepter_acces_photos(wda) or accepte
                fil.join(3)
            if "erreur" not in resultat:
                break
            if "404" in str(resultat["erreur"]):
                raise RuntimeError("Ce WDA n'importe pas dans Photos : installe le WDA du fork à jour.")
            if isinstance(resultat["erreur"], OSError) and essai < 2:  # WDA qui finit de se fermer ou repart
                fin = time.time() + 15
                while not wda.pret(delai=1) and time.time() < fin:
                    time.sleep(1)
                continue
            if essai == 2 or not (accepte or accepter_acces_photos(wda)):
                raise resultat["erreur"]
            time.sleep(1)
        fin = time.time() + 15  # Photos écrit le fichier juste après sa réponse
        while (compte := compter()) < avant + 1 and time.time() < fin:
            time.sleep(0.5)
        if compte < avant + 1:
            raise RuntimeError(f"{os.path.basename(chemin)} n'apparaît pas dans /DCIM : import non confirmé.")
        avant = compte
    suivi(len(chemins), f"{len(chemins)} média(s) dans Photos ({avant} dans /DCIM)")


class Maitre:
    """Le mode maître : ce qui est fait sur cet iPhone est rejoué sur les sessions suiveuses. Les positions sont en
    fractions d'écran : elles valent pour tous les modèles. Une file par suiveur : un iPhone lent ne retarde pas les
    autres, et les gestes en attente partent groupés, dans l'ordre."""
    def __init__(self):
        self.verrou = threading.Lock()
        self.files = {}

    def regler(self, adresses):
        with self.verrou:
            for file in self.files.values():
                file.put(None)
            self.files = {}
            for adresse in adresses:
                self.files[adresse] = queue.Queue(maxsize=2000)
                threading.Thread(target=self._suiveur, args=(adresse, self.files[adresse]), daemon=True).start()

    def suiveurs(self):
        with self.verrou:
            return list(self.files)

    def pousser(self, chemin, corps):
        with self.verrou:
            files = list(self.files.values())
        for file in files:
            try:
                file.put_nowait((chemin, corps))
            except queue.Full:
                pass

    def _suiveur(self, adresse, file):
        while True:
            ordre = file.get()
            if ordre is None:
                return
            chemin, corps = ordre
            if chemin == "/hid":
                ordres = list(corps["ordres"])
                while True:  # tout ce qui attend, tant que ce sont des gestes
                    try:
                        suivant = file.get_nowait()
                    except queue.Empty:
                        break
                    if suivant is None:
                        return
                    if suivant[0] != "/hid":
                        with file.mutex:
                            file.queue.appendleft(suivant)
                        break
                    ordres += suivant[1]["ordres"]
                corps = {"ordres": ordres}
            try:
                appel_session(adresse, chemin, corps, delai=10)
            except Exception as e:
                signaler(f"maître : {adresse}{chemin} : {e}")


def appel_session(adresse, chemin, corps=None, delai=10):
    """Une requête à une autre session (adresse : http://hote:port, éventuellement avec ?jeton=…)."""
    u = urlparse(adresse)
    origine = f"{u.scheme}://{u.netloc}"
    url = origine + chemin + (f"?{u.query}" if u.query else "")
    requete = urllib.request.Request(url, data=None if corps is None else json.dumps(corps).encode(),
                                     method="GET" if corps is None else "POST",
                                     headers={"Content-Type": "application/json", "Origin": origine})
    with urllib.request.urlopen(requete, timeout=delai) as r:
        return json.loads(r.read() or b"{}")


def adresse_session(texte):
    texte = texte.strip().rstrip("/")
    return texte if "://" in texte else "http://" + texte


# --------------------------------------------------------------------------- enregistrement

def hvcc_en_annexb(description):
    """Les VPS/SPS/PPS d'un enregistrement hvcC, en Annex B (pour ffmpeg)."""
    d = base64.b64decode(description)
    i, sortie = 23, b""
    for _ in range(d[22]):
        n = struct.unpack(">H", d[i + 1:i + 3])[0]
        i += 3
        for _ in range(n):
            longueur = struct.unpack(">H", d[i:i + 2])[0]
            sortie += b"\x00\x00\x00\x01" + d[i + 2:i + 2 + longueur]
            i += 2 + longueur
    return sortie


def avcc_en_annexb(description):
    """Les SPS/PPS d'un enregistrement avcC, en Annex B (pour ffmpeg)."""
    d = base64.b64decode(description)
    i, sortie = 6, b""
    for nombre_ici in ("sps", "pps"):
        nombre = d[5] & 0x1F if nombre_ici == "sps" else d[i]
        if nombre_ici == "pps":
            i += 1
        for _ in range(nombre):
            longueur = struct.unpack(">H", d[i:i + 2])[0]
            sortie += b"\x00\x00\x00\x01" + d[i + 2:i + 2 + longueur]
            i += 2 + longueur
    return sortie


def longueurs_en_annexb(donnees):
    sortie, i = b"", 0
    while i + 4 <= len(donnees):
        n = struct.unpack(">I", donnees[i:i + 4])[0]
        sortie += b"\x00\x00\x00\x01" + donnees[i + 4:i + 4 + n]
        i += 4 + n
    return sortie


class Enregistreur:
    """Enregistre la vidéo en MP4 avec ffmpeg : H.264/HEVC recopiés tels quels, JPEG/PNG réencodés en H.264."""

    def __init__(self, diffuseur, fichier):
        if not shutil.which("ffmpeg"):
            raise RuntimeError("ffmpeg introuvable (brew install ffmpeg / apt install ffmpeg / winget install ffmpeg)")
        if not diffuseur.premiere.wait(15):
            raise RuntimeError("pas encore d'image à enregistrer")
        self.fichier = fichier
        codec = diffuseur.config.get("codec", "")
        self.codec = codec
        entree = {"jpeg": ["-f", "image2pipe", "-c:v", "mjpeg"], "png": ["-f", "image2pipe", "-c:v", "png"]}.get(
            codec, ["-f", "hevc" if codec.startswith(("hvc", "hev")) else "h264"])
        sortie = (["-c:v", "copy"] if codec not in ("jpeg", "png") else
                  ["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-c:v", "libx264", "-preset", "veryfast", "-crf", "20",
                   "-pix_fmt", "yuv420p"])
        self.proc = lancer(["ffmpeg", "-loglevel", "error", "-y", "-use_wallclock_as_timestamps", "1", *entree,
                            "-i", "pipe:0", *sortie, "-fps_mode", "passthrough", "-movflags", "+faststart", fichier],
                           stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        # Avec une description (hvcC/avcC), les images arrivent en longueurs sur 4 octets : ffmpeg veut de l'Annex B.
        description = diffuseur.config.get("description")
        if description and codec.startswith(("hvc", "hev")):
            self.parametres = hvcc_en_annexb(description)
        elif description and codec.startswith("avc"):
            self.parametres = avcc_en_annexb(description)
        else:
            self.parametres = b""
        self.abonne = diffuseur.abonner()
        threading.Thread(target=self._boucle, daemon=True).start()

    def _boucle(self):
        while not self.abonne.ferme:
            msg = self.abonne.suivant()
            if not msg or msg[4] in (16, 17, 3):  # le MP4 ne garde que la vidéo
                continue
            corps = msg[5:]
            if self.parametres:  # hvcC/avcC -> Annex B, paramètres devant chaque image clef
                corps = (self.parametres if msg[4] in (0, 2) else b"") + longueurs_en_annexb(corps)
            try:
                self.proc.stdin.write(corps)
            except (BrokenPipeError, OSError):
                return

    def arreter(self):
        self.abonne.fermer()
        try:
            self.proc.stdin.close()
            self.proc.wait(15)
        except Exception:
            self.proc.terminate()
        print(f"Enregistrement : {self.fichier}")


# --------------------------------------------------------------------------- gardien

# Processus à part qui survit au script : quand celui-ci disparaît (fenêtre quittée par le système,
# plantage, kill -9), il arrête ce qui reste. ffmpeg reçoit SIGINT pour finir proprement le MP4.
GARDIEN = r"""
import os, signal, sys, time
parent = int(sys.argv[1])
while True:
    try:
        os.kill(parent, 0)
    except OSError:
        break
    time.sleep(1)
for cible in sys.argv[2:]:
    pid, sig = cible.split(":")
    try:
        os.kill(int(pid), getattr(signal, sig))
    except OSError:
        pass
"""


def poster_gardien(procs, pids, hid, enregistreur, garder_wda=False):
    if os.name != "posix":
        return
    # --garder-wda : le testeur WDA doit survivre à l'instance, le gardien n'y touche pas.
    cibles = ([f"{p.pid}:SIGTERM" for p in procs if not (garder_wda and "runwda" in p.args)]
              + [f"{pid}:SIGTERM" for pid in pids])
    if hid:
        cibles.append(f"{hid.proc.pid}:SIGTERM")
    if enregistreur:
        cibles.append(f"{enregistreur.proc.pid}:SIGINT")
    if cibles:
        lancer([sys.executable, "-c", GARDIEN, str(os.getpid()), *cibles], start_new_session=True,
               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


# --------------------------------------------------------------------------- page

PAGE = r"""<!doctype html>
<html lang="fr"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Écran iPhone</title>
<link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%232F6BFF' stroke-width='2' stroke-linecap='round'%3E%3Crect x='6' y='2' width='12' height='20' rx='3'/%3E%3Cpath d='M11 18h2'/%3E%3C/svg%3E">
<style>
  html, body { margin: 0; height: 100%; overflow: hidden; background: #000; color: #ddd;
               font: 12px -apple-system, system-ui, sans-serif; }
  .zone { height: 100%; display: flex; align-items: center; justify-content: center; }
  /* Page ouverte dans un navigateur (pas la fenêtre native) : l'écran tient dans la page, à sa proportion. */
  body.navigateur #ecran { width: auto; height: auto; max-width: 100%; max-height: 100%; margin: auto; }
  /* Dans la fenêtre native, elle est déjà à la proportion de l'iPhone : l'image la remplit. Dans un
     navigateur, la page a la forme qu'elle veut : l'écran s'y inscrit sans être étiré (le canvas garde
     sa proportion propre, comme une image). */
  #ecran { width: 100%; height: 100%; display: block; background: #000;
           object-fit: contain;
           touch-action: none; user-select: none; -webkit-user-select: none;
           -webkit-tap-highlight-color: transparent; outline: none; }
  .haut { position: fixed; top: 0; left: 0; right: 0; height: 14px; z-index: 2; }
  .barre { display: flex; flex-wrap: wrap; gap: 4px; justify-content: center; align-items: center; padding: 6px;
           background: rgba(20,20,22,.9); opacity: 0; transform: translateY(-100%); transition: .15s; }
  .haut:hover { height: auto; }
  .haut:hover .barre { opacity: 1; transform: none; }
  button { background: #2c2c2e; color: #eee; border: 0; border-radius: 6px; padding: 5px 8px;
           font: inherit; cursor: pointer; }
  button:hover { background: #3a3a3c; }
  .poignee { padding: 5px 8px; color: #888; cursor: move; }
  #etat { position: fixed; bottom: 10px; left: 50%; transform: translateX(-50%); max-width: 90%; z-index: 3;
          background: rgba(20,20,22,.9); padding: 6px 10px; border-radius: 8px; pointer-events: none; }
  #etat:empty { display: none; }
  #stats { position: fixed; top: 6px; left: 6px; z-index: 3; background: rgba(0,0,0,.6); color: #9f9;
           font: 11px ui-monospace, monospace; padding: 3px 6px; border-radius: 5px; pointer-events: none; }
  #stats[hidden], #infos[hidden], #depot[hidden], #bandeau[hidden], #panneau-notes[hidden] { display: none; }
  button.actif { background: #2F6BFF; color: #fff; }
  body.equipe .proprio { display: none; }
  #bandeau { position: fixed; left: 8px; right: 8px; bottom: 44px; z-index: 3; display: flex; gap: 8px;
             align-items: center; justify-content: space-between; padding: 6px 8px; border-radius: 8px;
             background: #5a3a12; color: #ffe2b8; }
  #panneau-notes { position: fixed; top: 44px; left: 8px; right: 8px; z-index: 4; display: flex; flex-direction: column;
                   gap: 6px; padding: 8px; border-radius: 8px; background: rgba(20,20,22,.96); }
  #note { height: 140px; resize: vertical; background: #1c1c1e; color: #eee; border: 1px solid #3a3a3c;
          border-radius: 6px; padding: 6px; font: inherit; }
  #depot { position: fixed; inset: 0; z-index: 4; display: flex; align-items: center; justify-content: center;
           background: rgba(47,107,255,.25); border: 3px dashed #2F6BFF; color: #fff; font-size: 15px; }
  #infos { position: fixed; top: 28px; left: 6px; right: 6px; max-height: 70%; overflow: auto; z-index: 3;
           background: rgba(20,20,22,.92); color: #ddd; font: 11px ui-monospace, monospace; padding: 6px 8px;
           border-radius: 6px; pointer-events: none; white-space: pre; }
  .touche { position: fixed; width: 34px; height: 34px; margin: -17px 0 0 -17px; border-radius: 50%;
            background: rgba(255,255,255,.35); border: 2px solid rgba(255,255,255,.8);
            pointer-events: none; z-index: 1; display: none; }
</style></head><body>
<div class="zone" id="zone"><canvas id="ecran" width="390" height="844"></canvas></div>
<div id="depot" hidden>Déposer pour envoyer à l'iPhone</div>
<div class="touche" id="touche"></div>
<div id="stats" hidden></div>
<div id="infos" hidden></div>
<div class="haut"><div class="barre">
  <span class="poignee pywebview-drag-region" title="Déplacer la fenêtre">Déplacer</span>
  <button data-b="accueil" title="Ctrl+H ou clic droit">Accueil</button>
  <button data-b="apps" title="Ctrl+A">Apps</button>
  <button data-b="verrouiller" title="Ctrl+L">Verrouiller</button>
  <button data-b="deverrouiller" title="Ctrl+U">Déverrouiller</button>
  <button data-b="volumeDown" class="proprio" title="Ctrl+↓ : le vrai volume de l'iPhone">Vol −</button>
  <button data-b="volumeUp" class="proprio" title="Ctrl+↑ : le vrai volume de l'iPhone">Vol +</button>
  <button id="son" title="Écouter l'iPhone ici, même volume à zéro">Son</button>
  <button data-f="haut" title="Balayer vers le haut">↑</button>
  <button data-f="bas" title="Balayer vers le bas">↓</button>
  <button data-f="gauche" title="Balayer vers la gauche">←</button>
  <button data-f="droite" title="Balayer vers la droite">→</button>
  <button id="texte" title="Ctrl+T">Texte</button>
  <button id="capture" title="Ctrl+S">Capture</button>
  <button id="copier" title="Ctrl+Maj+C">Copier de l'iPhone</button>
  <button id="envoyer" title="Ctrl+Maj+V">Envoyer à l'iPhone</button>
  <button id="voir-infos" title="Ctrl+I">Infos</button>
  <button id="voir-arbre" title="Ctrl+E">Éléments</button>
  <button id="notes" title="Notes de cet iPhone">Notes</button>
  <button id="relancer" title="Refaire le flux et le doigt">Relancer</button>
  <button id="redemarrer" class="proprio" title="Éteindre et rallumer l'iPhone">Redémarrer</button>
  <button id="preparer" class="proprio" title="AirDrop coupé, verrouillage auto sur jamais">Réglages ferme</button>
</div></div>
<div id="bandeau" hidden><span id="bandeau-texte"></span><button id="bandeau-relancer">Relancer</button></div>
<div id="panneau-notes" hidden><textarea id="note" placeholder="Notes sur cet iPhone"></textarea>
  <button id="note-ok">Enregistrer</button></div>
<div id="etat">Connexion à l'iPhone…</div>
<script>
const ecran = document.getElementById('ecran'), etat = document.getElementById('etat');
const ctx = ecran.getContext('2d', { alpha: false });
const touche = document.getElementById('touche'), stats = document.getElementById('stats');
const dire = t => { etat.textContent = t; };
const CONFIG = __CONFIG__;
if (CONFIG.titre) document.title = CONFIG.titre;
// La fenêtre native est déjà à la proportion de l'iPhone ; une page ouverte dans un navigateur ne l'est
// pas, l'écran s'y inscrit au lieu d'être étiré.
if (!new URLSearchParams(location.search).has('fenetre')) document.body.classList.add('navigateur');
stats.hidden = !CONFIG.stats;

// ---- vidéo : messages [longueur][type][données] sur /flux ; JPEG/PNG dessinés, H.264/HEVC décodés (WebCodecs)
let images = 0, codec = '', taille = '', derniereClef = 0;
// Suivi (page ouverte avec ?diag=1) : une ligne par seconde envoyée au journal de la session,
// pour voir d'où vient un figement sans avoir à ouvrir la console du navigateur.
const diag = new URLSearchParams(location.search).has('diag');
const compte = { recues: 0, decodees: 0, sorties: 0, dessinees: 0, sautees: 0, clefs: 0 };
// Temps passé dans le décodeur, image par image (instant d'envoi au décodeur, par horodatage).
const envoiDecodeur = new Map();
let retardDec = { total: 0, n: 0, max: 0 };
let diagT = performance.now();
// Luminosité moyenne de ce qui est réellement peint dans le canevas (0 = noir).
function lumiere() {
  try {
    const d = ctx.getImageData(0, 0, ecran.width, ecran.height).data;
    let t = 0, n = 0;
    for (let i = 0; i < d.length; i += 4 * 997) { t += d[i] + d[i + 1] + d[i + 2]; n += 3; }
    return n ? Math.round(t / n) : -1;
  } catch (e) { return 'illisible'; }
}
if (diag) setInterval(() => {
  const f = decodeur ? decodeur.decodeQueueSize : -1;
  // L'écart réel entre deux rapports : s'il vaut 1000 ms alors que le serveur les reçoit en rafale,
  // c'est le réseau ; s'il vaut plusieurs secondes, c'est la page elle-même qui s'est arrêtée.
  const ecart = Math.round(performance.now() - diagT); diagT = performance.now();
  post('/diag', { texte: `ecart=${ecart}ms recues=${compte.recues} decodees=${compte.decodees} sorties=${compte.sorties} `
    + `dessinees=${compte.dessinees} sautees=${compte.sautees} clefs=${compte.clefs} file=${f} `
    + `etat=${decodeur ? decodeur.state : 'aucun'} canevas=${ecran.width}x${ecran.height} `
    + `affiche=${ecran.clientWidth}x${ecran.clientHeight} lumiere=${lumiere()} `
    + `decodeur_ms=${retardDec.n ? Math.round(retardDec.total / retardDec.n) : '-'}/${Math.round(retardDec.max)} `
    + `retenues=${compte.decodees - compte.sorties}` });
  retardDec = { total: 0, n: 0, max: 0 };
  for (const k in compte) compte[k] = 0;
}, 1000);
setInterval(() => {
  const r = ecran.getBoundingClientRect();
  const brut = utileCache ? ` (brut ${utileCache[2]}×${utileCache[3]})` : '';
  stats.textContent = `${CONFIG.video} · ${images} i/s · ${taille}${brut} · fenêtre ${Math.round(r.width)}×${Math.round(r.height)}`
    + ` sur ${innerWidth}×${innerHeight}${codec ? ' · ' + codec : ''}`;
  images = 0;
}, 1000);

function dessiner(source, l, h) {
  compte.dessinees++;
  if (ecran.width !== l || ecran.height !== h) { ecran.width = l; ecran.height = h; }
  ctx.drawImage(source, 0, 0, l, h);
  images += 1; taille = l + '×' + h; dire('');
  annoncerTaille(l, h);
}

// La fenêtre n'a pas forcément la proportion de l'écran de l'iPhone : on la redit au script, qui ajuste,
// et on recommence après chaque redimensionnement (deux ou trois passes suffisent, au pixel près).
let derniereAnnonce = '';
function annoncerTaille(l, h) {
  const cle = `${l}x${h}x${innerWidth}x${innerHeight}`;
  if (cle === derniereAnnonce) return;
  derniereAnnonce = cle;
  post('/taille', { l, h, iw: innerWidth, ih: innerHeight });
}
let minuteurTaille = null;
addEventListener('resize', () => {
  clearTimeout(minuteurTaille);
  minuteurTaille = setTimeout(() => annoncerTaille(ecran.width, ecran.height), 150);
});

// HEVC de CoreDevice : sous un mouvement rapide, l'iPhone réduit parfois l'image dans le coin haut-gauche
// (le reste en gris 128) : on repère le rectangle utile et on l'étire.
const sonde = document.createElement('canvas'), sondeCtx = sonde.getContext('2d', { willReadFrequently: true });

// Le rectangle utile d'une image : la vidéo de l'iPhone arrive complétée de noir à droite et en bas, et sa
// taille change selon la session (l'iPhone envoie tantôt l'image qu'il dessine, tantôt celle de sa dalle).
// On la MESURE donc sur l'image, en gardant le plus grand rectangle vu depuis 10 s : un écran momentanément
// noir en bas (une vidéo, par exemple) ne rétrécit alors pas l'affichage.
let utileCache = null, utileMesureA = 0, utileVus = [];
function contenu(frame) {
  const L = frame.displayWidth, H = frame.displayHeight;
  if (CONFIG.rogner === 'non') return [L, H, L, H];
  if (Array.isArray(CONFIG.rogner)) return [Math.min(L, CONFIG.rogner[0]), Math.min(H, CONFIG.rogner[1]), L, H];
  if (utileCache && utileCache[2] === L && utileCache[3] === H && performance.now() - utileMesureA < 1500)
    return utileCache;
  let l = L, h = H;
  try {
    // Une petite copie suffit : on cherche depuis le bord la première colonne (puis ligne) qui n'est pas noire.
    const W = 200, Hs = Math.max(8, Math.round(W * H / L));
    sonde.width = W; sonde.height = Hs;
    sondeCtx.drawImage(frame, 0, 0, W, Hs);
    const d = sondeCtx.getImageData(0, 0, W, Hs).data;
    const noir = (x, y) => { const i = (y * W + x) * 4; return d[i] < 18 && d[i + 1] < 18 && d[i + 2] < 18; };
    let x = W - 1;
    while (x > W * 0.5) { let clair = 0; for (let y = 0; y < Hs; y++) if (!noir(x, y)) clair++; if (clair > Hs * 0.06) break; x--; }
    let y = Hs - 1;
    while (y > Hs * 0.5) { let clair = 0; for (let i = 0; i < W; i++) if (!noir(i, y)) clair++; if (clair > W * 0.06) break; y--; }
    l = Math.min(L, Math.ceil((x + 1) / W * L));
    h = Math.min(H, Math.ceil((y + 1) / Hs * H));
  } catch (e) { l = L; h = H; signaler('mesure impossible : ' + e); }
  // La médiane des dernières mesures : ni le bruit de l'encodeur dans le noir (qui agrandit), ni un écran
  // momentanément sombre en bas (qui rétrécit) ne font bouger l'affichage.
  const t = performance.now();
  utileVus = utileVus.filter(v => t - v[2] < 12000 && v[3] === L && v[4] === H);
  utileVus.push([l, h, t, L, H]);
  const mediane = (i) => {
    const v = utileVus.map(x => x[i]).sort((a, b) => a - b);
    return v[Math.floor(v.length / 2)];
  };
  utileCache = [mediane(0), mediane(1), L, H];
  utileMesureA = t;
  signaler(`image ${L}×${H}, mesure ${l}×${h}, retenu ${utileCache[0]}×${utileCache[1]}`);
  return utileCache;
}

let rognageCache = null, rognageA = 0;
function rognage(frame) {
  // Mesure coûteuse (copie + lecture de pixels) : 4 fois par seconde suffit, l'image ne change pas si vite.
  if (performance.now() - rognageA < 250) return rognageCache;
  rognageA = performance.now();
  rognageCache = rognageMesure(frame);
  return rognageCache;
}
function rognageMesure(frame) {
  const fw = frame.displayWidth, fh = frame.displayHeight, H = 120, W = Math.max(8, Math.round(H * fw / fh));
  sonde.width = W; sonde.height = H;
  try {
    sondeCtx.drawImage(frame, 0, 0, W, H);
    const d = sondeCtx.getImageData(0, 0, W, H).data;
    const gris = (x, y) => { const i = (y * W + x) * 4; return Math.abs(d[i] - 128) < 6 && Math.abs(d[i + 1] - 128) < 6 && Math.abs(d[i + 2] - 128) < 6; };
    let droite = 0, bas = 0;
    for (let x = 0; x < W; x++) { let g = 0, n = 0; for (let y = 0; y < H; y += 4) { n++; if (gris(x, y)) g++; } if (g / n < 0.6) droite = x; }
    for (let y = 0; y < H; y++) { let g = 0, n = 0; for (let x = 0; x < W; x += 4) { n++; if (gris(x, y)) g++; } if (g / n < 0.6) bas = y; }
    const cw = Math.round(droite / W * fw), ch = Math.round(bas / H * fh);
    return cw > fw * 0.2 && cw < fw * 0.92 && ch > fh * 0.2 && ch < fh * 0.92 ? [cw, ch] : null;
  } catch (e) { return null; }
}

let decodeur = null, reglage = null, attenteClef = true, horloge = 0, imageEnCours = false, imageSuivante = null;
let largeurMax = 0, hauteurMax = 0;
function afficherFrame(frame) {
  // La vidéo CoreDevice arrive complétée de bandes noires à droite et en bas : on ne garde que l'écran.
  const [utileL, utileH] = contenu(frame);
  const r = codec.startsWith('h') ? rognage(frame) : null;
  if (r || utileL < frame.displayWidth || utileH < frame.displayHeight) {
    if (ecran.width !== utileL || ecran.height !== utileH) { ecran.width = utileL; ecran.height = utileH; }
    // Dessiné agrandi puis coupé par le bord du canevas : la fenêtre native ignore le rectangle source
    // du dessin (l'image entière arrivait, bandes noires comprises), cette forme-là marche partout.
    const sl = r ? r[0] : utileL, sh = r ? r[1] : utileH;
    ctx.drawImage(frame, 0, 0, frame.displayWidth * ecran.width / sl, frame.displayHeight * ecran.height / sh);
    compte.dessinees++; images += 1; taille = ecran.width + '×' + ecran.height; dire('');
    annoncerTaille(ecran.width, ecran.height);
  } else dessiner(frame, frame.displayWidth, frame.displayHeight);
}

function nouveauDecodeur() {
  try { decodeur && decodeur.close(); } catch (e) {}
  decodeur = new VideoDecoder({
    output: frame => {
      compte.sorties++;
      const envoi = envoiDecodeur.get(frame.timestamp);
      if (envoi !== undefined) {
        envoiDecodeur.delete(frame.timestamp);
        const d = performance.now() - envoi;
        retardDec.total += d; retardDec.n++; retardDec.max = Math.max(retardDec.max, d);
      }
      // Jamais de dessin sauté : ne rien dessiner fige l'écran, puis tout est rejoué d'un coup.
      afficherFrame(frame);
      frame.close();
    },
    error: e => { dire('Décodage : ' + e.message); attenteClef = true; setTimeout(nouveauDecodeur, 200); },
  });
  decodeur.configure(reglage);
  attenteClef = true;
}
function afficherImage(donnees) {
  // Une image à la fois : si la précédente n'est pas encore affichée, on garde seulement la plus récente.
  if (imageEnCours) { imageSuivante = donnees; return; }
  imageEnCours = true;
  createImageBitmap(new Blob([donnees], { type: 'image/' + codec })).then(b => { dessiner(b, b.width, b.height); b.close(); })
    .catch(() => {}).finally(() => { imageEnCours = false; if (imageSuivante) { const d = imageSuivante; imageSuivante = null; afficherImage(d); } });
}
// ---- son : trames AAC décodées (WebCodecs) et jouées à la suite (WebAudio)
let sonContexte = null, sonDecodeur = null, sonProchain = 0;
function traiterSon(type, corps) {
  if (type === 17) {
    const c = JSON.parse(new TextDecoder().decode(corps));
    if (typeof AudioDecoder !== 'function') { dire('Son non pris en charge par cette fenêtre'); return; }
    sonContexte = new AudioContext({ sampleRate: c.frequence });
    sonDecodeur = new AudioDecoder({
      output: (donnees) => {
        const tampon = sonContexte.createBuffer(donnees.numberOfChannels, donnees.numberOfFrames, donnees.sampleRate);
        for (let i = 0; i < donnees.numberOfChannels; i++) {
          const canal = new Float32Array(donnees.numberOfFrames);
          donnees.copyTo(canal, { planeIndex: i, format: 'f32-planar' });
          tampon.copyToChannel(canal, i);
        }
        donnees.close();
        const source = sonContexte.createBufferSource();
        source.buffer = tampon; source.connect(sonContexte.destination);
        // Un petit coussin de 80 ms pour absorber les à-coups du réseau local.
        // Sans ce recalage, le décalage s'accumule sur une longue session.
        if (sonProchain > sonContexte.currentTime + 0.3 || sonProchain < sonContexte.currentTime)
          sonProchain = sonContexte.currentTime + 0.08;
        source.start(sonProchain); sonProchain += tampon.duration;
      },
      error: () => { sonDecodeur = null; },
    });
    sonDecodeur.configure({ codec: c.codec, sampleRate: c.frequence, numberOfChannels: c.canaux });
    return;
  }
  if (!sonDecodeur || sonDecodeur.state !== 'configured') return;
  try { sonDecodeur.decode(new EncodedAudioChunk({ type: 'key', timestamp: performance.now() * 1000, data: corps })); }
  catch (e) { /* une trame de trop, tant pis */ }
}

function traiter(type, corps) {
  if (type === 20) {  // un message du script (WDA arrêté, relancé…)
    const m = JSON.parse(new TextDecoder().decode(corps));
    dire(m.texte);
    if (m.duree) setTimeout(() => { if (etat.textContent === m.texte) dire(''); }, m.duree * 1000);
    return;
  }
  if (type === 0 || type === 1 || type === 2) compte.recues++;
  if (type === 17 || type === 3) { traiterSon(type, corps); return; }
  if (type === 16) {
    const c = JSON.parse(new TextDecoder().decode(corps));
    codec = c.codec;
    if (codec === 'jpeg' || codec === 'png') return;
    if (typeof VideoDecoder !== 'function') { dire(isSecureContext ? 'Ce navigateur ne sait pas décoder la vidéo (WebCodecs absent)'
      : 'Page non sécurisée : le navigateur réserve le décodage vidéo au https. Ouvre l’adresse https, ou lance avec --video wda');
      return; }
    reglage = { codec, optimizeForLatency: true };
    if (c.description) reglage.description = Uint8Array.from(atob(c.description), x => x.charCodeAt(0));
    // Les paramètres du flux sont donnés à part (hvcC/avcC) : c'est la forme « hvc1 », la seule que
    // Chrome accepte. L'iPhone annonce « hev1 », que Chrome refuse sans même regarder.
    const horsFlux = !!c.description;
    const formes = horsFlux ? [codec.replace(/^hev1/, 'hvc1'), codec] : [codec];
    (async () => {
      for (const forme of formes) {
        try {
          const essai = { ...reglage, codec: forme };
          const r = await VideoDecoder.isConfigSupported(essai);
          if (r.supported) { reglage = essai; codec = forme; nouveauDecodeur(); return; }
        } catch (e) { /* forme refusée : on essaie la suivante */ }
      }
      dire('Codec ' + codec + ' non pris en charge par cette fenêtre');
      nouveauDecodeur();
    })();
    return;
  }
  if (codec === 'jpeg' || codec === 'png') { afficherImage(corps); return; }
  if (!decodeur) return;
  if (type === 2 || decodeur.state !== 'configured') nouveauDecodeur();
  const clef = type === 0 || type === 2;
  if (clef) attenteClef = false;
  if (attenteClef) return;
  // Le décodeur n'arrive plus à suivre : tout ce qui est en attente est du passé, qu'il rejouerait
  // en accéléré. On le jette et on redémarre à la prochaine image clef, réclamée à l'iPhone.
  if (!clef && decodeur.decodeQueueSize > 6) {
    compte.sautees++;
    attenteClef = true;
    if (performance.now() - derniereClef > 800) { derniereClef = performance.now(); post('/clef', {}); }
    return;
  }
  if (clef) compte.clefs++;
  compte.decodees++;
  try {
    envoiDecodeur.set(horloge, performance.now());
    if (envoiDecodeur.size > 200) envoiDecodeur.delete(envoiDecodeur.keys().next().value);
    decodeur.decode(new EncodedVideoChunk({ type: clef ? 'key' : 'delta', timestamp: horloge, data: corps })); horloge += 16666;
  }
  catch (e) { attenteClef = true; nouveauDecodeur(); }
}
async function brancher() {
  try {
    const r = await fetch('/flux');
    if (!r.ok) throw new Error(r.status);
    const lecteur = r.body.getReader();
    // Les morceaux reçus sont gardés tels quels et seulement assemblés quand un message est complet :
    // recopier tout le tampon à chaque morceau coûtait des centaines de Mo par image en PNG.
    let morceaux = [], dedans = 0;
    const prendre = (n) => {
      if (morceaux.length > 1) { const t = new Uint8Array(dedans); let o = 0; for (const m of morceaux) { t.set(m, o); o += m.length; } morceaux = [t]; }
      const t = morceaux[0], bloc = t.subarray(0, n);
      morceaux = [t.subarray(n)]; dedans -= n;
      return bloc;
    };
    const lire4 = () => { const t = morceaux[0]; return ((t[0] << 24) >>> 0) + (t[1] << 16) + (t[2] << 8) + t[3]; };
    for (;;) {
      const { value, done } = await lecteur.read();
      if (done) break;
      morceaux.push(value); dedans += value.length;
      for (;;) {
        if (dedans < 5) break;
        if (morceaux[0].length < 5) prendre(0);  // regroupe pour pouvoir lire l'en-tête
        const n = lire4();
        if (dedans < 4 + n) break;
        const message = prendre(4 + n);
        traiter(message[4], message.subarray(5));
      }
    }
  } catch (e) {}
  dire('Flux vidéo coupé, reconnexion…');
  setTimeout(brancher, 1000);
}
brancher();

// Un mot au script (visible avec -v) : la fenêtre native ne donne pas de console, et c'est là que les
// soucis d'affichage se voient.
let dernierSignal = '';
// Contrôle de l'affichage dans la fenêtre native : où s'arrête vraiment l'image dessinée, et quelle place
// le canevas occupe. Visible dans le journal avec -v.
setInterval(() => {
  if (!CONFIG.stats) return;  // contrôle d'affichage : seulement quand on regarde les chiffres
  try {
    const c = ecran, x = c.getContext('2d'), r = c.getBoundingClientRect();
    if (!c.width || !c.height) return;
    const clair = (p) => { let m = 0; for (let i = 0; i < p.length; i += 4) m = Math.max(m, p[i], p[i + 1], p[i + 2]); return m; };
    let y = c.height - 1;
    while (y > c.height * 0.9 && clair(x.getImageData(0, y, c.width, 1).data) < 16) y--;
    let cx = c.width - 1;
    while (cx > c.width * 0.9 && clair(x.getImageData(cx, 0, 1, c.height).data) < 16) cx--;
    signaler(`canevas ${c.width}×${c.height} affiché ${Math.round(r.width)}×${Math.round(r.height)} à `
      + `${Math.round(r.left)},${Math.round(r.top)} dans ${innerWidth}×${innerHeight} ; noir en bas `
      + `${c.height - 1 - y}, à droite ${c.width - 1 - cx}`);
  } catch (e) { signaler('contrôle impossible : ' + e); }
}, 5000);
function signaler(texte) {
  if (texte === dernierSignal) return;
  dernierSignal = texte;
  fetch('/diag', { method: 'POST', headers: { 'Content-Type': 'application/json' },
                   body: JSON.stringify({ texte }) }).catch(() => {});
}

// ---- fichiers déposés sur la fenêtre : envoyés à l'iPhone (le navigateur ne donne pas le chemin, la
// fenêtre native oui — d'où le repli sur un message quand le chemin manque).
const depot = document.getElementById('depot');
document.addEventListener('dragover', e => { e.preventDefault(); if (!CONFIG.lectureSeule) depot.hidden = false; });
document.addEventListener('dragleave', e => { if (e.relatedTarget === null) depot.hidden = true; });
document.addEventListener('drop', e => {
  e.preventDefault(); depot.hidden = true;
  if (CONFIG.lectureSeule) return dire('Lecture seule : rien envoyé');
  const chemins = [...e.dataTransfer.files].map(f => f.path || '').filter(Boolean);
  if (!chemins.length) return dire("Glissé-déposé indisponible ici : utilise --envoyer FICHIER");
  dire('Envoi en cours…'); post('/depot', { fichiers: chemins });
});

// ---- ordres : un par un, dans l'ordre
let file = Promise.resolve();
function post(url, corps) {
  file = file.then(() => fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' },
                                      body: JSON.stringify(corps) })
    .then(r => r.ok ? r.json().then(j => { if (j.message) dire(j.message); }).catch(() => {}) : r.text().then(t => dire(t.slice(0, 200))))
    .catch(() => dire('Script injoignable')));
  return file;
}
// Chaque page dit si elle est vue, sous son propre nom : la cadence ne baisse que si AUCUNE page
// n'est vue (une page cachée dans un autre onglet faisait tomber tout le monde à 2 images/s).
const pageVue = Math.random().toString(36).slice(2);
const direVue = () => post('/visible', { visible: !document.hidden, page: pageVue });
document.addEventListener('visibilitychange', direVue);
addEventListener('pageshow', e => { if (e.persisted) direVue(); });
direVue();
addEventListener('pagehide', () => fetch('/visible', { method: 'POST', keepalive: true,
  headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ page: pageVue, partie: true }) }));

function frac(e) {
  const r = ecran.getBoundingClientRect();
  return [Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)),
          Math.min(1, Math.max(0, (e.clientY - r.top) / r.height))];
}
function montrer(e, visible) {
  if (!CONFIG.montrerTouches) return;
  touche.style.display = visible ? 'block' : 'none';
  touche.style.left = e.clientX + 'px'; touche.style.top = e.clientY + 'px';
}
// Ctrl+I : cadence et fiche de l'iPhone (batterie, stockage, Wi-Fi…), relue toutes les 10 s tant qu'elle est ouverte.
const panneau = document.getElementById('infos');
let modePanneau = 'infos';  // ce que montre le panneau : la fiche ou l'arbre des éléments
async function lireInfos() {
  if (panneau.hidden || modePanneau !== 'infos') return;
  try {
    const r = await fetch('/infos'); const j = await r.json();
    if (panneau.hidden || modePanneau !== 'infos') return;  // l'arbre a pris la place entre-temps
    if (j.erreur) { panneau.textContent = j.erreur; return; }
    panneau.textContent = j.etiquettes.filter(([c]) => j.infos[c] !== null && j.infos[c] !== undefined)
      .map(([c, t]) => t.padEnd(26) + ' ' + (j.infos[c] === true ? 'oui' : j.infos[c] === false ? 'non' : j.infos[c])).join('\n');
  } catch (e) { panneau.textContent = 'Infos indisponibles'; }
}
function basculerInfos() {
  const ouvrir = panneau.hidden || modePanneau !== 'infos';
  modePanneau = 'infos';
  panneau.hidden = !ouvrir; stats.hidden = !ouvrir;
  if (ouvrir) { panneau.textContent = 'Lecture de la fiche…'; lireInfos(); }
}
setInterval(lireInfos, 10000);
document.getElementById('voir-infos').addEventListener('click', basculerInfos);

// Ctrl+E : l'arbre des éléments affichés, lu par WDA (modes wda et --avec-wda).
async function voirArbre() {
  const ouvrir = panneau.hidden || modePanneau !== 'arbre';
  modePanneau = 'arbre';
  panneau.hidden = !ouvrir;
  if (!ouvrir) return;
  panneau.textContent = 'Lecture des éléments…';
  try {
    const j = await (await fetch('/arbre', { signal: AbortSignal.timeout(45000) })).json();
    if (panneau.hidden || modePanneau !== 'arbre') return;
    panneau.textContent = j.erreur ? j.erreur : j.lignes.join('\n');
  } catch (e) { panneau.textContent = 'Éléments indisponibles : ' + e; }
}
document.getElementById('voir-arbre').addEventListener('click', voirArbre);
document.addEventListener('keydown', e => {
  if (e.ctrlKey && e.key.toLowerCase() === 'e') { e.preventDefault(); voirArbre(); }
});
document.addEventListener('keydown', e => {
  if (e.ctrlKey && e.key.toLowerCase() === 'i') { e.preventDefault(); basculerInfos(); }
});

if (CONFIG.lectureSeule) {
  document.querySelector('.haut').style.display = 'none';
} else {
  // Doigt HID en direct : chaque mouvement part aussitôt par WebSocket.
  let ws = null, pose = false;
  function ouvrirWs() {
    ws = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws');
    ws.onclose = () => { ws = null; setTimeout(ouvrirWs, 1000); };
  }
  const direct = op => (e) => {
    if (ws && ws.readyState === 1) {
      const [x, y] = frac(e);
      ws.send(JSON.stringify({ op, x, y }));
    }
  };
  const poser = direct('d'), bouger = direct('m'), lever = direct('u');
  if (CONFIG.controle === 'hid') ouvrirWs();

  // Contrôle WDA : le geste est rejoué en entier une fois le doigt levé.
  let chemin = [], t0 = 0, dernier = 0;
  function reduire(p, n) {
    if (p.length <= n) return p;
    const out = [];
    for (let i = 0; i < n; i++) out.push(p[Math.round(i * (p.length - 1) / (n - 1))]);
    return out;
  }
  ecran.addEventListener('pointerdown', e => {
    if (e.button !== 0) return;
    e.preventDefault(); ecran.setPointerCapture(e.pointerId); pose = true; montrer(e, true);
    if (CONFIG.controle === 'hid') return poser(e);
    chemin = [frac(e)]; t0 = dernier = performance.now();
  });
  ecran.addEventListener('pointermove', e => {
    if (!pose) return;
    montrer(e, true);
    if (CONFIG.controle === 'hid') return bouger(e);
    const t = performance.now();
    if (t - dernier < 30) return;
    dernier = t; chemin.push(frac(e));
  });
  const fin = e => {
    if (!pose) return;
    pose = false; montrer(e, false);
    if (CONFIG.controle === 'hid') return lever(e);
    chemin.push(frac(e));
    const duree = Math.round(performance.now() - t0), r = ecran.getBoundingClientRect();
    const a = chemin[0], b = chemin[chemin.length - 1];
    if (Math.hypot((b[0] - a[0]) * r.width, (b[1] - a[1]) * r.height) < 8)
      post('/geste', { points: [a], duree: duree > 500 ? 800 : 60 });
    else post('/geste', { points: reduire(chemin, 15), duree: Math.max(120, Math.min(duree, 3000)) });
    chemin = [];
  };
  ecran.addEventListener('pointerup', fin);
  ecran.addEventListener('pointercancel', fin);
  ecran.addEventListener('contextmenu', e => { e.preventDefault(); post('/bouton', { nom: 'accueil' }); });

  // Molette : un balayage vertical depuis le centre.
  let cumul = 0, minuteur = null;
  ecran.addEventListener('wheel', e => {
    e.preventDefault(); cumul += e.deltaY; clearTimeout(minuteur);
    minuteur = setTimeout(() => {
      const d = Math.max(-0.4, Math.min(0.4, cumul / 1500)); cumul = 0;
      if (Math.abs(d) < 0.02) return;
      post('/geste', { points: [[0.5, 0.5 + d / 2], [0.5, 0.5 - d / 2]], duree: 250 });
    }, 120);
  }, { passive: false });

  // Clavier : les touches s'accumulent pendant qu'un envoi est en cours.
  let tampon = '', enCours = false;
  function taper(t) { tampon += t; if (!enCours) vider(); }
  function vider() {
    if (!tampon) { enCours = false; return; }
    enCours = true; const t = tampon; tampon = '';
    post('/texte', { texte: t }).then(vider);
  }
  function demanderTexte() {
    const t = prompt('Texte à taper dans le champ actif de l\'iPhone :');
    if (t) taper(t);
  }
  // Échap, Suppr et flèches : codées en caractères de contrôle, traduites en touches par le clavier HID.
  const SPECIALES = { Escape: '\x1b', Delete: '\x7f', ArrowLeft: '\x1c', ArrowRight: '\x1d', ArrowUp: '\x1e', ArrowDown: '\x1f' };
  const RACCOURCIS = { h: 'accueil', a: 'apps', l: 'verrouiller', u: 'deverrouiller', ArrowUp: 'volumeUp', ArrowDown: 'volumeDown' };
  document.addEventListener('keydown', e => {
    if (e.ctrlKey && e.shiftKey && (e.key === 'C' || e.key === 'c')) { e.preventDefault(); post('/presse', { sens: 'vers_ordinateur' }); return; }
    if (e.ctrlKey && e.shiftKey && (e.key === 'V' || e.key === 'v')) { e.preventDefault(); post('/presse', { sens: 'vers_iphone' }); return; }
    if (e.ctrlKey && !e.getModifierState('AltGraph')) {
      const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
      if (RACCOURCIS[k]) { e.preventDefault(); post('/bouton', { nom: RACCOURCIS[k] }); }
      else if (k === 't') { e.preventDefault(); demanderTexte(); }
      else if (k === 's') { e.preventDefault(); capturer(); }
      return;
    }
    if (e.metaKey) return;
    let c = null;
    if (e.key.length === 1) c = e.key;
    else if (e.key === 'Enter') c = '\n';
    else if (e.key === 'Backspace') c = '\b';
    else if (e.key === 'Tab') c = '\t';
    else if (SPECIALES[e.key]) c = SPECIALES[e.key];
    if (c === null) return;
    e.preventDefault(); taper(c);
  });
  document.addEventListener('paste', e => {
    const t = e.clipboardData.getData('text');
    if (t) { e.preventDefault(); taper(t); }
  });
  document.querySelectorAll('[data-b]').forEach(b =>
    b.addEventListener('click', () => post('/bouton', { nom: b.dataset.b })));
  document.getElementById('texte').addEventListener('click', demanderTexte);
  document.getElementById('copier').addEventListener('click', () => post('/presse', { sens: 'vers_ordinateur' }));
  document.getElementById('envoyer').addEventListener('click', () => post('/presse', { sens: 'vers_iphone' }));
  document.getElementById('capture').addEventListener('click', capturer);
  const BALAYAGES = { haut: [[.5, .7], [.5, .3]], bas: [[.5, .3], [.5, .7]], gauche: [[.8, .5], [.2, .5]], droite: [[.2, .5], [.8, .5]] };
  document.querySelectorAll('[data-f]').forEach(b =>
    b.addEventListener('click', () => post('/geste', { points: BALAYAGES[b.dataset.f], duree: 250 })));
  const relancer = () => { dire('Relance du flux…'); post('/relancer', {}); };
  document.getElementById('relancer').addEventListener('click', relancer);
  document.getElementById('bandeau-relancer').addEventListener('click', relancer);
  document.getElementById('redemarrer').addEventListener('click', () => {
    if (confirm('Redémarrer cet iPhone ?')) post('/redemarrer', {});
  });
  document.getElementById('preparer').addEventListener('click', () => { dire('Réglages de ferme en cours…'); post('/preparer', {}); });
}

if (!CONFIG.proprietaire) document.body.classList.add('equipe');
// Capture : dans un navigateur, elle arrive dans les téléchargements de la personne qui regarde (elle peut être à
// l'autre bout du monde) ; dans la fenêtre native, elle s'enregistre à côté du programme.
function capturer() {
  if (!document.body.classList.contains('navigateur')) { post('/capture', {}).then(() => dire('Capture enregistrée')); return; }
  const lien = document.createElement('a');
  lien.href = '/capture.png'; lien.download = ''; lien.click();
}

// ---- son de l'iPhone à la demande : messages [longueur][PCM s16 48 kHz stéréo], joués à la suite
let ecoute = null;
const boutonSon = document.getElementById('son');
function jouerPcm(e, pcm) {
  const n = pcm.length / 4, tampon = e.ctx.createBuffer(2, n, 48000);
  const g = tampon.getChannelData(0), d = tampon.getChannelData(1);
  const v = new DataView(pcm.buffer, pcm.byteOffset, pcm.length);
  for (let i = 0; i < n; i++) { g[i] = v.getInt16(i * 4, true) / 32768; d[i] = v.getInt16(i * 4 + 2, true) / 32768; }
  const s = e.ctx.createBufferSource(); s.buffer = tampon; s.connect(e.ctx.destination);
  const t = e.ctx.currentTime;
  if (e.prochain < t || e.prochain > t + 0.6) e.prochain = t + 0.15;  // parti en retard ou trop d'avance : on recale
  s.start(e.prochain); e.prochain += n / 48000;
}
async function ecouter() {
  const e = { ctx: new AudioContext({ sampleRate: 48000 }), arret: new AbortController(), prochain: 0 };
  ecoute = e; boutonSon.classList.add('actif');
  try {
    const r = await fetch('/son', { signal: e.arret.signal });
    if (!r.ok) throw new Error((await r.json()).erreur);
    const lecteur = r.body.getReader();
    let reste = new Uint8Array(0), lot = [], taille = 0;
    for (;;) {
      const { value, done } = await lecteur.read();
      if (done) break;
      const tout = new Uint8Array(reste.length + value.length);
      tout.set(reste); tout.set(value, reste.length);
      let i = 0;
      while (tout.length - i >= 4) {
        const n = new DataView(tout.buffer, i, 4).getUint32(0);
        if (tout.length - i - 4 < n) break;
        lot.push(tout.subarray(i + 4, i + 4 + n)); taille += n; i += 4 + n;
      }
      reste = tout.slice(i);
      if (taille >= 7680) {  // 40 ms par morceau : 10 ms feraient craquer le son
        const pcm = new Uint8Array(taille); let o = 0;
        for (const p of lot) { pcm.set(p, o); o += p.length; }
        jouerPcm(e, pcm); lot = []; taille = 0;
      }
    }
  } catch (err) { if (err.name !== 'AbortError') dire('Son : ' + err.message); }
  arreterEcoute(e);
}
function arreterEcoute(e) {
  if (ecoute !== e) return;
  ecoute = null; boutonSon.classList.remove('actif');
  e.arret.abort(); e.ctx.close();
}
boutonSon.addEventListener('click', () => { ecoute ? arreterEcoute(ecoute) : ecouter(); });

// ---- notes et santé de cet iPhone
const panneauNotes = document.getElementById('panneau-notes'), champNote = document.getElementById('note');
document.getElementById('notes').addEventListener('click', async () => {
  panneauNotes.hidden = !panneauNotes.hidden;
  if (!panneauNotes.hidden) champNote.value = (await (await fetch('/note')).json()).note;
});
champNote.addEventListener('keydown', e => e.stopPropagation());  // le texte ne part pas sur l'iPhone
champNote.addEventListener('paste', e => e.stopPropagation());
document.getElementById('note-ok').addEventListener('click', () => {
  post('/note', { note: champNote.value }); panneauNotes.hidden = true;
});
const bandeau = document.getElementById('bandeau');
setInterval(async () => {
  try {
    const s = await (await fetch('/sante')).json();
    bandeau.hidden = s.etat === 'ok';
    document.getElementById('bandeau-texte').textContent = s.raisons.join(' · ');
  } catch (e) { /* session en train de repartir : la page le dit déjà */ }
}, 5000);
</script></body></html>"""


# --------------------------------------------------------------------------- serveur local

def ws_accepter(h):
    cle = h.headers.get("Sec-WebSocket-Key", "")
    accept = base64.b64encode(hashlib.sha1((cle + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest())
    h.send_response(101)
    h.send_header("Upgrade", "websocket")
    h.send_header("Connection", "Upgrade")
    h.send_header("Sec-WebSocket-Accept", accept.decode())
    h.end_headers()
    h.wfile.flush()


def ws_lire(rfile):
    """Un message texte du navigateur ; None à la fermeture."""
    while True:
        tete = rfile.read(2)
        if len(tete) < 2:
            return None
        op, n = tete[0] & 0x0F, tete[1] & 0x7F
        if n == 126:
            n = struct.unpack(">H", rfile.read(2))[0]
        elif n == 127:
            n = struct.unpack(">Q", rfile.read(8))[0]
        if n > 65536:  # un toucher tient en quelques dizaines d'octets
            return None
        masque = rfile.read(4) if tete[1] & 0x80 else b"\0\0\0\0"
        donnees = bytes(b ^ masque[i % 4] for i, b in enumerate(rfile.read(n)))
        if op == 8:
            return None
        if op == 1:
            return donnees.decode(errors="replace")


# Échap, Suppr et flèches, codées par la page en caractères de contrôle -> touches WebDriver pour WDA.
TOUCHES_WEBDRIVER = {"\x1b": "\ue00c", "\x7f": "\ue017", "\x1c": "\ue012", "\x1d": "\ue014",
                     "\x1e": "\ue013", "\x1f": "\ue015"}


def touches_webdriver(texte):
    return "".join(TOUCHES_WEBDRIVER.get(c, c) for c in texte)


def args_local(ecoute):
    return ecoute in ("127.0.0.1", "localhost")


def creer_gestionnaire(etat):
    a = etat["args"]

    class Gestionnaire(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def _envoyer(self, code, corps, type_="application/json; charset=utf-8", entetes=()):
            data = corps if isinstance(corps, bytes) else json.dumps(corps, ensure_ascii=False).encode()
            self.send_response(code)
            self.send_header("Content-Type", type_)
            self.send_header("Content-Length", str(len(data)))
            for k, v in entetes:
                self.send_header(k, v)
            self.end_headers()
            self.wfile.write(data)

        def _jeton_recu(self):
            """Le jeton de l'adresse, sinon celui du cookie."""
            q = parse_qs(urlparse(self.path).query).get("jeton", [""])[0]
            if q:
                return q
            biscuits = http.cookies.SimpleCookie()
            try:
                biscuits.load(self.headers.get("Cookie", ""))
            except http.cookies.CookieError:
                pass
            return biscuits["jeton"].value if "jeton" in biscuits else ""

        def _role(self):
            """« proprietaire », « equipe » (--jeton-equipe : ni volume, ni redémarrage, ni mode maître) ou None."""
            if not a.jeton:
                return "proprietaire"
            recu = self._jeton_recu().encode()
            if secrets.compare_digest(recu, a.jeton.encode()):
                return "proprietaire"
            if a.jeton_equipe and secrets.compare_digest(recu, a.jeton_equipe.encode()):
                return "equipe"
            return None

        def _autorise(self):
            return self._role() is not None

        def _meme_origine(self):
            """Les ordres (WebSocket, POST) viennent-ils de la page elle-même ? Un autre site ouvert dans le
            navigateur pourrait sinon piloter l'iPhone par 127.0.0.1."""
            origine = self.headers.get("Origin", "")
            port = self.server.server_address[1]
            if args_local(a.ecoute):
                permises = {f"http://127.0.0.1:{port}", f"http://localhost:{port}"}
            else:
                # La page peut être servie derrière un relais en https (Tailscale, Caddy) : l'origine
                # qu'envoie le navigateur est alors https, pour le même hôte.
                hote = self.headers.get("Host", "")
                permises = {f"http://{hote}", f"https://{hote}"}
            return origine in permises

        def _hote_permis(self):
            """En local, seulement 127.0.0.1/localhost : un site piégé dont le domaine pointe vers 127.0.0.1
            (DNS rebinding) ne peut pas lire la vidéo."""
            if not args_local(a.ecoute):
                return True
            port = self.server.server_address[1]
            return self.headers.get("Host", "") in (f"127.0.0.1:{port}", f"localhost:{port}")

        def do_GET(self):
            if not self._hote_permis():
                return self._envoyer(403, b"Adresse refusee", "text/plain; charset=utf-8")
            if not self._autorise():
                return self._envoyer(403, b"Jeton requis : ouvre l'adresse avec ?jeton=...", "text/plain; charset=utf-8")
            chemin = urlparse(self.path).path
            if chemin == "/":
                config = {"controle": etat["controle"], "lectureSeule": a.lecture_seule, "video": a.video,
                          "montrerTouches": a.montrer_touches, "titre": etat["titre"], "stats": a.stats,
                          "rogner": a.rogner, "proprietaire": self._role() == "proprietaire"}
                page = PAGE.replace("__CONFIG__", json.dumps(config, ensure_ascii=False)).encode()
                cookie = [("Set-Cookie", f"jeton={self._jeton_recu()}; HttpOnly; SameSite=Strict; Path=/")] if a.jeton else []
                self._envoyer(200, page, "text/html; charset=utf-8", cookie)
            elif chemin == "/flux":
                self._flux()
            elif chemin == "/arbre":
                profondeur = int(parse_qs(urlparse(self.path).query).get("profondeur", [a.arbre_profondeur])[0])
                if not etat["wda_tourne"]:
                    return self._envoyer(503, {"erreur": "Arbre des éléments : WDA ne tourne pas. "
                                                         "Relance avec --avec-wda (ou --video wda)."})
                try:
                    self._envoyer(200, {"lignes": lignes_arbre(etat["wda"].arbre(profondeur))})
                except Exception as e:
                    signaler(f"/arbre : {type(e).__name__} {e}")
                    self._envoyer(500, {"erreur": f"Arbre des éléments : {e}"})
            elif chemin == "/infos":
                try:
                    self._envoyer(200, etat["infos"]())
                except Exception as e:
                    signaler(f"/infos : {type(e).__name__} {e}")
                    self._envoyer(500, {"erreur": str(e)})
            elif chemin == "/ws":
                self._ws()
            elif chemin == "/son":
                self._son()
            elif chemin == "/sante":
                self._envoyer(200, etat["sante"]())
            elif chemin == "/note":
                self._envoyer(200, {"note": memoire(f"note:{a.udid}") or ""})
            elif chemin == "/activite":
                self._envoyer(200, etat["activite"].resume())
            elif chemin == "/capture.png":
                nom = time.strftime("capture-%Y%m%d-%H%M%S.png")
                try:
                    self._envoyer(200, etat["capturer"](), "image/png",
                                  [("Content-Disposition", f'attachment; filename="{nom}"')])
                except Exception as e:
                    signaler(f"/capture.png : {type(e).__name__} {e}")
                    self._envoyer(500, {"erreur": str(e)})
            else:
                self._envoyer(404, {"erreur": "introuvable"})

        def _flux(self):
            """La vidéo, en messages [longueur][type][données], tant que la page la lit."""
            self.close_connection = True
            abonne = etat["diffuseur"].abonner()
            try:
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Connection", "close")
                self.end_headers()
                while True:
                    msg = abonne.suivant()
                    if msg:
                        self.wfile.write(msg)
                        self.wfile.flush()
            except OSError:
                pass
            finally:
                abonne.fermer()

        def _son(self):
            """Le son, en messages [longueur][PCM], tant que la page l'écoute."""
            self.close_connection = True
            son = etat.get("son")
            if not son:
                return self._envoyer(503, {"erreur": "son indisponible dans ce mode vidéo"})
            file = son.abonner()
            try:
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Connection", "close")
                self.end_headers()
                while True:
                    self.wfile.write(file.get(timeout=15))
                    self.wfile.flush()
            except (OSError, queue.Empty):
                pass
            finally:
                son.desabonner(file)

        def _ws(self):
            self.close_connection = True
            if not self._meme_origine():
                return self._envoyer(403, {"erreur": "origine refusée"})
            hid = etat["hid"]
            if a.lecture_seule or not hid:
                return self._envoyer(403, {"erreur": "pas de doigt HID"})
            role = self._role()
            ws_accepter(self)
            try:
                while True:
                    msg = ws_lire(self.rfile)
                    if msg is None:
                        break
                    o = json.loads(msg)
                    if o.get("op") in ("d", "m", "u"):
                        # Le doigt du moment, relu à chaque geste : une relance de WDA le refait, et une page
                        # restée ouverte parlait sinon à l'ancien, fermé (taps sans effet).
                        try:
                            # « lever » sans position (un client en fermant sa connexion) : le doigt se lève là où
                            # il est. Avant, float(None) faisait perdre ce lever, et le doigt pouvait rester posé.
                            if o.get("x") is None or o.get("y") is None:
                                etat["hid"].envoyer({"op": o["op"]} if o["op"] == "u" else {"op": "u"})
                            else:
                                etat["hid"].envoyer({"op": o["op"], "x": float(o["x"]), "y": float(o["y"])})
                        except Exception as e:
                            signaler(f"websocket : geste perdu ({type(e).__name__} {e})")  # doigt en cours de relance
                            continue
                        if o["op"] != "u":
                            etat["diffuseur"].reveiller()
                        if o["op"] == "d":
                            etat["activite"].compter("touchers", role)
                        etat["maitre"].pousser("/hid", {"ordres": [o]})
            except Exception as e:
                signaler(f"websocket : {type(e).__name__} {e}")
            finally:
                try:
                    etat["hid"].envoyer({"op": "u"})  # jamais de doigt resté posé
                except Exception:
                    pass

        def do_POST(self):
            if not self._hote_permis():
                return self._envoyer(403, {"erreur": "adresse refusée"})
            if not self._autorise():
                return self._envoyer(403, {"erreur": "jeton requis"})
            if not self._meme_origine():
                return self._envoyer(403, {"erreur": "origine refusée"})
            if self.headers.get("Content-Type", "").split(";")[0].strip() != "application/json":
                self.close_connection = True  # le corps non lu serait pris pour la requête suivante
                return self._envoyer(415, {"erreur": "JSON attendu"})
            try:
                n = int(self.headers.get("Content-Length") or 0)
                corps = json.loads(self.rfile.read(n) or b"{}")
                chemin = urlparse(self.path).path
                role = self._role()
                volume = chemin == "/bouton" and corps.get("nom") in ("volumeUp", "volumeDown")
                if role != "proprietaire" and (volume or chemin in ("/redemarrer", "/maitre", "/preparer")):
                    return self._envoyer(403, {"erreur": "réservé au propriétaire"})
                if chemin in ("/hid", "/bouton", "/geste", "/presse", "/texte", "/tourner"):
                    etat["diffuseur"].reveiller()
                if chemin == "/hid":
                    # Les mêmes ordres que la WebSocket, en une requête : utilisable depuis une
                    # page qui pilote plusieurs iPhones à la fois (mosaïque).
                    if a.lecture_seule or not etat["hid"]:
                        return self._envoyer(403, {"erreur": "pas de doigt HID"})
                    for ordre in (corps.get("ordres") or [corps]):
                        if ordre.get("op") in ("d", "m", "u"):
                            if ordre.get("x") is None or ordre.get("y") is None:
                                if ordre["op"] == "u":  # lever sans position : là où est le doigt
                                    etat["hid"].envoyer({"op": "u"})
                                continue
                            etat["hid"].envoyer({"op": ordre["op"], "x": float(ordre["x"]), "y": float(ordre["y"])})
                    etat["activite"].compter("touchers", role, sum(o.get("op") == "d" for o in corps.get("ordres") or [corps]))
                    etat["maitre"].pousser("/hid", {"ordres": corps.get("ordres") or [corps]})
                    return self._envoyer(200, {"ok": True})
                if chemin == "/clef":
                    etat["diffuseur"].demander_clef()
                    return self._envoyer(200, {"ok": True})
                if chemin == "/cadence":
                    if "cadence" not in etat:
                        return self._envoyer(503, {"erreur": "instance pas encore prête"})
                    return self._envoyer(200, etat["cadence"](corps.get("ips"), corps.get("ips_cache")))
                if chemin == "/visible":
                    etat["visible"](bool(corps.get("visible", True)), str(corps.get("page", "")),
                                    bool(corps.get("partie")))
                    return self._envoyer(200, {"ok": True})
                if chemin == "/taille":
                    etat["taille"](int(corps["l"]), int(corps["h"]), int(corps.get("iw", 0)), int(corps.get("ih", 0)))
                    return self._envoyer(200, {"ok": True})
                if chemin == "/diag":
                    journal(f"page : {str(corps.get('texte'))[:400]}")
                    return self._envoyer(200, {"ok": True})
                if chemin == "/note":
                    memoire(f"note:{a.udid}", str(corps.get("note", ""))[:4000])
                    return self._envoyer(200, {"ok": True, "message": "Note enregistrée"})
                if chemin == "/maitre":
                    etat["maitre"].regler([adresse_session(s) for s in corps.get("suiveurs", [])])
                    return self._envoyer(200, {"suiveurs": etat["maitre"].suiveurs()})
                if chemin == "/tourner":
                    if a.lecture_seule:
                        return self._envoyer(403, {"erreur": "lecture seule"})
                    sens = corps.get("sens", "gauche")
                    hid_ou = etat["hid"]
                    r = (hid_ou.demander({"op": "tourner", "sens": sens}) if hid_ou
                         else outil(a, etat["tunnel"], "tourner", sens))
                    return self._envoyer(200, {"ok": True, "message": f"Orientation : {r['orientation']}"})
                if chemin == "/depot":
                    # Lit des fichiers de l'ordinateur : jamais depuis le réseau, même avec le jeton.
                    if not args_local(a.ecoute):
                        return self._envoyer(403, {"erreur": "dépôt de fichiers : seulement en local"})
                    if a.lecture_seule:
                        return self._envoyer(403, {"erreur": "lecture seule"})
                    deposes = []
                    for fichier in corps.get("fichiers", [])[:20]:
                        r = outil(a, etat["tunnel"], "envoyer", json.dumps([fichier, a.vers, None]), delai=600)
                        deposes.append(os.path.basename(r["chemin"]))
                    return self._envoyer(200, {"ok": True, "message": f"Déposé sur l'iPhone : {', '.join(deposes)}"})
                if chemin == "/presse":
                    hid_ou = etat["hid"]
                    if corps.get("sens") == "vers_ordinateur":
                        texte = (hid_ou.demander({"op": "presse_lire"}) if hid_ou
                                 else outil(a, etat["tunnel"], "presse_lire")).get("texte", "")
                        presse_papiers_ordinateur(texte)
                        return self._envoyer(200, {"ok": True, "message": f"Copié de l'iPhone ({len(texte)} caractères)"})
                    if not args_local(a.ecoute):
                        return self._envoyer(403, {"erreur": "presse-papiers de l'ordinateur : seulement en local"})
                    if a.lecture_seule:
                        return self._envoyer(403, {"erreur": "lecture seule"})
                    texte = presse_papiers_ordinateur()
                    if hid_ou:
                        hid_ou.demander({"op": "presse_ecrire", "texte": texte})
                    else:
                        outil(a, etat["tunnel"], "presse_ecrire", entree=texte)
                    return self._envoyer(200, {"ok": True, "message": f"Envoyé à l'iPhone ({len(texte)} caractères)"})
                if chemin == "/capture":
                    fichier = os.path.abspath(time.strftime("capture-%Y%m%d-%H%M%S.png"))
                    with open(fichier, "wb") as f:
                        f.write(etat["capturer"]())
                    print(f"Capture : {fichier}", flush=True)
                    return self._envoyer(200, {"ok": True, "fichier": fichier})
                if a.lecture_seule:
                    return self._envoyer(403, {"erreur": "lecture seule"})
                if chemin == "/relancer":
                    return self._envoyer(200, {"ok": True, "message": etat["relancer"]()})
                if chemin == "/preparer":
                    if not etat["wda_tourne"]:
                        return self._envoyer(503, {"erreur": "Réglages de ferme : il faut WDA (--video wda ou --avec-wda)"})
                    bilan = preparer_iphone(a, etat["wda"])
                    return self._envoyer(200, {"ok": True, "bilan": bilan, "message": " · ".join(
                        f"{nom} : {resultat}" for nom, resultat in bilan.items())})
                if chemin == "/redemarrer":
                    return self._envoyer(200, {"ok": True, "message": etat["redemarrer"]()})
                hid, wda = etat["hid"], etat["wda"]
                if chemin == "/geste":
                    pts = corps["points"]
                    if hid:
                        if len(pts) >= 2:
                            (x1, y1), (x2, y2) = pts[0], pts[-1]
                            hid.envoyer({"op": "s", "x1": x1, "y1": y1, "x2": x2, "y2": y2,
                                         "ms": int(corps.get("duree", 250))})
                        else:
                            x, y = pts[0]
                            hid.envoyer({"op": "d", "x": x, "y": y})
                            time.sleep(int(corps.get("duree", 60)) / 1000)
                            hid.envoyer({"op": "u"})
                    else:
                        if not wda.taille:
                            wda.preparer()
                        l, h = wda.taille
                        wda.geste([(round(fx * l), round(fy * h)) for fx, fy in pts], int(corps.get("duree", 60)))
                elif chemin == "/texte":
                    if not hid:
                        wda.taper(touches_webdriver(corps["texte"]))
                    else:
                        ignores = hid.demander({"op": "k", "texte": corps["texte"]}, 120).get("ignores", "")
                        if ignores and etat["wda_tourne"]:
                            wda.taper(touches_webdriver(ignores))  # WDA sait taper ce que le HID ne connaît pas
                        elif ignores:
                            visibles = "".join(c for c in ignores if c.isprintable())
                            return self._envoyer(200, {"ok": True, "message": f"Caractères non tapés : {visibles}"})
                elif chemin == "/bouton":
                    etat["bouton"](corps["nom"])
                else:
                    return self._envoyer(404, {"erreur": "introuvable"})
                journal(f"{chemin} {json.dumps(corps, ensure_ascii=False)[:120]}")
                etat["activite"].compter({"/geste": "touchers", "/texte": "textes", "/bouton": "boutons"}[chemin], role)
                if not volume:  # le son reste réglé iPhone par iPhone
                    etat["maitre"].pousser(chemin, corps)
                self._envoyer(200, {"ok": True})
            except Exception as e:
                signaler(f"{urlparse(self.path).path} : {type(e).__name__} {e}")
                self._envoyer(500, {"erreur": f"{type(e).__name__} : {e}"})

    return Gestionnaire


# --------------------------------------------------------------------------- mosaïque

PAGE_MOSAIQUE = r"""<!doctype html>
<html lang="fr"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Ferme d'iPhone</title>
<style>
  html, body { margin: 0; height: 100%; background: #111113; color: #ddd; font: 13px -apple-system, system-ui, sans-serif; }
  header { display: flex; gap: 6px; align-items: center; padding: 8px 12px; background: #1c1c1e; flex-wrap: wrap; }
  header strong { margin-right: 10px; }
  button { background: #2c2c2e; color: #eee; border: 0; border-radius: 6px; padding: 5px 9px; font: inherit; cursor: pointer; }
  button:hover { background: #3a3a3c; }
  button.actif { background: #2F6BFF; color: #fff; }
  #resume { margin-left: auto; color: #999; }
  table { border-collapse: collapse; width: 100%; }
  th, td { text-align: left; padding: 7px 12px; border-bottom: 1px solid #2c2c2e; }
  th { color: #999; font-weight: 500; }
  .ok { color: #6fd08c; } .attention { color: #f5b35c; } .injoignable { color: #f27474; }
  #grille { display: none; gap: 8px; padding: 8px; grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); }
  .tuile { background: #1c1c1e; border-radius: 8px; overflow: hidden; border: 2px solid transparent; }
  .tuile.maitre { border-color: #2F6BFF; }
  .tuile > div { display: flex; justify-content: space-between; align-items: center; padding: 4px 6px; gap: 6px; }
  iframe { display: block; width: 100%; height: 480px; border: 0; background: #000; }
  body.multi #liste { display: none; } body.multi #grille { display: grid; }
</style></head><body>
<header><strong>Ferme</strong>
  <button id="vue-liste" class="actif">Liste</button><button id="vue-multi">Multi-écrans</button>
  <span id="resume"></span></header>
<div id="liste"><table><thead><tr><th>iPhone</th><th>État</th><th>Dernière image</th><th>Doigt</th><th>WDA</th><th></th></tr></thead>
  <tbody id="lignes"></tbody></table></div>
<div id="grille"></div>
<script>
const SESSIONS = __SESSIONS__;
let maitre = null, etats = [];
const envoyer = (url, corps) => fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(corps) });
function action(i, chemin) {
  if (chemin === '/redemarrer' && !confirm('Redémarrer cet iPhone ?')) return;
  envoyer('/api/action', { index: i, chemin });
}
async function choisirMaitre(i) {
  maitre = maitre === i ? null : i;
  await envoyer('/api/maitre', { index: maitre });
  dessiner();
}
function bouton(texte, f) { const b = document.createElement('button'); b.textContent = texte; b.onclick = f; return b; }
function cellule(ligne, texte, classe) { const c = ligne.insertCell(); c.textContent = texte; if (classe) c.className = classe; return c; }
function dessiner() {
  const corps = document.getElementById('lignes'); corps.textContent = '';
  let ok = 0;
  etats.forEach((s, i) => {
    const l = corps.insertRow(), hs = s.etat === undefined;
    if (s.etat === 'ok') ok++;
    cellule(l, s.titre || SESSIONS[i].nom);
    cellule(l, hs ? 'injoignable' : s.etat === 'ok' ? 'en ligne' : 'à vérifier : ' + s.raisons.join(', '), hs ? 'injoignable' : s.etat);
    cellule(l, s.age_image == null ? '—' : Math.round(s.age_image) + ' s');
    cellule(l, hs ? '—' : s.doigt ? 'oui' : 'non');
    cellule(l, s.wda == null ? '—' : s.wda ? 'oui' : 'non');
    const c = l.insertCell();
    c.append(bouton('Relancer', () => action(i, '/relancer')), ' ', bouton('Redémarrer', () => action(i, '/redemarrer')), ' ',
             bouton('Réglages ferme', () => action(i, '/preparer')), ' ');
    const m = bouton('Maître', () => choisirMaitre(i)); m.classList.toggle('actif', maitre === i); c.append(m, ' ');
    c.append(bouton('Ouvrir', () => window.open(SESSIONS[i].adresse)));
  });
  document.getElementById('resume').textContent = `${ok} / ${etats.length} en ligne` + (maitre === null ? '' : ` · maître : ${etats[maitre]?.titre || SESSIONS[maitre].nom}`);
  document.querySelectorAll('.tuile').forEach((t, i) => {
    t.classList.toggle('maitre', maitre === i);
    t.querySelector('span').textContent = etats[i]?.titre || SESSIONS[i].nom;
    t.querySelector('button').classList.toggle('actif', maitre === i);
  });
}
function vue(multi) {
  document.body.classList.toggle('multi', multi);
  document.getElementById('vue-liste').classList.toggle('actif', !multi);
  document.getElementById('vue-multi').classList.toggle('actif', multi);
  const grille = document.getElementById('grille');
  if (multi && !grille.children.length) SESSIONS.forEach((s, i) => {
    const t = document.createElement('div'); t.className = 'tuile';
    const haut = document.createElement('div'), nom = document.createElement('span');
    haut.append(nom, bouton('Maître', () => choisirMaitre(i)));
    const f = document.createElement('iframe'); f.src = s.adresse; f.allow = 'autoplay';
    t.append(haut, f); grille.append(t);
  });
  dessiner();
}
document.getElementById('vue-liste').onclick = () => vue(false);
document.getElementById('vue-multi').onclick = () => vue(true);
async function lire() {
  try { const r = await (await fetch('/api/etat')).json(); etats = r.sessions; maitre = r.maitre; dessiner(); } catch (e) {}
}
lire(); setInterval(lire, 5000);
</script></body></html>"""


def lancer_mosaique(args):
    """Une page pour plusieurs sessions : leur santé, leurs écrans côte à côte, et le mode maître."""
    sessions = [adresse_session(s) for s in args.mosaique.split(",") if s.strip()]
    if len(sessions) < 1:
        raise SystemExit("--mosaique attend au moins une adresse (hote:port,hote:port).")
    etat = {"maitre": None}
    verrou = threading.Lock()
    liste = [{"adresse": s, "nom": urlparse(s).netloc} for s in sessions]
    page = PAGE_MOSAIQUE.replace("__SESSIONS__", json.dumps(liste, ensure_ascii=False)).encode()

    def regler_maitre(index):
        with verrou:
            ancien, etat["maitre"] = etat["maitre"], index
        if ancien is not None and ancien != index:
            appel_session(sessions[ancien], "/maitre", {"suiveurs": []})
        if index is not None:
            appel_session(sessions[index], "/maitre", {"suiveurs": [s for i, s in enumerate(sessions) if i != index]})

    def sante_de(adresse, sortie, i):
        try:
            sortie[i] = appel_session(adresse, "/sante", delai=4)
        except Exception as e:
            sortie[i] = {"erreur": str(e)}

    class Mosaique(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def _envoyer(self, code, corps, type_="application/json; charset=utf-8"):
            data = corps if isinstance(corps, bytes) else json.dumps(corps, ensure_ascii=False).encode()
            self.send_response(code)
            self.send_header("Content-Type", type_)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def _permis(self):
            """Le serveur écoute en local : seule sa propre page peut donner des ordres."""
            port = self.server.server_address[1]
            return self.headers.get("Host", "") in (f"127.0.0.1:{port}", f"localhost:{port}")

        def do_GET(self):
            if not self._permis():
                return self._envoyer(403, {"erreur": "adresse refusée"})
            if self.path == "/":
                return self._envoyer(200, page, "text/html; charset=utf-8")
            if self.path == "/api/etat":
                sortie = [None] * len(sessions)
                fils = [threading.Thread(target=sante_de, args=(s, sortie, i)) for i, s in enumerate(sessions)]
                for fil in fils:
                    fil.start()
                for fil in fils:
                    fil.join()
                return self._envoyer(200, {"sessions": sortie, "maitre": etat["maitre"]})
            self._envoyer(404, {"erreur": "introuvable"})

        def do_POST(self):
            port = self.server.server_address[1]
            if not self._permis() or self.headers.get("Origin") not in (f"http://127.0.0.1:{port}", f"http://localhost:{port}"):
                return self._envoyer(403, {"erreur": "origine refusée"})
            corps = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or b"{}")
            try:
                if self.path == "/api/maitre":
                    regler_maitre(corps.get("index"))
                elif self.path == "/api/action" and corps.get("chemin") in ("/relancer", "/redemarrer", "/preparer"):
                    appel_session(sessions[int(corps["index"])], corps["chemin"], {}, delai=120)
                else:
                    return self._envoyer(404, {"erreur": "introuvable"})
                self._envoyer(200, {"ok": True})
            except Exception as e:
                self._envoyer(500, {"erreur": str(e)})

    serveur = ThreadingHTTPServer(("127.0.0.1", args.port), Mosaique)
    serveur.daemon_threads = True
    url = f"http://127.0.0.1:{serveur.server_address[1]}/"
    print(f"Ferme : {len(sessions)} session(s) sur {url}  (Ctrl+C pour quitter)", flush=True)
    if not args.sans_fenetre:
        import webbrowser
        webbrowser.open(url)
    serveur.serve_forever()
    return 0


# --------------------------------------------------------------------------- fenêtre

def commande_distante(args, adresse):
    """Les commandes, jouées sur une session qui tourne sur une autre machine."""
    def demander(chemin, corps=None):
        requete = urllib.request.Request(
            adresse + chemin, data=None if corps is None else json.dumps(corps).encode(),
            method="GET" if corps is None else "POST",
            headers={"Content-Type": "application/json", "Origin": adresse})
        with urllib.request.urlopen(requete, timeout=60) as r:
            return json.loads(r.read() or b"{}")

    try:
        if args.infos:
            infos = demander("/infos").get("infos") or {}
            for cle, etiquette in ETIQUETTES_INFOS:
                if cle in infos:
                    print(f"{etiquette:<34} {infos[cle]}")
            return 0
        if args.arbre is not None:
            reponse = demander("/arbre?profondeur=%d" % args.arbre_profondeur)
            for ligne in (reponse.get("lignes") or reponse.get("arbre") or []):
                if not args.arbre or args.arbre.lower() in str(ligne).lower():
                    print(ligne)
            return 0
        if args.activite:
            afficher_activite(demander("/activite"))
            return 0
        if args.capture:
            fichier = demander("/capture", {}).get("fichier")
            print(f"Capture sur la machine distante : {fichier}")
            return 0
    except urllib.error.URLError as e:
        print(f"Session distante injoignable sur {adresse} : {e.reason}")
        return 1
    except Exception as e:
        print(f"Commande refusée par la session distante : {e}")
        return 1

    etat_distant = {"titre": args.titre or f"iPhone ({args.distant})"}
    print(f"Fenêtre sur {adresse}", flush=True)
    if not ouvrir_fenetre(adresse, args, etat_distant, 0.46, lambda: None):
        print("pywebview manque : python3 -m pip install pywebview")
        return 1
    return 0


def ouvrir_fenetre(url, args, etat, rapport, a_la_fermeture):
    """Fenêtre native à la taille de l'iPhone. Renvoie False si pywebview manque."""
    try:
        import webview
    except ImportError:
        return False
    hauteur = args.hauteur
    if not hauteur:
        try:
            hauteur = min(860, int(webview.screens[0].height * 0.85))
        except Exception:
            hauteur = 820
    barre_titre = 0 if args.sans_bordure else 28
    try:
        largeur_max = int(webview.screens[0].width * 0.9)
    except Exception:
        largeur_max = 1600
    url_fenetre = url + ("&" if "?" in url else "?") + "fenetre=1"
    fenetre = webview.create_window(etat["titre"], url_fenetre,
                                    width=round(hauteur * rapport), height=hauteur + barre_titre,
                                    x=args.x, y=args.y, fullscreen=args.plein_ecran, on_top=args.au_dessus,
                                    frameless=args.sans_bordure, easy_drag=False, background_color="#000000",
                                    min_size=(160, 300))

    def ajuster(l, h, iw, ih):
        """La fenêtre prend exactement la proportion de l'écran de l'iPhone : sans ça, une bande noire reste
        à droite ou en bas. La page redit sa taille après chaque redimensionnement, d'où les passes successives."""
        if args.plein_ecran or not ih or not iw:
            return
        ecart = round(ih * l / h) - iw
        journal(f"fenêtre : contenu {iw}×{ih}, image {l}×{h}, écart {ecart} px")
        if abs(ecart) <= 1:
            return
        try:  # on corrige la largeur, sauf si la fenêtre devient plus large que l'écran : on baisse la hauteur
            if ecart > 0 and fenetre.width + ecart > largeur_max:
                fenetre.resize(fenetre.width, fenetre.height - round(ecart * h / l))
            else:
                fenetre.resize(fenetre.width + ecart, fenetre.height)
        except Exception:
            pass
    etat["taille"] = ajuster
    # ⌘Q ou le bouton de fermeture : le système peut quitter sans rendre la main, on range dès la fermeture.
    fenetre.events.closed += a_la_fermeture
    webview.start()
    return True


# --------------------------------------------------------------------------- main

def options():
    p = argparse.ArgumentParser(
        prog="ios_scrcpy", formatter_class=argparse.RawDescriptionHelpFormatter,
        description="L'écran d'un iPhone dans une fenêtre, piloté à la souris et au clavier (comme scrcpy).",
        epilog="Variable IPHONE_CODE : code de l'iPhone, tapé au clavier HID quand iOS le demande.")
    g = p.add_argument_group("iPhone")
    g.add_argument("-u", "--udid", help="iPhone visé (sinon le seul branché)")
    g.add_argument("-l", "--lister", action="store_true", help="lister les iPhones branchés et quitter")
    g.add_argument("--relancer-usb", action="store_true",
                   help="relancer la prise USB de l'iPhone (comme un rebranchement ; sudo) et quitter")
    g.add_argument("--tunnel", choices=["natif", "go-ios"], default="natif" if SYSTEME == "Darwin" else "go-ios",
                   help="tunnel iOS 17+ : natif (celui de macOS, sans sudo) ou go-ios (« sudo ios tunnel start »)")
    g.add_argument("--hote", default="127.0.0.1",
                   help="adresse de WDA : 127.0.0.1 (USB) ou l'IP de l'iPhone en Wi-Fi (WDA déjà lancé)")
    g.add_argument("--port-wda", type=int, default=8100, help="port de l'API WDA (8100)")
    g.add_argument("--port-video", type=int, default=9100, help="port du flux MJPEG de WDA (9100)")
    g.add_argument("--ne-pas-lancer", action="store_true", help="ne jamais lancer WDA, seulement s'y brancher")
    g.add_argument("--garder-wda", action="store_true",
                   help="à l'arrêt, laisser WDA tourner sur l'iPhone : l'instance suivante s'y rebranche en 1 à 2 s "
                        "au lieu de relancer XCTest (~15 s par iPhone)")
    g.add_argument("--bundle", help="app WDA à lancer (sinon trouvée parmi les apps installées)")
    g.add_argument("--ipa-wda", metavar="FICHIER.ipa",
                   help="WDA signé, installé tout seul s'il manque sur l'iPhone (par défaut ~/.config/ios-scrcpy/wda.ipa "
                        "ou $IOS_SCRCPY_WDA_IPA) ; un iPhone absent de son profil de signature est signalé")
    g.add_argument("-a", "--app", metavar="BUNDLE", help="ouvrir cette app au démarrage (ex. com.apple.Preferences)")

    g = p.add_argument_group("vidéo")
    g.add_argument("--video", choices=MODES_VIDEO, default="quicktime" if SYSTEME == "Darwin" else "wda",
                   help="source : wda, quicktime (macOS, Linux avec qvh), coredevice (service d'affichage), captures")
    g.add_argument("--ips", type=int, default=60, help="images par seconde demandées (60 ; captures : ~1 au plus)")
    g.add_argument("--ips-cache", type=int, default=2, help="wda : images par seconde fenêtre cachée (2)")
    g.add_argument("-q", "--qualite", type=int, default=60, help="wda : qualité JPEG 1-100 (60)")
    g.add_argument("--debit", type=float, metavar="MBITS",
                   help="quicktime : débit H.264 (20) ; coredevice : débit maximal annoncé à l'iPhone (60) ; "
                        "wda --h264 : débit visé par l'encodeur de l'iPhone (6)")
    g.add_argument("--echelle-cache", type=int, metavar="POURCENT",
                   help="wda --h264 : taille de l'image quand aucune page ne regarde en grand (vignettes ; sinon --echelle)")
    g.add_argument("--debit-cache", type=float, metavar="MBITS",
                   help="wda --h264 : débit quand aucune page ne regarde en grand (vignettes ; sinon --debit)")
    g.add_argument("--h264", action="store_true",
                   help="wda : vidéo H.264 encodée par l'iPhone (WDA du fork) au lieu du MJPEG ; https requis hors de cette machine")
    g.add_argument("-m", "--max-taille", type=int, metavar="PX",
                   help="wda, quicktime : plus grand côté de l'image en pixels (ex. 1280) ; remplace --echelle")
    g.add_argument("--echelle", type=int, help="wda, quicktime : taille de l'image en %% de l'écran (wda 75, quicktime 100)")
    g.add_argument("--motion-idr", action="store_true",
                   help="coredevice : forcer une image clef par seconde pendant les mouvements (peut bloquer l'encodeur)")
    g.add_argument("--qvh", help="Linux, mode quicktime : chemin de qvh")
    g.add_argument("--rogner", default="auto", metavar="auto|non|LxH",
                   help="partie de l'image à garder : mesurée (auto), tout (non), ou une taille exacte (1125x2436)")
    g.add_argument("--modes", action="store_true", help="décrire chaque mode vidéo (cadence, image, discrétion) et quitter")
    g.add_argument("--son", action="store_true", help="écouter le son de l'iPhone (mode quicktime)")
    g.add_argument("--stats", action="store_true", help="afficher la cadence réelle dans la fenêtre (Ctrl+I)")

    g = p.add_argument_group("contrôle")
    g.add_argument("--controle", choices=["hid", "wda"], default="hid",
                   help="hid : doigt en direct (défaut) ; wda : gestes rejoués par WDA (mode vidéo wda seulement)")
    g.add_argument("-n", "--lecture-seule", action="store_true", help="voir sans pouvoir toucher")
    g.add_argument("--suiveurs", metavar="ADRESSES",
                   help="mode maître : rejouer ce qui est fait ici sur ces sessions (hote:port,hote:port)")
    g.add_argument("--clavier", choices=["azerty", "qwerty"], default="azerty",
                   help="disposition du clavier réglée sur l'iPhone (azerty)")
    g.add_argument("--avec-wda", action="store_true",
                   help="lancer WDA en plus de la vidéo choisie : l'arbre des éléments devient lisible (Ctrl+E)")
    g.add_argument("--montrer-touches", action="store_true", help="afficher un rond là où le doigt se pose")
    g.add_argument("--verrouiller-a-la-fin", action="store_true", help="verrouiller l'iPhone en quittant")

    g = p.add_argument_group("fenêtre")
    g.add_argument("--titre", help="titre de la fenêtre (nom de l'iPhone par défaut)")
    g.add_argument("-f", "--plein-ecran", action="store_true", help="plein écran")
    g.add_argument("-T", "--au-dessus", action="store_true", help="toujours au-dessus des autres fenêtres")
    g.add_argument("--sans-bordure", action="store_true", help="fenêtre sans barre de titre")
    g.add_argument("--x", type=int, help="position horizontale de la fenêtre")
    g.add_argument("--y", type=int, help="position verticale de la fenêtre")
    g.add_argument("--hauteur", type=int, help="hauteur de la fenêtre en pixels (largeur selon l'écran)")
    g.add_argument("--navigateur", action="store_true", help="ouvrir dans le navigateur plutôt qu'une fenêtre")
    g.add_argument("--sans-fenetre", action="store_true", help="aucune fenêtre (avec -r, ou pour --ecoute)")

    g = p.add_argument_group("enregistrement et capture")
    g.add_argument("-r", "--enregistrer", metavar="FICHIER.mp4", help="enregistrer la vidéo (ffmpeg)")
    g.add_argument("-c", "--capture", metavar="FICHIER.png", help="une capture d'écran, puis quitter")
    g.add_argument("--limite", type=int, metavar="SECONDES", help="quitter au bout de ce temps")

    g = p.add_argument_group("réseau")
    g.add_argument("--port", type=int, default=0, help="port de la page locale (0 = libre au hasard)")
    g.add_argument("--web", nargs="?", type=int, const=8700, metavar="PORT",
                   help="ouvrir aussi l'écran dans un navigateur, depuis le réseau (port 8700 par défaut) : "
                        "la même page que l'app, même contrôle, sans jeton")
    g.add_argument("--ecoute", default="127.0.0.1", help="0.0.0.0 pour ouvrir l'écran au réseau (jeton exigé)")
    g.add_argument("--jeton", help="jeton d'accès à la page (créé au hasard si --ecoute n'est pas local)")
    g.add_argument("--sans-jeton", action="store_true", help="page ouverte sans jeton (réseau de confiance)")
    g.add_argument("--jeton-equipe", metavar="JETON",
                   help="second jeton, pour l'équipe : ni volume de l'iPhone, ni redémarrage, ni mode maître")
    g.add_argument("--ferme", metavar="FICHIER.json",
                   help="garder plusieurs iPhones (un processus chacun, démarrés un à la fois, relancés seuls) ; "
                        "page et API sur --port (8700)")
    g.add_argument("--mosaique", metavar="ADRESSES",
                   help="une page pour plusieurs sessions (hote:port,hote:port) : santé, multi-écrans, mode maître")
    g.add_argument("--tunnel-port", type=int, default=int(os.environ.get("IOS_TUNNEL_PORT") or 0),
                   help="partager le tunnel go-ios déjà en route, par son port d'information (28100) "
                        "au lieu d'en lancer un pour cet iPhone")

    g = p.add_argument_group("supervision (sans fenêtre, puis quitter)")
    g.add_argument("--infos", action="store_true", help="fiche de l'iPhone : iOS, stockage, batterie, Wi-Fi, opérateur")
    g.add_argument("--journal", nargs="?", const="", metavar="FILTRE", help="journal système en direct (filtre facultatif)")
    g.add_argument("--apps", action="store_true", help="lister les apps installées")
    g.add_argument("--installer", metavar="FICHIER.ipa", help="installer une app")
    g.add_argument("--desinstaller", metavar="BUNDLE", help="désinstaller une app")
    g.add_argument("--fermer", metavar="BUNDLE", help="fermer une app ouverte")
    g.add_argument("--envoyer", metavar="FICHIER", action="append",
                   help="déposer un fichier sur l'iPhone (avec --vers : dans le dossier de cette app)")
    g.add_argument("--importer", metavar="FICHIER_OU_DOSSIER", nargs="+",
                   help="mettre des photos et vidéos dans la pellicule, par WDA (le premier arrive en tête)")
    g.add_argument("--recuperer", metavar="CHEMIN", help="récupérer un fichier de l'iPhone")
    g.add_argument("--fichiers", nargs="?", const="", metavar="DOSSIER", help="lister un dossier de l'iPhone")
    g.add_argument("--vers", metavar="BUNDLE", help="app dont on ouvre le dossier (sinon l'espace média partagé)")
    g.add_argument("--tourner", choices=["gauche", "droite"], help="tourner l'écran d'un quart de tour")
    g.add_argument("--arbre", nargs="?", const="", metavar="FILTRE",
                   help="lister les éléments affichés (WDA) ; le filtre garde les lignes qui le contiennent")
    g.add_argument("--arbre-profondeur", type=int, default=8, metavar="N",
                   help="profondeur de l'arbre des éléments (8) : au-delà, la lecture devient très lente")

    g.add_argument("--activite", action="store_true", help="ce qui a été fait sur l'iPhone, par jour et par rôle")
    g = p.add_argument_group("outils")
    dossier = os.path.dirname(os.path.abspath(__file__))
    a_cote = os.path.join(dossier, "bin", "ios.exe" if SYSTEME == "Windows" else "ios")
    g.add_argument("--ios", default=a_cote if os.path.exists(a_cote) else (shutil.which("ios") or "ios"),
                   help="chemin de go-ios 1.3+ (par défaut bin/ios à côté du script, sinon celui du PATH)")
    g.add_argument("--python-pmd3", default=sys.executable, help="Python où pymobiledevice3 est installé")
    g.add_argument("--distant", metavar="ADRESSE",
                   help="ouvrir la fenêtre sur un écran servi ailleurs (ex. 192.0.2.10:8700), "
                        "sans toucher à un iPhone branché ici")
    g.add_argument("-v", "--verbeux", action="store_true", help="tout afficher")
    g.add_argument("-V", "--version", action="version", version=f"ios_scrcpy {VERSION}")
    a = p.parse_args()
    if a.son and a.video != "quicktime":
        p.error("--son ne marche qu'avec --video quicktime")
    if a.rogner not in ("auto", "non"):
        try:
            a.rogner = [int(n) for n in a.rogner.lower().split("x")]
            assert len(a.rogner) == 2
        except Exception:
            p.error("--rogner attend auto, non, ou une taille comme 1125x2436")
    if a.video == "captures" and a.ips == 60:
        a.ips = 1
    return a


# --------------------------------------------------------------------------- ferme

# Plusieurs iPhones gardés par un seul programme : un processus ios-scrcpy par iPhone (une panne ne touche que
# lui), un chef d'orchestre qui les démarre UN À LA FOIS (démarrés ensemble, les iPhones se croient près d'un
# terminal de paiement et ouvrent tous Apple Pay), les surveille et ne relance que celui qui en a besoin, avec
# des attentes qui s'allongent. Inspiré d'Octo (Android) et de Yapster (CoreDevice).
FERME_PRET_MAX = 45        # s : pas prêt après ça, on relance
FERME_MUET_MAX = 45        # s : en panne (santé mauvaise ou injoignable) pendant ça, on relance
FERME_ADOPTION = 5.0       # s : entre deux recherches d'iPhones branchés absents de la ferme
FERME_ECART = 2.0          # s : entre la fin d'un démarrage et le début du suivant
FERME_GRACE_USB = 10       # s : absent de l'USB moins longtemps qu'un clignotement ne compte pas
FERME_ATTENTES = (0, 15, 30, 60)   # s : avant de relancer après 1, 2, 3, 4+ échecs d'affilée
FERME_STABLE = 180         # s : une session qui tient ça remet les compteurs à zéro
FERME_ARRET_MAX = 15       # s : arrêt demandé poliment, puis le groupe est tué
FERME_REPOS = 60           # s sans personne (ni page, ni toucher) avant de reverrouiller l'iPhone


def usbmux_branches(delai=3):
    """Les numéros de série des iPhones branchés en USB, demandés directement à usbmuxd (aucun programme lancé,
    quelques ms). None si usbmuxd ne répond pas : on ne conclut rien."""
    import plistlib
    try:
        if os.name == "nt":
            s = socket.create_connection(("127.0.0.1", 27015), timeout=delai)
        else:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.settimeout(delai)
            s.connect("/var/run/usbmuxd")
        with s:
            corps = plistlib.dumps({"MessageType": "ListDevices", "ClientVersionString": "ios-scrcpy",
                                    "ProgName": "ios-scrcpy"})
            s.sendall(struct.pack("<IIII", 16 + len(corps), 1, 8, 1) + corps)

            def lire(n):
                donnees = b""
                while len(donnees) < n:
                    morceau = s.recv(n - len(donnees))
                    if not morceau:
                        raise OSError("usbmuxd a fermé")
                    donnees += morceau
                return donnees
            longueur = struct.unpack("<IIII", lire(16))[0]
            reponse = plistlib.loads(lire(longueur - 16))
    except (OSError, ValueError, struct.error):
        return None
    branches = set()
    for d in reponse.get("DeviceList", []):
        p = d.get("Properties", {})
        if p.get("ConnectionType", "USB") == "USB" and p.get("SerialNumber"):
            branches.add(p["SerialNumber"].replace("-", "").upper())
    return branches


class FileDemarrage:
    """Une seule place, servie dans l'ordre d'arrivée, avec un écart entre deux démarrages."""

    def __init__(self, ecart=FERME_ECART):
        self.ecart = ecart
        self.cond = threading.Condition()
        self.attente = deque()
        self.occupee = False
        self.liberee = 0.0

    def entrer(self, qui, encore=lambda: True):
        """Attend son tour ; False si on n'en veut plus en route (fermeture demandée)."""
        with self.cond:
            self.attente.append(qui)
            try:
                while True:
                    if not encore():
                        return False
                    reste = self.liberee + self.ecart - time.time()
                    if not self.occupee and self.attente[0] is qui and reste <= 0:
                        self.occupee = True
                        return True
                    self.cond.wait(timeout=max(0.1, min(1.0, reste)) if reste > 0 else 1.0)
            finally:
                self.attente.remove(qui)
                self.cond.notify_all()

    def sortir(self):
        with self.cond:
            self.occupee = False
            self.liberee = time.time()
            self.cond.notify_all()

    def en_attente(self):
        with self.cond:
            return [t.nom for t in self.attente]


class TelephoneFerme:
    """Un iPhone de la ferme : son processus ios-scrcpy, son état, ses relances."""

    def __init__(self, chef, config, index):
        self.chef = chef
        self.udid = config["udid"]
        self.cle = self.udid.replace("-", "").upper()
        self.nom = config.get("nom") or self.udid
        self.port = int(config.get("port") or 8750 + 10 * index)
        self.options = [str(o) for o in config.get("options", [])]
        self.config = config
        self.jeton = config.get("jeton") or chef.jeton_de(self.udid)
        self.voulu = False
        self.etat = "fermé"
        self.message = ""
        self.depuis = time.time()
        self.proc = None
        self.lance_a = 0.0
        self.echecs = 0
        self.rapides = deque()      # heures des sorties rapides (moins de 60 s de vie)
        self.niveau_clignote = 0
        self.attendre_jusqua = 0.0
        self.absent_depuis = None
        self.relances = 0
        self.deverrouille = False   # ce que la ferme a fait en dernier : déverrouillé (en service) ou verrouillé
        self.dernier_usage = 0.0
        self.garder_jusqua = 0.0    # déverrouillé à la demande (API) jusqu'à cette heure
        self.verrou_ecran = threading.Lock()
        self.reveil = threading.Event()
        self.journal = os.path.join(chef.dossier_journaux, f"{re.sub(r'[^A-Za-z0-9_.-]', '_', self.nom)}.log")
        threading.Thread(target=self.boucle, daemon=True, name=f"ferme-{self.nom}").start()

    # ---- état
    def regler(self, etat, message=""):
        if (etat, message) != (self.etat, self.message):
            self.etat, self.message, self.depuis = etat, message, time.time()

    def url(self):
        valeurs = {**{k: v for k, v in self.config.items() if isinstance(v, (str, int))},
                   "hote": self.chef.hote_public, "port": self.port, "jeton": self.jeton, "nom": self.nom,
                   "udid": self.udid}
        try:
            return self.chef.modele_url.format(**valeurs)
        except (KeyError, ValueError):
            return f"http://{self.chef.hote_public}:{self.port}/?jeton={self.jeton}"

    def resume(self):
        return {"nom": self.nom, "udid": self.udid, "etat": self.etat, "message": self.message,
                "depuis": round(time.time() - self.depuis), "voulu": self.voulu, "relances": self.relances,
                "verrouille": not self.deverrouille,
                "url": self.url() if self.etat == "prêt" else None,
                "pid": self.proc.pid if self.proc and self.proc.poll() is None else None}

    def ouvrir(self):
        self.voulu = True
        self.echecs, self.attendre_jusqua = 0, 0.0
        self.reveil.set()

    def fermer(self):
        self.voulu = False
        self.reveil.set()

    # ---- écran : verrouillé au repos, déverrouillé quand on s'en sert ; WDA reste lancé
    def verrouiller(self):
        with self.verrou_ecran:
            try:
                appel_session(self.adresse(), "/bouton", {"nom": "verrouiller"}, delai=30)
            except Exception:
                pass
            self.deverrouille = False

    def deverrouiller(self):
        with self.verrou_ecran:
            self.dernier_usage = time.time()
            if self.deverrouille:
                return
            try:
                appel_session(self.adresse(), "/bouton", {"nom": "deverrouiller"}, delai=15)
                self.deverrouille = True
            except Exception:
                pass

    def suivre_usage(self, s):
        """Déverrouille quand quelqu'un regarde l'écran ou l'a demandé ; reverrouille après FERME_REPOS s sans
        personne (ni page ouverte, ni suiveur, ni toucher récent)."""
        maintenant = time.time()
        demande = s.get("regardee") or s.get("suiveurs") or maintenant < self.garder_jusqua
        if demande and not self.deverrouille:
            self.deverrouiller()
        inactif = s.get("inactif")
        if demande or (inactif is not None and inactif < self.chef.repos):
            self.dernier_usage = maintenant
        elif self.deverrouille and maintenant - self.dernier_usage >= self.chef.repos:
            self.verrouiller()

    # ---- processus
    def adresse(self):
        return f"http://127.0.0.1:{self.port}/?jeton={self.jeton}"

    def sante(self):
        try:
            return appel_session(self.adresse(), "/sante", delai=2)
        except Exception:
            return None

    def vivant(self):
        return self.proc is not None and self.proc.poll() is None

    def lancer(self):
        try:
            if os.path.getsize(self.journal) > 4_000_000:
                os.replace(self.journal, self.journal + ".1")
        except OSError:
            pass
        env = dict(os.environ)
        code = self.chef.code(self.config.get("fichier_code"))
        if code:
            env["IPHONE_CODE"] = code
        commande = [sys.executable, os.path.abspath(__file__), "-u", self.udid, "--sans-fenetre",
                    "--ecoute", self.chef.ecoute_sessions, "--port", str(self.port), "--jeton", self.jeton,
                    *self.chef.options, *self.options]
        sortie = open(self.journal, "a", buffering=1)
        sortie.write(f"\n===== {time.strftime('%F %T')} démarrage (relance {self.relances}) =====\n")
        # Groupe à part : la relance à froid tue tout ce que la session a lancé (redirections, runwda…).
        self.proc = lancer(commande, stdin=subprocess.DEVNULL, stdout=sortie, stderr=subprocess.STDOUT,
                           env=env, start_new_session=True)
        sortie.close()
        self.lance_a = time.time()

    def derniere_ligne(self):
        """Pourquoi la session s'est arrêtée : tuée par un signal, sinon sa dernière ligne qui dit quelque chose
        (pas l'adresse ni le jeton)."""
        rc = self.proc.returncode if self.proc else None
        if rc is not None and rc < 0:
            return f"tuée (signal {-rc})"
        try:
            with open(self.journal, "rb") as f:
                f.seek(max(0, os.path.getsize(self.journal) - 4000))
                lignes = [l.strip() for l in f.read().decode("utf-8", "replace").splitlines()
                          if l.strip() and not l.startswith((" ", "http", "Ouvert au réseau", "iPhone :", "====="))]
            return re.sub(r"jeton[ :=]+\S+", "jeton …", lignes[-1])[:200] if lignes else f"code {rc}"
        except OSError:
            return f"code {rc}"

    def tuer(self, poli):
        """poli : arrêt demandé à la session (elle ferme WDA, verrouille si demandé), le groupe ensuite."""
        p = self.proc
        if not p or p.poll() is not None:
            return
        try:
            if poli:
                p.send_signal(signal.SIGTERM)
                p.wait(timeout=FERME_ARRET_MAX)
                return
            os.killpg(p.pid, signal.SIGTERM)
            p.wait(timeout=2)
        except (subprocess.TimeoutExpired, OSError):
            pass
        try:
            os.killpg(p.pid, signal.SIGKILL)
            p.wait(timeout=5)
        except (OSError, subprocess.TimeoutExpired):
            pass

    # ---- relances
    def echec(self, cause, vie):
        """Note un échec et fixe l'attente avant la prochaine tentative."""
        self.echecs += 1
        maintenant = time.time()
        if vie < 60:
            self.rapides.append(maintenant)
        while self.rapides and maintenant - self.rapides[0] > 600:
            self.rapides.popleft()
        attente = FERME_ATTENTES[min(self.echecs, len(FERME_ATTENTES)) - 1]
        if len(self.rapides) >= 6:  # clignote : 6 sorties rapides en 10 min
            self.niveau_clignote += 1
            self.rapides.clear()
            attente = max(attente, min(60, 10 * 2 ** (self.niveau_clignote - 1)))
        self.attendre_jusqua = maintenant + attente
        self.chef.noter(self, cause, f"nouvel essai dans {attente} s" if attente else "nouvel essai tout de suite")

    def pause(self, secondes):
        self.reveil.wait(secondes)
        self.reveil.clear()

    def boucle(self):
        while not self.chef.arret:
            if not self.voulu:
                if self.vivant():
                    self.regler("arrêt")
                    self.tuer(poli=True)
                    self.chef.noter(self, "fermé à la demande", "")
                self.regler("fermé")
                self.pause(5)
                continue
            branche = self.chef.branche(self.cle)
            if branche is False:
                self.absent_depuis = self.absent_depuis or time.time()
                if time.time() - self.absent_depuis >= FERME_GRACE_USB:
                    self.regler("débranché", "absent de l'USB : rebranche-le (câble, hub)")
                elif self.etat != "débranché":
                    self.regler("recherche", "pas vu sur l'USB, on attend quelques secondes")
                self.pause(2)
                continue
            self.absent_depuis = None
            if time.time() < self.attendre_jusqua:
                self.regler("en panne", f"{self.message_panne} · nouvel essai dans "
                                        f"{round(self.attendre_jusqua - time.time())} s")
                self.pause(min(2, self.attendre_jusqua - time.time()))
                continue
            self.demarrer_puis_surveiller()

    message_panne = ""

    def demarrer_puis_surveiller(self):
        self.regler("en file", "attend son tour (un démarrage à la fois)")
        if not self.chef.file.entrer(self, encore=lambda: self.voulu and not self.chef.arret):
            return
        pret = False
        try:
            self.regler("démarrage")
            self.lancer()
            fin = self.lance_a + FERME_PRET_MAX
            while time.time() < fin and self.vivant() and self.voulu and not self.chef.arret:
                s = self.sante()
                if s and s.get("etat") == "ok":
                    pret = True
                    break
                time.sleep(1)
        finally:
            self.chef.file.sortir()
        if not self.voulu or self.chef.arret:
            return
        if not pret:
            cause = (f"pas prête après {FERME_PRET_MAX} s" if self.vivant()
                     else f"arrêtée au démarrage : {self.derniere_ligne() or 'sans message'}")
            self.tuer(poli=False)
            self.relances += 1
            self.message_panne = cause
            self.echec(cause, time.time() - self.lance_a)
            return
        self.regler("prêt")
        if self.echecs:
            self.chef.noter(self, "repartie", f"prête en {round(time.time() - self.lance_a)} s")
        if self.chef.verrouiller_au_repos:
            # WDA est lancé (il a fallu le code pour XCTest) : l'iPhone retourne au repos, verrouillé.
            self.verrouiller()
        elif self.chef.deverrouiller:
            try:
                appel_session(self.adresse(), "/bouton", {"nom": "deverrouiller"}, delai=10)
            except Exception:
                pass
        self.surveiller()

    def surveiller(self):
        mauvais_depuis = None
        stable = False
        while self.voulu and not self.chef.arret and self.vivant():
            self.pause(3)
            if not self.voulu or self.chef.arret or not self.vivant():
                break
            if self.chef.branche(self.cle) is False:
                self.absent_depuis = self.absent_depuis or time.time()
                if time.time() - self.absent_depuis >= FERME_GRACE_USB:
                    self.tuer(poli=False)
                    self.chef.noter(self, "débranché de l'USB", "session arrêtée, reprise au retour")
                    return
                continue
            self.absent_depuis = None
            s = self.sante()
            if s and s.get("etat") == "ok":
                mauvais_depuis = None
                self.regler("prêt")
                if self.chef.verrouiller_au_repos:
                    self.suivre_usage(s)
                if not stable and time.time() - self.lance_a >= FERME_STABLE:
                    stable = True
                    self.echecs, self.niveau_clignote = 0, 0
                    self.rapides.clear()
                continue
            mauvais_depuis = mauvais_depuis or time.time()
            raison = "; ".join(s.get("raisons") or []) if s else "session injoignable"
            self.regler("prêt", f"attention : {raison}")
            if time.time() - mauvais_depuis >= FERME_MUET_MAX:
                self.tuer(poli=False)
                self.relances += 1
                self.message_panne = f"{raison} depuis {FERME_MUET_MAX} s"
                self.echec(self.message_panne, time.time() - self.lance_a)
                return
        if self.voulu and not self.chef.arret and not self.vivant():
            self.relances += 1
            self.message_panne = f"session arrêtée : {self.derniere_ligne() or 'sans message'}"
            self.echec(self.message_panne, time.time() - self.lance_a)


class ChefFerme:
    def __init__(self, args, config, chemin_config):
        self.args = args
        self.arret = False
        base = os.path.dirname(os.path.abspath(chemin_config))
        self.dossier_journaux = os.path.expanduser(config.get("journaux") or os.path.join(base, "journaux"))
        os.makedirs(self.dossier_journaux, exist_ok=True)
        os.chmod(self.dossier_journaux, 0o700)  # les journaux des sessions contiennent leurs jetons
        self.fichier_etat = os.path.join(self.dossier_journaux, "jetons.json")
        try:
            with open(self.fichier_etat) as f:
                self.jetons = json.load(f)
        except (OSError, ValueError):
            self.jetons = {}
        self.options = [str(o) for o in config.get("options", ["--video", "wda"])]
        self.fichier_code = os.path.expanduser(config["fichier_code"]) if config.get("fichier_code") else None
        self.ecoute_sessions = config.get("ecoute", "127.0.0.1")
        self.hote_public = config.get("hote") or ("127.0.0.1" if self.ecoute_sessions in ("127.0.0.1", "localhost")
                                                  else socket.gethostname())
        self.modele_url = config.get("url") or "http://{hote}:{port}/?jeton={jeton}"
        self.deverrouiller = bool(config.get("deverrouiller", bool(self.fichier_code)))
        # Par défaut : verrouillé au repos, WDA lancé ; déverrouillé quand on regarde l'écran ou par l'API.
        self.verrouiller_au_repos = bool(config.get("verrouiller_au_repos", True))
        self.repos = float(config.get("repos", FERME_REPOS))
        self.file = FileDemarrage(float(config.get("ecart", FERME_ECART)))
        self.evenements = deque(maxlen=300)
        self.journal_ferme = os.path.join(self.dossier_journaux, "ferme.log")
        self._branches, self._branches_t = None, 0.0
        self._verrou_usb = threading.Lock()
        self.telephones = []
        for i, t in enumerate(config.get("telephones", [])):
            self.telephones.append(TelephoneFerme(self, t, i))
        # « adopter_nouveaux » : un iPhone branché qui n'est pas dans la ferme y entre tout seul (après « Se fier »).
        # « ignorer » : des UDID à ne jamais adopter (un iPhone perso branché pour charger…).
        self.chemin_config = os.path.abspath(os.path.expanduser(chemin_config))
        self.ignorer = {str(u).replace("-", "").upper() for u in config.get("ignorer", [])}
        self.adoptions = {}  # clé usbmuxd → où en est l'adoption
        self._verrou_config = threading.Lock()
        if config.get("adopter_nouveaux"):
            threading.Thread(target=self.boucle_adoption, daemon=True, name="ferme-adoption").start()
        with open(self.fichier_etat, "w") as f:
            json.dump(self.jetons, f)
        os.chmod(self.fichier_etat, 0o600)
        if config.get("ouvrir_au_demarrage"):
            for t in self.telephones:
                if not t.config.get("desactive"):  # « desactive » : jamais ouvert tout seul (code inconnu…)
                    t.ouvrir()

    def jeton_de(self, udid):
        if udid not in self.jetons:
            self.jetons[udid] = secrets.token_urlsafe(9)
        return self.jetons[udid]

    def code(self, fichier=None):
        """Le code des iPhones : relu à chaque lancement, jamais écrit ailleurs ni journalisé. Un iPhone peut avoir
        son propre fichier (« fichier_code » dans sa ligne)."""
        fichier = os.path.expanduser(fichier) if fichier else self.fichier_code
        if fichier:
            try:
                with open(fichier) as f:
                    return f.read().strip()
            except OSError:
                return os.environ.get("IPHONE_CODE", "")
        return os.environ.get("IPHONE_CODE", "")

    def branche(self, cle):
        """True / False, ou None si usbmuxd ne répond pas. Une seule question à usbmuxd par seconde pour tous."""
        with self._verrou_usb:
            if time.time() - self._branches_t > 1:
                self._branches, self._branches_t = usbmux_branches(), time.time()
            return None if self._branches is None else cle in self._branches

    def noter(self, tel, cause, suite):
        ligne = {"heure": time.strftime("%F %T"), "tel": getattr(tel, "nom", tel), "cause": cause, "suite": suite}
        self.evenements.append(ligne)
        signaler(f"{tel.nom} : {cause}" + (f" ({suite})" if suite else ""))
        try:
            with open(self.journal_ferme, "a") as f:
                f.write(json.dumps(ligne, ensure_ascii=False) + "\n")
        except OSError:
            pass

    # ---- iPhones branchés qui ne sont pas encore dans la ferme
    def boucle_adoption(self):
        while not self.arret:
            time.sleep(FERME_ADOPTION)
            branches = usbmux_branches()
            if not branches:
                continue
            connus = {t.cle for t in self.telephones} | self.ignorer | set(self.adoptions)
            for cle in sorted(branches - connus):
                self.adoptions[cle] = "détecté"
                threading.Thread(target=self.adopter, args=(cle,), daemon=True, name=f"adoption-{cle[-6:]}").start()

    def adopter(self, cle):
        udid = f"{cle[:8]}-{cle[8:]}" if len(cle) == 24 else cle.lower()
        reussi = False
        try:
            self.noter(udid, "nouvel iPhone branché", "")
            if not self.jumeler(udid, cle):
                return
            nom = self.nom_libre(udid, cle)
            # Mode développeur, image développeur et WDA ici, sans limite de temps : la ferme ne laisse que
            # FERME_PRET_MAX à une session pour être prête, trop peu pour un iPhone neuf.
            a = argparse.Namespace(**vars(self.args))
            a.udid, a.bundle = udid, None
            self.adoptions[cle] = "préparation"
            self.noter(nom, "préparation : mode développeur, image développeur, WDA", "")
            assurer_mode_developpeur(a, annoncer=lambda texte: self.noter(nom, texte, ""))
            for essai in range(3):
                if monter_image(a):
                    break
                time.sleep(5)
            else:
                raise Echec("image développeur pas montée (pymobiledevice3 mounter auto-mount)")
            verifier_wda_installe(a)
            port, port_wda, port_video = self.ports_libres()
            ligne = {"nom": nom, "udid": udid, "port": port, "ajoute": time.strftime("%F %T"),
                     "options": ["--port-wda", str(port_wda), "--port-video", str(port_video)]}
            with self._verrou_config:
                with open(self.chemin_config) as f:
                    config = json.load(f)
                if any(str(t.get("udid", "")).replace("-", "").upper() == cle for t in config.get("telephones", [])):
                    return
                config.setdefault("telephones", []).append(ligne)
                provisoire = self.chemin_config + ".nouveau"
                with open(provisoire, "w") as f:
                    json.dump(config, f, indent=2, ensure_ascii=False)
                os.replace(provisoire, self.chemin_config)
                tel = TelephoneFerme(self, ligne, len(self.telephones))
                self.telephones.append(tel)
                with open(self.fichier_etat, "w") as f:
                    json.dump(self.jetons, f)
            self.noter(tel, "ajouté à la ferme", f"port {port}, WDA {port_wda}")
            reussi = True
            tel.ouvrir()
        except Exception as e:
            self.noter(udid, f"adoption impossible : {e}", "")
        finally:
            self.adoptions.pop(cle, None) if reussi else None
            if not reussi:
                # On réessaie au prochain branchement, ou dans 2 min s'il reste branché.
                threading.Timer(120, lambda: self.adoptions.pop(cle, None)).start()

    def jumeler(self, udid, cle):
        """« Se fier » : on le demande à l'iPhone et on attend que la personne touche le bouton (30 min au plus)."""
        outil_paire = shutil.which("idevicepair")
        if not outil_paire:
            self.noter(udid, "idevicepair introuvable : jumelage à faire à la main", "")
            return False

        def paire(action):
            try:
                r = subprocess.run([outil_paire, "-u", udid, action], capture_output=True, text=True, timeout=20)
                return r.returncode == 0, (r.stdout + r.stderr).strip()
            except subprocess.TimeoutExpired:
                return False, "pas de réponse"
        if paire("validate")[0]:
            return True
        self.adoptions[cle] = "attend « Se fier »"
        self.noter(udid, "touche « Se fier » sur l'iPhone (déverrouille-le d'abord), puis tape le code", "")
        fin = time.time() + 1800
        dernier = ""
        while time.time() < fin and not self.arret:
            ok, texte = paire("pair")
            if ok:
                self.noter(udid, "fié", "")
                return True
            if (self.branche(cle) is False):
                self.noter(udid, "débranché avant « Se fier »", "")
                return False
            if "denied" in texte.lower() and dernier != "refus":
                dernier = "refus"
                self.noter(udid, "« Ne pas se fier » touché : la question va revenir", "")
            time.sleep(4)
        self.noter(udid, "« Se fier » pas touché en 30 min : débranche et rebranche-le pour recommencer", "")
        return False

    def nom_libre(self, udid, cle):
        nom = ""
        outil_info = shutil.which("ideviceinfo")
        if outil_info:
            try:
                nom = subprocess.run([outil_info, "-u", udid, "-k", "DeviceName"], capture_output=True,
                                     text=True, timeout=15).stdout.strip()
            except subprocess.TimeoutExpired:
                pass
        if not nom or nom == "iPhone":
            nom = f"iPhone {cle[-6:]}"
        pris = {t.nom for t in self.telephones}
        base, n = nom, 2
        while nom in pris:
            nom, n = f"{base} {n}", n + 1
        return nom

    def ports_libres(self):
        """Ports du nouvel iPhone : à la suite de ceux de la ferme (même écart), libres sur cette machine."""
        def option(t, nom, defaut):
            o = t.options
            return int(o[o.index(nom) + 1]) if nom in o and o.index(nom) + 1 < len(o) else defaut
        ports = sorted(t.port for t in self.telephones)
        pas = min((b - a for a, b in zip(ports, ports[1:]) if b > a), default=1)
        pris = set(ports) | {option(t, "--port-wda", 8100) for t in self.telephones} \
            | {option(t, "--port-video", 9100) for t in self.telephones}

        def libre(port):
            if port in pris:
                return False
            try:
                socket.create_server(("0.0.0.0", port)).close()
                return True
            except OSError:
                return False
        port = (ports[-1] if ports else 8700) + pas
        while not libre(port):
            port += pas
        wda = max((option(t, "--port-wda", 8100) for t in self.telephones), default=8100) + 1
        while not libre(wda):
            wda += 1
        video = max((option(t, "--port-video", 9100) for t in self.telephones), default=9100) + 1
        while not libre(video):
            video += 1
        return port, wda, video

    def trouver(self, cle):
        cle = str(cle or "").strip()
        for t in self.telephones:
            if cle in (t.nom, t.udid) or cle.replace("-", "").upper() == t.cle:
                return t
        return None

    def resume(self):
        return {"telephones": [t.resume() for t in self.telephones], "file": self.file.en_attente(),
                "nouveaux": dict(self.adoptions),
                "journal": list(self.evenements)[-50:]}

    def arreter_tout(self):
        self.arret = True
        fils = []
        for t in self.telephones:
            t.reveil.set()
            if t.vivant():
                fils.append(threading.Thread(target=t.tuer, args=(True,)))
                fils[-1].start()
        for f in fils:
            f.join(timeout=FERME_ARRET_MAX + 6)


PAGE_FERME = r"""<!doctype html>
<html lang="fr"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Ferme iPhone</title>
<style>
  body { margin: 0; background: #111113; color: #ddd; font: 13px -apple-system, system-ui, sans-serif; }
  header { padding: 14px 18px; display: flex; gap: 10px; align-items: center; border-bottom: 1px solid #2c2c2e; }
  header h1 { font-size: 15px; margin: 0; flex: 1; }
  button { background: #2c2c2e; color: #eee; border: 0; border-radius: 6px; padding: 6px 12px; cursor: pointer; }
  button:hover { background: #3a3a3c; }
  table { border-collapse: collapse; width: 100%; }
  td, th { padding: 8px 18px; text-align: left; border-bottom: 1px solid #1c1c1e; }
  th { color: #888; font-weight: 500; }
  .pastille { display: inline-block; width: 8px; height: 8px; border-radius: 50%; margin-right: 6px; background: #555; }
  .prêt .pastille { background: #34c759; } .démarrage .pastille, .en.file .pastille { background: #2F6BFF; }
  .en.panne .pastille, .débranché .pastille { background: #ff453a; } .message { color: #999; }
  a { color: #6d9bff; } #journal { padding: 12px 18px; color: #999; white-space: pre-wrap; font-family: ui-monospace, monospace; font-size: 12px; }
</style></head><body>
<header><h1>Ferme iPhone</h1><span id="file" class="message"></span>
<button onclick="tous('ouvrir')">Tout ouvrir (un à la fois)</button><button onclick="tous('fermer')">Tout fermer</button></header>
<table><thead><tr><th>iPhone</th><th>État</th><th>Détail</th><th>Relances</th><th></th></tr></thead><tbody id="liste"></tbody></table>
<div id="journal"></div>
<script>
const jeton = new URLSearchParams(location.search).get('jeton') || '';
const q = '?jeton=' + encodeURIComponent(jeton);
const post = (chemin, corps) => fetch(chemin + q, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(corps) });
const echap = s => String(s ?? '').replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
async function tous(action) { await post('/api/' + action, { tel: '*' }); lire(); }
async function un(action, tel) { await post('/api/' + action, { tel }); lire(); }
async function lire() {
  try {
    const r = await (await fetch('/api/ferme' + q)).json();
    document.getElementById('liste').innerHTML = r.telephones.map(t => `<tr class="${echap(t.etat)}">
      <td>${echap(t.nom)}</td><td><span class="pastille"></span>${echap(t.etat)}</td>
      <td class="message">${t.url ? `<a href="${echap(t.url)}" target="_blank">ouvrir l'écran</a> ` : ''}${echap(t.message)}</td>
      <td>${t.relances}</td>
      <td>${t.voulu ? `<button onclick="un('fermer', '${echap(t.udid)}')">Fermer</button>` : `<button onclick="un('ouvrir', '${echap(t.udid)}')">Ouvrir</button>`}</td></tr>`).join('');
    document.getElementById('file').textContent = r.file.length ? 'En file : ' + r.file.join(', ') : '';
    document.getElementById('journal').textContent = r.journal.slice().reverse().map(e => `${e.heure}  ${e.tel} : ${e.cause}${e.suite ? ' (' + e.suite + ')' : ''}`).join('\n');
  } catch (e) {}
}
lire(); setInterval(lire, 2000);
</script></body></html>"""


def lancer_ferme(args, sur_arret):
    """--ferme FICHIER : garde les iPhones de la ferme décrite dans FICHIER (JSON). API : GET /api/ferme,
    POST /api/ouvrir {tel, attendre}, POST /api/fermer {tel} (tel : nom, UDID ou « * »)."""
    try:
        with open(os.path.expanduser(args.ferme)) as f:
            config = json.load(f)
    except (OSError, ValueError) as e:
        raise Echec(f"Ferme : fichier {args.ferme} illisible ({e}).")
    if not config.get("telephones"):
        raise Echec("Ferme : aucun téléphone dans le fichier (clé « telephones »).")
    if args.ecoute not in ("127.0.0.1", "localhost") and not args.jeton and not args.sans_jeton:
        args.jeton = secrets.token_urlsafe(9)
    chef = ChefFerme(args, config, args.ferme)

    def arreter(*_):
        signaler("Arrêt de la ferme : fermeture des sessions…")
        chef.arreter_tout()
        signaler("Ferme arrêtée.")
        os._exit(0)
    sur_arret["f"] = arreter

    class Gestion(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def autorise(self):
            if args.sans_jeton or not args.jeton:
                return True
            jeton = parse_qs(urlparse(self.path).query).get("jeton", [""])[0]
            return secrets.compare_digest(jeton, args.jeton)

        def repondre(self, code, corps, type_="application/json"):
            donnees = corps if isinstance(corps, bytes) else json.dumps(corps, ensure_ascii=False).encode()
            self.send_response(code)
            self.send_header("Content-Type", type_ + "; charset=utf-8")
            self.send_header("Content-Length", str(len(donnees)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(donnees)

        def do_GET(self):
            if not self.autorise():
                return self.repondre(403, {"erreur": "jeton"})
            chemin = urlparse(self.path).path
            if chemin == "/":
                return self.repondre(200, PAGE_FERME.encode(), "text/html")
            if chemin == "/api/ferme":
                return self.repondre(200, chef.resume())
            self.repondre(404, {"erreur": "inconnu"})

        def do_POST(self):
            if not self.autorise():
                return self.repondre(403, {"erreur": "jeton"})
            chemin = urlparse(self.path).path
            try:
                longueur = min(int(self.headers.get("Content-Length") or 0), 10_000)
                corps = json.loads(self.rfile.read(longueur) or b"{}")
            except ValueError:
                return self.repondre(400, {"erreur": "JSON attendu"})
            if chemin not in ("/api/ouvrir", "/api/fermer", "/api/deverrouiller", "/api/verrouiller"):
                return self.repondre(404, {"erreur": "inconnu"})
            cible = corps.get("tel")
            tels = chef.telephones if cible == "*" else [t for t in [chef.trouver(cible)] if t]
            if not tels:
                return self.repondre(404, {"erreur": f"téléphone inconnu : {cible}"})
            if chemin in ("/api/deverrouiller", "/api/verrouiller"):
                for t in tels:
                    if t.etat != "prêt":
                        continue
                    if chemin == "/api/deverrouiller":  # gardé déverrouillé « duree » s (300 par défaut)
                        t.garder_jusqua = time.time() + min(float(corps.get("duree") or 300), 3600)
                        t.deverrouiller()
                    else:
                        t.garder_jusqua = 0.0
                        t.verrouiller()
                return self.repondre(200, {"telephones": [t.resume() for t in tels]})
            for t in tels:
                t.ouvrir() if chemin == "/api/ouvrir" else t.fermer()
            if chemin == "/api/ouvrir" and corps.get("attendre") and len(tels) == 1:
                t = tels[0]
                fin = time.time() + min(float(corps.get("attendre")) if corps.get("attendre") is not True
                                        else 120, 300)
                while time.time() < fin and t.etat != "prêt" and t.voulu:
                    time.sleep(0.5)
            self.repondre(200, {"telephones": [t.resume() for t in tels]})

    serveur = ThreadingHTTPServer((args.ecoute, args.port or 8700), Gestion)
    adresse = f"http://{'127.0.0.1' if args.ecoute in ('127.0.0.1', 'localhost', '0.0.0.0') else args.ecoute}:" \
              f"{serveur.server_address[1]}/" + (f"?jeton={args.jeton}" if args.jeton and not args.sans_jeton else "")
    print(f"Ferme : {len(chef.telephones)} iPhone(s), démarrés un à la fois. Page et API : {adresse}", flush=True)
    serveur.serve_forever()
    return 0


def main():
    global VERBEUX
    args = options()
    # Ce qu'un Ctrl+C doit ranger ; remplacé par le rangement complet une fois la fenêtre prête.
    procs, pids, hid_pret = [], [], {}

    def arret_au_demarrage():
        ranger(procs, pids, hid_pret)
        print("Arrêté.", flush=True)
        os._exit(130)
    sur_arret = {"f": arret_au_demarrage}

    if BLOQUE:  # avant tout fil : chacun en hérite, seul le fil d'arrêt les reçoit
        signal.pthread_sigmask(signal.SIG_BLOCK, ARRETS)
        # La boucle de la fenêtre n'exécute jamais les gestionnaires de signaux Python :
        # un fil dédié attend Ctrl+C / SIGTERM, dès le démarrage (WDA peut attendre le code).
        def attendre_signal():
            signal.sigwait(ARRETS)
            sur_arret["f"]()
        threading.Thread(target=attendre_signal, daemon=True).start()
    else:
        signal.signal(signal.SIGTERM, lambda *_: sur_arret["f"]())
        signal.signal(signal.SIGINT, lambda *_: sur_arret["f"]())
    VERBEUX = args.verbeux
    if args.web:
        # La page de l'app, ouverte au réseau sur un port fixe : l'adresse se retient et se partage.
        args.ecoute = "0.0.0.0"
        args.sans_jeton = True
        if not args.port:
            args.port = args.web
    local = args.hote in ("127.0.0.1", "localhost")

    if args.modes:
        afficher_modes()
        return 0

    if args.mosaique:
        return lancer_mosaique(args)

    if args.ferme:
        return lancer_ferme(args, sur_arret)

    if args.distant:
        # Les commandes s'appliquent à une session qui tourne ailleurs, par son API ; sans --distant
        # elles s'appliquent à l'iPhone branché ici. Sans commande, on ouvre la fenêtre sur son écran.
        adresse = args.distant if "://" in args.distant else "http://" + args.distant
        if ":" not in adresse.split("//", 1)[1]:
            adresse += ":8700"
        return commande_distante(args, adresse)

    if args.relancer_usb:
        if not args.udid:
            iphones = lister_iphones(args)
            if len(iphones) != 1:
                print("Choisis l'iPhone avec -u (liste : -l).")
                return 1
            args.udid = iphones[0].get("Udid")
        print(relancer_usb(args.udid))
        return 0

    if args.lister:
        iphones = lister_iphones(args)
        if not iphones:
            print("Aucun iPhone branché (ou go-ios introuvable : --ios).")
        for d in iphones:
            print(f"{d.get('Udid')}  {d.get('ProductType', '?'):<12} iOS {d.get('ProductVersion', '?'):<8} "
                  f"{d.get('ConnectionType', '')}")
        return 0

    try:
        if any(v is not None and v is not False for v in (args.infos, args.journal, args.apps, args.installer,
                                                           args.desinstaller, args.fermer, args.envoyer, args.importer, args.tourner,
                                                           args.recuperer, args.fichiers, args.arbre, args.activite)):
            return superviser(args, procs, hid_pret)
        return demarrer(args, local, procs, pids, hid_pret, sur_arret)
    except Echec as e:
        print(e, flush=True)
        ranger(procs, pids, hid_pret)
        return 1


def tunnel_outils(args):
    if args.tunnel == "natif":
        return ["natif", args.udid or "", "0"]
    trouve = trouver_tunnel(args)
    return ["adresse", trouve[0], str(trouve[1])] if trouve else None


def lignes_arbre(element, profondeur=0, sortie=None):
    """L'arbre des éléments, une ligne par élément : décalage, type, nom, position."""
    sortie = [] if sortie is None else sortie
    nom = element.get("name") or element.get("label") or element.get("value") or ""
    r = element.get("rect") or {}
    cadre = f"{r.get('x', 0)},{r.get('y', 0)} {r.get('width', 0)}×{r.get('height', 0)}"
    if element.get("type") != "Other" or nom:
        sortie.append(f"{'  ' * profondeur}{element.get('type', '?')}  {nom[:50]:<50} {cadre}")
    for enfant in element.get("children", []):
        lignes_arbre(enfant, profondeur + 1, sortie)
    return sortie


def superviser(args, procs_supervision, hid_pret):
    """Les commandes de supervision sans fenêtre : --infos, --journal, --apps, --installer, --desinstaller, --fermer."""
    if not args.udid:
        iphones = lister_iphones(args)
        if len(iphones) != 1:
            raise Echec("Choisis l'iPhone avec -u (liste : -l).")
        args.udid = iphones[0].get("Udid")
    tunnel = tunnel_outils(args)
    if args.activite:
        afficher_activite(Activite(args.udid).resume())
        return 0
    if args.infos:
        infos = outil(args, tunnel, "infos")["infos"]
        for cle, etiquette in ETIQUETTES_INFOS:
            if infos.get(cle) is not None:
                valeur = {True: "oui", False: "non"}.get(infos[cle], infos[cle]) if isinstance(infos[cle], bool) else infos[cle]
                print(f"  {etiquette:<28} {valeur}")
    if args.apps:
        for bundle, nom, version in outil(args, tunnel, "apps")["apps"]:
            print(f"  {nom:<28} {version:<10} {bundle}")
    if args.installer:
        outil(args, tunnel, "installer", os.path.abspath(args.installer), delai=600)
        print(f"Installé : {args.installer}")
    if args.desinstaller:
        outil(args, tunnel, "desinstaller", args.desinstaller)
        print(f"Désinstallé : {args.desinstaller}")
    if args.fermer:
        print(f"Fermé : {args.fermer} ({outil(args, tunnel, 'fermer', args.fermer)['fermes']} processus)")
    for fichier in args.envoyer or []:
        r = outil(args, tunnel, "envoyer", json.dumps([os.path.abspath(fichier), args.vers, None]), delai=600)
        ou = "dans " + args.vers if args.vers else "sur l'iPhone"
        print(f"Déposé {ou} : {r['chemin']}")
    if args.recuperer:
        r = outil(args, tunnel, "recuperer", json.dumps([args.recuperer, args.vers, None]), delai=600)
        print(f"Récupéré : {r['chemin']} ({r['octets']} octets)")
    if args.fichiers is not None:
        for nom, dossier, taille in outil(args, tunnel, "fichiers", json.dumps([args.fichiers, args.vers]))["fichiers"]:
            print(f"  {'[dossier]' if dossier else f'{taille:>10}'}  {nom}")
    if args.tourner:
        print(f"Orientation : {outil(args, tunnel, 'tourner', args.tourner)['orientation']}")
    if args.importer:
        chemins = medias_a_importer(args.importer)
        wda = WDA(args.hote, args.port_wda)
        if os.environ.get("IPHONE_CODE") and tunnel:  # le doigt tape le code si XCTest le demande
            def demarrer_hid():
                try:
                    hid_pret["hid"] = Hid(args.python_pmd3, tunnel, args.clavier)
                except Echec as e:
                    print(f"Pas de doigt HID : {e}", flush=True)
            threading.Thread(target=demarrer_hid, daemon=True).start()
        try:
            demarrer_wda(args, wda, procs_supervision, hid_pret)
            def compter():
                dossiers = outil(args, tunnel, "fichiers", json.dumps(["/DCIM", None]))["fichiers"]
                return sum(sum(not nom.startswith(".") for nom, *_ in
                               outil(args, tunnel, "fichiers", json.dumps([f"/DCIM/{d}", None]))["fichiers"])
                           for d, *_ in dossiers if re.fullmatch(r"\d{3}APPLE", d))

            importer_dans_photos(wda, chemins, lambda _, message: print(message, flush=True), compter)
        except Echec:
            raise
        except Exception as e:
            raise Echec(f"Import dans Photos : {e}") from None
        finally:
            arreter_wda(args, wda)
            ranger(procs_supervision, [], hid_pret)
    if args.arbre is not None:
        wda = WDA(args.hote, args.port_wda)
        demarrer_wda(args, wda, list(procs_supervision), {})
        try:
            for ligne in lignes_arbre(wda.arbre(args.arbre_profondeur)):
                if not args.arbre or args.arbre.lower() in ligne.lower():
                    print(ligne)
        finally:
            arreter_wda(args, wda)
    if args.journal is not None:
        proc = lancer([args.python_pmd3, "-c", OUTILS_AIDE, *(tunnel or ["natif", "", "0"]), "journal", args.udid,
                       args.journal], stdout=sys.stdout, stderr=subprocess.DEVNULL)
        try:
            proc.wait()
        finally:
            proc.terminate()
    return 0


def ranger(procs, pids, hid_pret):
    """Arrête tout ce que le script a lancé et supprime ses dossiers temporaires."""
    if hid_pret.get("hid"):
        hid_pret["hid"].fermer()
    for proc in procs:
        proc.terminate()
    for pid in pids:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
    for dossier in DOSSIERS_TEMPORAIRES:
        shutil.rmtree(dossier, ignore_errors=True)


# Les réglages qui gênent quand les iPhones sont côte à côte : chaque étape est un libellé de Réglages, en français
# ou en anglais. AirDrop surtout : sans ça, chaque iPhone voit ses voisins et les fenêtres s'enchaînent.
REGLAGES_FERME = [
    ("AirDrop coupé", [("Général", "General"), ("AirDrop",), ("Réception désactivée", "Receiving Off")]),
    ("Verrouillage auto : jamais", [("Luminosité et affichage", "Display & Brightness"),
                                    ("Verrouillage automatique", "Auto-Lock"), ("Jamais", "Never")]),
]


def elements_de(noeud):
    yield noeud
    for enfant in noeud.get("children") or []:
        yield from elements_de(enfant)


def toucher_libelle(wda, libelles):
    """Touche l'élément qui porte ce libellé, en faisant défiler Réglages tant qu'il est hors de l'écran. Par l'arbre
    et non par une recherche WDA : celle-ci attend que l'écran soit calme et dépassait 30 s sur Réglages."""
    l, h = wda.taille
    for _ in range(8):
        for e in elements_de(wda.arbre(30)):
            cadre = e.get("rect") or {}
            # Le haut et le bas de l'écran sont occupés : titre, barre de recherche.
            if (e.get("label") in libelles and cadre.get("height")
                    and h * 0.1 < cadre["y"] + cadre["height"] / 2 < h * 0.82):
                wda.geste([(cadre["x"] + cadre["width"] / 2, cadre["y"] + cadre["height"] / 2)], 60)
                time.sleep(1)
                return
        wda.geste([(l / 2, h * 0.7), (l / 2, h * 0.4)], 900)  # lentement : un glissé vif sautait par-dessus le libellé
        time.sleep(0.6)
    raise RuntimeError(f"« {libelles[0]} » introuvable")


def preparer_iphone(args, wda):
    """Passe les réglages de ferme en revue ; rend ce qui a marché ou non, et le garde pour cet iPhone."""
    bilan = {}
    for nom, etapes in REGLAGES_FERME:
        try:
            # Fermée d'abord : Réglages rouvre sinon sur la dernière page vue.
            wda.session("POST", "/wda/apps/terminate", {"bundleId": "com.apple.Preferences"})
            wda.lancer_app("com.apple.Preferences")
            time.sleep(1.5)
            for libelles in etapes:
                toucher_libelle(wda, libelles)
            bilan[nom] = "fait"
        except Exception as e:
            bilan[nom] = f"échec : {e}"
    try:
        wda.bouton("accueil")
    except Exception as e:
        signaler(f"réglages de ferme : retour à l'accueil impossible ({e})")
    memoire(f"reglages:{args.udid}", {"date": time.strftime("%Y-%m-%d %H:%M"), "bilan": bilan})
    return bilan


def pmd3(args, *commande, delai=60):
    return subprocess.run([args.python_pmd3, "-m", "pymobiledevice3", *commande, "--udid", args.udid],
                          capture_output=True, text=True, timeout=delai)


def monter_image(args):
    """L'image développeur : un redémarrage de l'iPhone la démonte, et sans elle ni doigt HID ni vidéo."""
    try:
        return pmd3(args, "mounter", "auto-mount", delai=120).returncode == 0
    except subprocess.TimeoutExpired:
        return False


def assurer_mode_developpeur(args, annoncer=None):
    """Un iPhone branché sans mode développeur : on l'active, comme s'il l'avait toujours eu. Il redémarre tout
    seul. Sur un iPhone à code, iOS refuse : on montre l'option dans Réglages et on attend qu'elle soit activée."""
    try:
        if pmd3(args, "amfi", "developer-mode-status", delai=20).stdout.strip().lower() != "false":
            return
    except subprocess.TimeoutExpired:
        return
    print("Mode développeur coupé : activation, l'iPhone va redémarrer…", flush=True)
    r = pmd3(args, "amfi", "enable-developer-mode", delai=240)
    if r.returncode != 0:
        if "passcode" in r.stderr.lower():
            return activer_a_la_main(args, annoncer=annoncer, limite=1800 if annoncer else 600)
        raise Echec(f"Mode développeur non activé : {r.stderr.strip()[-200:]}")
    monter_image(args)


def activer_a_la_main(args, limite=600, annoncer=None):
    """iOS refuse d'activer le mode développeur par USB sur un iPhone à code. On fait apparaître l'option dans
    Réglages (elle y est cachée tant qu'aucun outil de développement ne l'a demandée), puis on attend que la
    personne l'active : l'iPhone redémarre, on le perd un moment, et l'état passe à « true » après « Activer »."""
    try:
        pmd3(args, "amfi", "reveal-developer-mode", delai=20)
    except subprocess.TimeoutExpired:
        pass
    if annoncer:  # adoption par la ferme : la personne qui vient de le brancher est là
        annoncer("active le mode développeur : Réglages › Confidentialité et sécurité › Mode développeur, "
                 "puis « Activer » et le code après le redémarrage")
    elif not sys.stdin.isatty():  # lancé par un superviseur (ferme) : personne pour toucher l'iPhone, on n'attend pas
        raise Echec("Mode développeur coupé sur un iPhone à code : l'activer à la main dans Réglages › "
                    "Confidentialité et sécurité › Mode développeur (l'option y est maintenant visible).")
    print("Mode développeur : l'iPhone a un code, iOS ne le laisse pas activer par USB.\n"
          "  Sur l'iPhone : Réglages › Confidentialité et sécurité › Mode développeur (tout en bas), active-le.\n"
          "  Il redémarre : déverrouille-le, touche « Activer » et tape le code.\n"
          f"  J'attends ({limite // 60} min au plus, Ctrl+C pour arrêter)…", flush=True)
    fin = time.time() + limite
    while time.time() < fin:
        time.sleep(3)
        try:
            r = pmd3(args, "amfi", "developer-mode-status", delai=20)
        except subprocess.TimeoutExpired:
            continue  # en plein redémarrage
        if r.returncode == 0 and r.stdout.strip().lower() == "true":
            print("Mode développeur activé.", flush=True)
            return
    raise Echec("Mode développeur toujours coupé : active-le dans Réglages › Confidentialité et sécurité, "
                "puis relance.")


def demarrer(args, local, procs, pids, hid_pret, sur_arret):
    if local and not args.udid:
        iphones = lister_iphones(args)
        if len(iphones) > 1:
            raise Echec("Plusieurs iPhones branchés : choisis-en un avec -u (liste : -l).")
        if iphones:
            args.udid = iphones[0].get("Udid")
    if args.ecoute not in ("127.0.0.1", "localhost") and not args.jeton and not args.sans_jeton:
        args.jeton = secrets.token_urlsafe(9)
    if args.jeton_equipe and not args.jeton:  # deux rôles : le propriétaire a forcément le sien
        args.jeton = secrets.token_urlsafe(9)
    if local and args.udid:
        assurer_mode_developpeur(args)
        monter_image(args)  # toujours : sans elle, ni doigt, ni code tapé sur un iPhone verrouillé

    # Avant iOS 26, le service d'affichage de CoreDevice existe mais n'offre aucune fonctionnalité
    # (relevé sur un XR et un XS en iOS 18.7.10 et 18.3.2 : « No supported features are available »,
    # valeur 0 ; 972 sur un iOS 27). On le dit tout de suite plutôt qu'après avoir monté le tunnel,
    # WDA et le doigt pour rien.
    if local and args.video == "coredevice":
        version = version_ios(args)
        if version and version[0] < 26:
            raise Echec(f"Vidéo CoreDevice impossible sur cet iPhone (iOS {'.'.join(str(n) for n in version)}) : "
                        f"son service d'affichage n'offre aucune fonctionnalité avant iOS 26. "
                        f"Utilise --video wda.")
    if args.controle == "wda" and args.video != "wda":
        raise Echec("--controle wda va seulement avec --video wda (jamais WDA et CoreDevice à la fois).")
    if args.video != "wda" and not local:
        raise Echec(f"Le mode {args.video} demande l'iPhone branché à cet ordinateur (--hote est pour WDA en Wi-Fi).")
    if args.video == "quicktime" and SYSTEME == "Windows":
        raise Echec("Mode quicktime indisponible sous Windows (il faudrait remplacer le pilote USB d'Apple) : "
                    "--video coredevice ou --video wda.")
    utilise_wda = args.video == "wda"
    diffuseur = Diffuseur()
    wda = WDA(args.hote, args.port_wda)

    # 1. La recopie QuickTime d'abord : elle change le mode USB de l'iPhone, ce qui coupe les liaisons ouvertes avant.
    if args.video == "quicktime" and not args.capture:
        print("Recopie QuickTime…", flush=True)
        if SYSTEME == "Darwin":
            source_quicktime_macos(args, diffuseur, procs, pids)
        else:
            source_quicktime_linux(args, diffuseur, procs)
        if not diffuseur.premiere.wait(20):
            raise Echec("La recopie QuickTime n'envoie pas d'image (iPhone déverrouillé ?)."
                        + (f"\n{ACCESSOIRE_MACOS}" if SYSTEME == "Darwin" else ""))

    # 2. Le tunnel et le doigt HID (toucher, clavier, et sans WDA : boutons, captures, apps).
    tunnel = None
    if local:
        if args.tunnel == "natif":
            tunnel = ["natif", args.udid or "", "0"]
        else:
            trouve = trouver_tunnel(args)
            if trouve:
                tunnel = ["adresse", trouve[0], str(trouve[1])]
            elif not utilise_wda or args.controle == "hid":
                raise Echec("Aucun tunnel go-ios : lance d'abord « sudo ios tunnel start » (iOS 17+), "
                            "ou --tunnel natif sur macOS.")
    besoin_hid = local and tunnel and (not utilise_wda or args.controle == "hid" or os.environ.get("IPHONE_CODE"))
    fil_hid = None
    if besoin_hid:
        def demarrer_hid():  # en parallèle de WDA : quelques secondes de gagnées
            try:
                hid_pret["hid"] = Hid(args.python_pmd3, tunnel, args.clavier)
                signaler(f"doigt HID prêt : {hid_pret['hid'].info}")
            except Echec as e:
                hid_pret["echec"] = e
        fil_hid = threading.Thread(target=demarrer_hid, daemon=True)
        fil_hid.start()

    # 3. WDA, quand c'est lui qui filme. Avec --avec-wda sur une autre vidéo, il est lancé APRÈS elle :
    # son démarrage secoue le tunnel, et un flux CoreDevice déjà ouvert n'y survit pas.
    wda_lance = {"oui": False}
    if utilise_wda:
        demarrer_wda(args, wda, procs, hid_pret, local)
        wda_lance["oui"] = True

    if fil_hid:
        fil_hid.join(45)
        if hid_pret.get("echec"):
            raise hid_pret["echec"]
        if "hid" not in hid_pret:
            raise Echec("Le doigt HID n'a pas répondu à temps (iPhone déverrouillé ?).")
    hid = hid_pret.get("hid")
    if hid and wda_lance["oui"]:
        # WDA (XCTest) reprend l'écran tactile en démarrant : un doigt posé avant lui répond « ok »
        # sans rien faire à l'écran. On le refait une fois WDA en place.
        try:
            hid.fermer()
        except Exception:
            pass
        hid = Hid(args.python_pmd3, tunnel, args.clavier)
        hid_pret["hid"] = hid

    titre = args.titre or (wda.nom() if utilise_wda else "iPhone")
    controle = "hid" if hid and args.controle == "hid" else "wda"

    dernier_code = {"t": 0.0}

    def bouton(nom):
        # Les boutons passent par le doigt HID dès qu'il est là, même quand WDA filme : un appui y prend
        # ~50 ms contre plusieurs centaines par WDA, et deux appuis sur Accueil trop espacés ne font pas
        # le double appui qui ouvre le sélecteur d'apps.
        if not hid:
            return wda.bouton(nom)
        if nom == "accueil" and utilise_wda and wda.verrouille():  # Accueil déverrouille aussi
            nom = "deverrouiller"
        if nom == "deverrouiller":  # réveil, glissé vers le haut (iPhone sans bouton), puis le code s'il est connu
            hid.demander({"op": "b", "nom": "accueil"})
            time.sleep(0.6)
            hid.envoyer({"op": "s", "x1": 0.5, "y1": 0.96, "x2": 0.5, "y2": 0.45, "ms": 300})
            # Pas plus d'un code par 30 s : des clics répétés sur un mauvais code finiraient par bloquer l'iPhone.
            code = os.environ.get("IPHONE_CODE", "")
            if code and time.time() - dernier_code["t"] > 30:
                dernier_code["t"] = time.time()
                # On attend que le clavier du code soit là : iOS 18 essaie d'abord Face ID 1 à 2 s, et des chiffres
                # tapés avant tombent dans le vide. Puis on touche les touches de l'écran, comme un doigt : le
                # clavier HID n'est pas pris partout sur cet écran.
                touches = None
                if utilise_wda and code.isdigit():
                    fin = time.time() + 5
                    while not touches and time.time() < fin:
                        touches = wda.touches_code()
                        if not touches:
                            time.sleep(0.3)
                if touches:
                    for c in code:
                        x, y = touches[c]
                        hid.envoyer({"op": "d", "x": x, "y": y})
                        time.sleep(0.06)
                        hid.envoyer({"op": "u", "x": x, "y": y})
                        time.sleep(0.15)
                else:
                    time.sleep(0.8)
                    hid.envoyer({"op": "code"})
            return None
        if nom == "verrouiller" and utilise_wda:
            # Vérifié sur la capture à chaque étape (écran noir) : un appui sur le bouton latéral d'un iPhone déjà
            # éteint le rallumerait. L'appui HID verrouille iOS 27 (où /wda/lock expire), /wda/lock verrouille
            # iOS 18 (où l'appui HID ne prend pas toujours).
            if wda.ecran_eteint():
                return None
            hid.demander({"op": "b", "nom": "verrouiller"})
            for _ in range(6):  # la capture peut montrer encore l'écran un instant après l'appui
                time.sleep(0.5)
                if wda.ecran_eteint():
                    return None
            try:
                wda.bouton("verrouiller")
            except Exception as e:
                signaler(f"verrouillage : ni l'appui HID ni WDA ({str(e).splitlines()[0][:120]})")
            return None
        if nom == "apps":  # le double appui sur Accueil ouvre le sélecteur d'apps
            hid.demander({"op": "b", "nom": "accueil"})
            return hid.demander({"op": "b", "nom": "accueil"})
        return hid.demander({"op": "b", "nom": nom})

    def capturer():
        if utilise_wda:
            return wda.capture()
        return base64.b64decode(hid.demander({"op": "shot"})["png"])

    cache_infos = {"t": 0, "infos": None}

    def infos():  # la fiche de l'iPhone, relue au plus toutes les 10 s
        if time.time() - cache_infos["t"] > 10:
            cache_infos["infos"] = outil(args, tunnel or tunnel_outils(args), "infos")["infos"]
            cache_infos["t"] = time.time()
        return {"infos": cache_infos["infos"], "etiquettes": ETIQUETTES_INFOS}

    etat = {"args": args, "wda": wda, "hid": None if args.lecture_seule else hid, "titre": titre, "wda_tourne": utilise_wda,
            "tunnel": tunnel or tunnel_outils(args), "infos": infos,
            "controle": controle, "diffuseur": diffuseur, "bouton": bouton, "capturer": capturer,
            "taille": lambda *_: None, "activite": Activite(args.udid), "maitre": Maitre()}
    if args.suiveurs:
        etat["maitre"].regler([adresse_session(s) for s in args.suiveurs.split(",") if s.strip()])
    enregistreur = None
    fait = threading.Lock()

    def nettoyer():
        if not fait.acquire(blocking=False):
            return
        etat["activite"].ecrire()
        if enregistreur:
            enregistreur.arreter()
        try:  # tant que WDA répond encore : verrouiller, puis lui rendre ses réglages d'origine
            if args.verrouiller_a_la_fin:
                bouton("verrouiller")
            if utilise_wda:
                wda.reglages_video(10, 25, 100)  # valeurs par défaut de WDA
        except Exception:
            pass
        if wda_lance["oui"] and not args.garder_wda:
            arreter_wda(args, wda)
        retirer_https(etat.get("port_https"))
        if args.garder_wda:
            # Son testeur (runwda) doit survivre : c'est lui qui garde WDA en vie sur l'iPhone. La redirection de
            # ports, elle, part : la prochaine instance arrête de toute façon les redirections orphelines.
            procs[:] = [p for p in procs if "runwda" not in p.args]
        ranger(procs, pids, hid_pret)
        signaler("Fermé.")

    def arreter(*_):
        nettoyer()
        os._exit(0)

    sur_arret["f"] = arreter

    if args.capture:
        with open(args.capture, "wb") as f:
            f.write(capturer())
        print(f"Capture : {os.path.abspath(args.capture)}")
        nettoyer()
        return 0

    wda_douteux = {"v": False}
    # 4. La vidéo.
    base_coredevice = None
    echelle = args.echelle or (100 if args.h264 else 75)
    bascule_h264 = {"f": None}
    if utilise_wda:
        l, h = wda.taille
        if args.max_taille:
            echelle = max(10, min(100, round(args.max_taille / (max(l, h) * wda.densite) * 100)))
        try:
            wda.reglages_video(args.ips, args.qualite, echelle)
        except Exception as e:
            # WDA retrouvé en train de s'arrêter (« connexion réinitialisée », vu sur la ferme le 2026-10-19) :
            # l'instance s'arrêtait net. La surveillance de WDA le relancera et reposera les réglages.
            wda_douteux["v"] = True  # WDA retrouvé mort : la surveillance le relance tout de suite, sans attendre ~35 s
            signaler(f"réglages vidéo de WDA refusés ({e}) : la surveillance de WDA prend le relais")
        if args.h264:
            bascule_h264["f"] = source_wda_h264(args, diffuseur, echelle)
        else:
            source_wda(args, diffuseur)
    elif args.video == "coredevice":
        base_coredevice = source_coredevice(args, tunnel, diffuseur, procs)
        # La taille utile est mesurée sur l'image elle-même (la page s'en charge) : rien à demander ici,
        # cet appel coûtait 1 à 3 secondes au démarrage.
    elif args.video == "captures":
        source_captures(args, tunnel, diffuseur, procs)

    # Le son à la demande, quelle que soit la vidéo (QuickTime a le sien, --son). Le décodeur est celui de macOS.
    if local and tunnel and args.video != "quicktime" and SYSTEME == "Darwin":
        etat["son"] = Son(son_par_serveur(base_coredevice) if base_coredevice else son_par_aide(args, etat))

    if args.avec_wda and not utilise_wda:
        diffuseur.premiere.wait(10)
        demarrer_wda(args, wda, procs, hid_pret, local)
        wda_lance["oui"] = True
        etat["wda_tourne"] = True
        if hid:
            # Ici WDA démarre APRÈS le doigt (il le faut : son démarrage secoue le tunnel et le flux
            # CoreDevice n'y survit pas). XCTest reprend alors l'écran tactile, et le doigt répond
            # « ok » sans rien faire : on le refait.
            try:
                hid.fermer()
            except Exception:
                pass
            hid = Hid(args.python_pmd3, tunnel, args.clavier)
            hid_pret["hid"] = hid
            etat["hid"] = None if args.lecture_seule else hid

    pages_vues = {}  # page -> vue ou non ; « » = un appelant qui ne se nomme pas (un client, curl)
    cadence = {"pleine": True}

    def visible(oui, page="", partie=False):
        if partie:
            pages_vues.pop(page, None)
        else:
            pages_vues[page] = oui
        pleine = not pages_vues or any(pages_vues.values())
        if enregistreur or not utilise_wda or pleine == cadence["pleine"]:
            return  # l'enregistrement garde la cadence pleine
        cadence["pleine"] = pleine
        if pleine:
            signaler(f"page visible : pleine qualité ({args.ips} i/s)")
        else:
            reduit = f", image à {args.echelle_cache} %" if args.h264 and args.echelle_cache else ""
            debit = f", {args.debit_cache} Mbit/s" if args.h264 and args.debit_cache else ""
            signaler(f"aucune page visible : vignette ({args.ips_cache} i/s{reduit}{debit})")
        try:
            wda.reglages_video(args.ips if pleine else args.ips_cache, args.qualite, echelle)
        except Exception:
            pass
        if bascule_h264["f"]:
            bascule_h264["f"](not pleine)
    etat["visible"] = visible

    def changer_cadence(ips=None, ips_cache=None):
        """Images par seconde réglées en direct (jauge d'un client) : pleine cadence et cadence de vignette, sans relancer
        l'instance. Appliqué tout de suite à la cadence en cours (2026-10-21)."""
        if ips:
            args.ips = max(1, min(60, int(ips)))
        if ips_cache:
            args.ips_cache = max(1, min(60, int(ips_cache)))
        if utilise_wda:
            try:
                wda.reglages_video(args.ips if cadence["pleine"] else args.ips_cache, args.qualite, echelle)
            except Exception as e:
                signaler(f"cadence non appliquée : {e}")
        return {"ips": args.ips, "ips_cache": args.ips_cache}
    etat["cadence"] = changer_cadence

    def annoncer(texte, duree=0):
        signaler(texte)
        diffuseur.publier(20, json.dumps({"texte": texte, "duree": duree}).encode())

    def refaire_doigt():
        """Le doigt HID s'est arrêté (connexion à l'iPhone coupée, le plus souvent un débranchement) : on
        en refait un, sur l'adresse que le tunnel donne MAINTENANT à l'iPhone."""
        nonlocal hid, tunnel
        try:
            if tunnel and tunnel[0] == "adresse":
                trouve = trouver_tunnel(args)
                if trouve:
                    tunnel = ["adresse", trouve[0], str(trouve[1])]
            hid = Hid(args.python_pmd3, tunnel, args.clavier)
            hid_pret["hid"] = hid
            etat["hid"] = hid
            etat["tunnel"] = tunnel
            annoncer("doigt HID refait", 3)
        except Exception as e:
            signaler(f"doigt HID pas encore refait : {e}")

    def surveiller_wda():
        """Quitter l'app WDA sur l'iPhone (ou iOS qui tue XCTest) arrête WDA : plus d'image ni de contrôle, et
        rien ne le disait. On le voit (testeur terminé, ou WDA muet ~6 s), on le dit à la page, on relance WDA
        puis le doigt HID (XCTest reprend l'écran tactile à chaque démarrage)."""
        nonlocal hid
        muet = 0
        tour = 0
        while True:
            time.sleep(2)
            tour += 1
            if etat.get("redemarrage"):  # l'iPhone est éteint : la session repartira toute seule
                continue
            if hid and hid.proc.poll() is not None and not args.lecture_seule:
                refaire_doigt()
            runners = [p for p in procs if "runwda" in p.args]
            termine = bool(runners) and all(p.poll() is not None for p in runners)
            # Le testeur s'arrête quand on quitte l'app WDA : le voir ne coûte rien. Demander à WDA s'il répond
            # ouvre une session usbmuxd : seulement toutes les 10 s (toutes les 2 s une fois qu'il s'est tu).
            if not termine and muet == 0 and tour % 5 and not wda_douteux["v"]:
                continue
            # Testeur encore en vie : WDA est peut-être seulement occupé (arbre d'une page lourde pendant une macro).
            # Le tuer au bout de ~6 s de silence coupait les macros en plein milieu et le doigt avec (un iPhone,
            # 2026-10-21 : SIGTERM à runwda à 18:03:45 et 18:31:06, pendant une macro). On attend ~30 s avant de
            # relancer ; un testeur vraiment terminé, lui, est relancé tout de suite.
            if not termine and wda.pret(delai=5):
                muet = 0
                wda_douteux["v"] = False
                continue
            muet += 1
            if not termine and muet < 5 and not wda_douteux["v"]:
                continue
            wda_douteux["v"] = False
            signaler(f"WDA muet depuis ~{muet * 7} s" if not termine else "testeur WDA terminé")
            annoncer("WDA s'est arrêté (app WDA quittée sur l'iPhone ?) : relance…")
            try:
                relancer_wda(args, wda, procs)
                wda.reglages_video(args.ips if cadence["pleine"] else args.ips_cache, args.qualite, echelle)
                if hid:
                    try:
                        hid.fermer()
                    except Exception:
                        pass
                    hid = Hid(args.python_pmd3, tunnel, args.clavier)
                    hid_pret["hid"] = hid
                    etat["hid"] = None if args.lecture_seule else hid
                annoncer("WDA relancé", 3)
                muet = 0
            except Exception as e:
                annoncer(f"WDA ne repart pas ({e}) : nouvel essai dans 5 s")
                time.sleep(5)

    if wda_lance["oui"] and local and not args.ne_pas_lancer:
        threading.Thread(target=surveiller_wda, daemon=True).start()

    wda_vu = {"t": 0.0, "ok": None}

    def sante():
        """Ce qui va et ce qui demande une action. Un écran immobile peut ne rien envoyer : on réclame une image
        clef avant de conclure que le flux est mort. Le MJPEG de WDA, lui, n'envoie vraiment rien tant que rien
        ne bouge : son silence ne veut rien dire."""
        if etat.get("redemarrage"):
            return {"titre": titre, "etat": "attention", "age_image": None,
                    "raisons": [etat["redemarrage"] if isinstance(etat["redemarrage"], str) else "redémarrage en cours"],
                    "doigt": False, "wda": None, "regardee": False, "suiveurs": len(etat["maitre"].suiveurs())}
        raisons = []
        doigt = bool(etat["hid"]) and etat["hid"].proc.poll() is None
        if controle == "hid" and not args.lecture_seule and not doigt:
            raisons.append("doigt HID perdu")
        if etat["wda_tourne"]:
            if time.time() - wda_vu["t"] > 5:
                wda_vu.update(t=time.time(), ok=wda.pret(delai=2))
            if not wda_vu["ok"]:
                raisons.append("WDA ne répond pas")
        age = round(time.time() - diffuseur.derniere_image, 1) if diffuseur.derniere_image else None
        if diffuseur.abonnes and not (utilise_wda and not args.h264):
            if age is None or age > 15:
                diffuseur.demander_clef()
            if age is None or age > 30:
                raisons.append("pas d'image" + (f" depuis {round(age)} s" if age else ""))
        return {"titre": titre, "etat": "attention" if raisons else "ok", "raisons": raisons, "age_image": age,
                "doigt": doigt, "wda": wda_vu["ok"], "regardee": bool(diffuseur.abonnes),
                "suiveurs": len(etat["maitre"].suiveurs()),
                "inactif": round(time.time() - etat["activite"].derniere) if etat["activite"].derniere else None}
    etat["sante"] = sante

    def relancer_flux():
        """Le bouton « Relancer » : refait ce qui peut se bloquer sans rien arrêter (doigt, WDA, recopie)."""
        if hid:
            try:
                hid.fermer()
            except Exception:
                pass
            refaire_doigt()
        if etat["wda_tourne"] and not wda.pret(delai=3):
            relancer_wda(args, wda, procs)
            wda.reglages_video(args.ips if cadence["pleine"] else args.ips_cache, args.qualite, echelle)
        if diffuseur.sur_relance:
            diffuseur.sur_relance()
        diffuseur.demander_clef()
        return "Flux relancé"
    etat["relancer"] = relancer_flux

    def redemarrer():
        """Redémarre l'iPhone ; la session attend son retour et repart sur le même port, avec la même adresse."""
        etat["redemarrage"] = True
        outil(args, etat["tunnel"], "redemarrer", delai=30)
        annoncer("L'iPhone redémarre, retour dans une à deux minutes…")
        threading.Thread(target=revenir_apres_redemarrage, daemon=True).start()
        return "L'iPhone redémarre"

    def revenir_apres_redemarrage():
        branche = lambda: any(d.get("Udid") == args.udid for d in lister_iphones(args))
        fin = time.time() + 60
        while time.time() < fin and branche():
            time.sleep(2)
        fin = time.time() + 300
        while time.time() < fin and not branche():
            time.sleep(3)
        time.sleep(5)  # lockdown répond avant que l'iPhone accepte l'image développeur
        # iOS refuse l'image tant que l'iPhone n'a pas été déverrouillé une fois, et sans image pas de doigt pour
        # taper le code : un iPhone qui a un code demande une personne à ce moment-là.
        fin = time.time() + 1800
        while time.time() < fin and not monter_image(args):
            etat["redemarrage"] = "à déverrouiller à la main (premier déverrouillage après un redémarrage)"
            annoncer("iPhone revenu : déverrouille-le une fois à la main pour que la session reparte")
            time.sleep(10)
        nettoyer()
        suite = ["--port", str(serveur.server_address[1])] + (["--jeton", args.jeton] if args.jeton else [])
        os.execv(sys.executable, [sys.executable, *sys.argv, *suite])
    etat["redemarrer"] = redemarrer

    if args.app:
        try:
            wda.lancer_app(args.app) if utilise_wda else hid.demander({"op": "app", "bundle": args.app})
        except Exception as e:
            print(f"Ouverture de {args.app} impossible : {e}")

    if utilise_wda:
        rapport = wda.taille[0] / wda.taille[1]
    elif diffuseur.config and diffuseur.config.get("largeur"):
        rapport = diffuseur.config["largeur"] / diffuseur.config["hauteur"]
    else:
        rapport = 0.46
    resume = {"wda": "WDA (H.264 encodé par l'iPhone)" if args.h264 else "WDA (MJPEG)", "quicktime": "recopie QuickTime (H.264)",
              "coredevice": "CoreDevice (HEVC)", "captures": "captures CoreDevice (PNG)"}[args.video]
    print(f"{titre} : vidéo {resume}, contrôle {controle.upper()}"
          f"{' (lecture seule)' if args.lecture_seule else ''}.", flush=True)
    infos = dict(INFOS_MODES[args.video])
    print(f"  {infos['Images/s']} · {infos['Image max']}\n"
          f"  vu par les apps : écran enregistré {infos['Écran vu enregistré'].split(' ')[0].lower()}, "
          f"automatisation {infos['Automatisation vue'].split(' ')[0].lower()} · détails : --modes", flush=True)

    serveur = ThreadingHTTPServer((args.ecoute, args.port), creer_gestionnaire(etat))
    serveur.daemon_threads = True
    threading.Thread(target=serveur.serve_forever, daemon=True).start()
    port = serveur.server_address[1]
    url = f"http://127.0.0.1:{port}/" + (f"?jeton={args.jeton}" if args.jeton else "")

    def noter_activite():
        while True:
            time.sleep(30)
            if diffuseur.abonnes:
                etat["activite"].compter("secondes", n=30)
            etat["activite"].ecrire()
    threading.Thread(target=noter_activite, daemon=True).start()

    if args.enregistrer:
        try:
            enregistreur = Enregistreur(diffuseur, args.enregistrer)
            print(f"Enregistrement en cours : {args.enregistrer}")
        except Exception as e:
            print(f"Enregistrement impossible : {e}")
    if args.limite:
        threading.Timer(args.limite, arreter).start()
    poster_gardien(procs, pids, hid, enregistreur, args.garder_wda)

    if args.ecoute not in ("127.0.0.1", "localhost"):
        print(f"Ouvert au réseau sur le port {port}"
              + (f", jeton : {args.jeton}" if args.jeton else ", sans jeton"))
        if args.web:
            adresse_https, etat["port_https"] = publier_https(port)
            if adresse_https:
                print(f"  dans un navigateur : {adresse_https}", flush=True)
            else:
                # Sans https, seul le mode wda (des images JPEG) s'affiche depuis une autre machine :
                # les navigateurs gardent leur décodeur vidéo pour les pages sécurisées.
                for adresse in adresses_reseau():
                    print(f"  dans un navigateur : http://{adresse}:{port}/"
                          + ("" if args.video == "wda" and not args.h264 else "  (vidéo : https requis)"),
                          flush=True)
    if not args.sans_fenetre and not args.navigateur:
        if ouvrir_fenetre(url, args, etat, rapport, arreter):
            arreter()
        print("pywebview absent (pip install pywebview) : ouverture dans le navigateur.")
    if not args.sans_fenetre:
        import webbrowser
        webbrowser.open(url)
    print(f"{url}  (Ctrl+C pour quitter)", flush=True)
    while True:
        time.sleep(1)


if __name__ == "__main__":
    sys.exit(main())
