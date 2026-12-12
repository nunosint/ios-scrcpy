# ios-scrcpy

L'écran d'un iPhone dans une fenêtre ou une page web, piloté à la souris et au clavier, comme scrcpy pour Android.
Un iPhone sur son ordinateur, ou toute une ferme d'iPhones répartis sur plusieurs serveurs.

*An iPhone's screen in a window or a web page, driven with mouse and keyboard, like scrcpy does for Android.
One iPhone on your computer, or a whole farm of iPhones spread over several servers.
Documentation and code are in French; the V2 app has an English interface.*

## Démarrer en 5 minutes (Mac)

1. Télécharge **`ios-scrcpy-mac.zip`** dans les [versions publiées](https://github.com/nunosint/ios-scrcpy/releases/latest),
   décompresse-le et glisse **ios-scrcpy** dans Applications (Mac à puce Apple, macOS 11 ou plus).
2. Premier lancement : l'app n'est pas signée par un développeur Apple (projet libre), macOS la bloque une fois.
   Clic droit sur l'app › **Ouvrir** › **Ouvrir**, ou dans le Terminal :
   `xattr -dr com.apple.quarantine /Applications/ios-scrcpy.app`
3. Dans l'app, la **Mise en route** guide tout. À l'étape « Tes machines », active **iPhones branchés sur ce Mac**.
4. Branche un iPhone (iOS 17 ou plus) en USB : touche **Se fier** sur l'iPhone, puis **Ajouter à la ferme** dans
   l'app. Active le mode développeur si l'app le demande (Réglages › Confidentialité et sécurité). L'écran
   s'affiche : clique et tape comme sur l'iPhone.

**Le compte Apple est facultatif.** Sans lui, l'iPhone se pilote déjà : l'image passe par CoreDevice (vidéo à
partir d'iOS 27 ; avant iOS 27, des captures d'écran, environ une par seconde). Un compte
développeur Apple (étape 2 de la Mise en route) permet d'installer WebDriverAgent (WDA) : il voit aussi l'écran
des apps qui le masquent pendant une recopie (banques, vidéos protégées, écran noir en CoreDevice) et capture plus
vite. L'app signe et installe WDA toute seule une fois le compte connecté.

Pour des iPhones branchés sur un serveur Linux : voir [Serveur de ferme sous Linux](#serveur-de-ferme-sous-linux)
(programme `scx-linux-x86_64` dans les versions publiées : Debian 13, Ubuntu 24.04 ou plus récent), puis « Ajouter un serveur » dans l'app.

## Deux versions

| | **V1 : Python** | **V2 : Rust + app** |
|---|---|---|
| État | **stable**, utilisée en production depuis des mois | en cours, testée sur nos serveurs de test |
| Forme | un script en ligne de commande (`ios_scrcpy.py`) | une app de bureau (`ios-scrcpy.app`) et un programme en ligne de commande (`scx`) |
| Ce qu'il faut à côté | Python, pymobiledevice3, go-ios | rien : tout passe par la bibliothèque Rust [idevice](https://github.com/jkcoxson/idevice) (la V1 seulement pour les modes vidéo pas encore portés) |
| Systèmes | macOS, Linux, Windows | macOS (app), Linux (serveurs de ferme) ; Windows prévu |
| Modes vidéo | `quicktime`, `coredevice`, `wda`, `wda --h264`, `captures` | `wda` (H.264 ou MJPEG), `coredevice` (HEVC), `captures` ; `quicktime` reste à la V1 |
| Ferme | `--ferme ferme.json` | `scx ferme`, pilotée depuis l'app (plusieurs machines, en direct) |
| Compte Apple | clé d'API `.p8` | identifiant Apple (mot de passe et code à deux facteurs dans l'app) ou clé d'API |
| Licence | GPL-3.0 (à cause de pymobiledevice3) | MIT |

Les deux vivent dans ce dépôt. La V1 reste installable telle qu'elle était, au tag **`v1`**.

## V1 : installer et lancer

```sh
git clone --branch v1 https://github.com/nunosint/ios-scrcpy.git ios-scrcpy-v1
cd ios-scrcpy-v1
python3 -m venv .venv && .venv/bin/pip install -r requirements.txt
.venv/bin/python ios_scrcpy.py --help
```

Il faut aussi [go-ios](https://github.com/danielpaulus/go-ios/releases) (1.3 ou plus) dans `bin/ios`, un iPhone sous
iOS 17 ou plus branché en USB, et selon le mode vidéo WebDriverAgent ou l'image développeur.
**Toute la documentation de la V1 : [docs/v1.md](docs/v1.md)** (modes vidéo, raccourcis, ferme, dépannage).

Le script `ios_scrcpy.py` est aussi gardé à jour sur la branche principale : la ferme V2 s'en sert encore pour les
modes vidéo que la session Rust ne fait pas (seulement si on l'installe : voir « Moteur des sessions » plus bas).

## V2 : Rust + app

```
rust/
  crates/scx-app/       l'app de bureau (Tauri) : mise en route, flotte en direct, fiche de chaque iPhone
  crates/scx/           le programme en ligne de commande : scx liste | diag | session | ferme | apple | image | wda,
                        et la supervision : infos | journal | apps | fichiers | activite | arbre | enregistrer | relancer-usb
  crates/scx-ferme/     le chef de ferme : garde chaque iPhone en service, un démarrage à la fois, relances
  crates/scx-session/   la session d'un iPhone : vidéo H.264 de WDA, doigt HID, déverrouillage, page web
  crates/scx-device/    l'iPhone par USB : jumelage, mode développeur, image développeur, tunnel, XCTest
  crates/scx-apple/     le compte Apple : appareils inscrits, certificats, profils
  crates/scx-signature/ la signature de WebDriverAgent pour les iPhones de la flotte
  vendor/               idevice et isideload, avec nos ajouts (voir leur VENDOR.md)
```

### Compiler

Il faut [Rust](https://rustup.rs) (stable).

```sh
cd rust
cargo build --profile essai -p scx            # le programme en ligne de commande
cargo build --profile essai -p scx-app        # l'app
crates/scx-app/paquet-mac.sh                  # macOS : fabrique target/essai/ios-scrcpy.app (signature ad hoc)
cargo test                                    # les tests, sans iPhone
```

Aucune signature de développeur ni trousseau n'est nécessaire pour compiler : la session du compte Apple est gardée
dans `~/.config/scx/session-apple.json` (accès privé).

### Serveur de ferme sous Linux

Sur un Debian 13 neuf, avec un utilisateur qui a sudo :

```sh
bash installer/linux.sh            # V2 seule : ni Python, ni pymobiledevice3, ni go-ios
bash installer/linux.sh --python   # V2 + V1 (Python, .venv avec pymobiledevice3, go-ios dans bin/ios)
```

Il installe usbmuxd récent, les règles udev (accès aux iPhones, pas de mise en veille USB) et Rust, compile `scx`
et installe le service systemd `scx-ferme` (`~/ios-ferme/ferme.json`, jeton de l'API dans `~/ios-ferme/scx.env`,
API et sessions sur 127.0.0.1 : l'app passe par SSH). `--sans-ferme` saute ce dernier point, `--depot DIR` donne
un autre dossier que `~/ios-scrcpy`. À la main :

```sh
cd rust && cargo build --profile essai -p scx
./target/essai/scx ferme ~/ios-ferme/ferme.json --port 8700
```

L'app se branche aux serveurs par SSH et montre toute la flotte : machines, iPhones, état en direct.

### La session Rust

`scx session -u UDID --video wda --h264 --port 8703` remplace `ios_scrcpy.py` pour un iPhone : mêmes options, même
page web et même API HTTP (`/flux`, `/ws`, `/sante`, `/infos`, `/bouton`, `/geste`, `/texte`, `/outil`…), donc la
ferme et l'app ne voient pas la différence. Tout passe par un tunnel CoreDevice monté dans le programme, sans
go-ios ni pymobiledevice3.

### Moteur des sessions : Rust par défaut

Sans `"moteur"` dans `ferme.json`, chaque iPhone passe par la session Rust si elle sait faire son mode vidéo
(aujourd'hui `wda`, `coredevice`, `captures` : liste `MODES_RUST` de `rust/crates/scx-ferme/src/lib.rs`, à compléter quand un mode est porté),
sinon par `ios_scrcpy.py`. `"moteur": "python"` (pour toute la ferme ou un iPhone) force la session Python ;
`"moteur": "rust"` demande la session Rust, qui laisse la main au Python pour un mode qu'elle ne fait pas.

```json
{
  "moteur": "python",
  "telephones": [
    {"nom": "iPhone 1", "udid": "00008101-…", "moteur": "rust"}
  ]
}
```

Python, `ios_scrcpy.py` et go-ios ne sont demandés que si une session Python doit tourner :

- une ferme toute en Rust démarre sans eux (`--python` et `--script` de `scx ferme` sont alors ignorés) ;
- un iPhone qui aurait besoin du Python absent reste « en panne » et dit pourquoi ; les autres démarrent ;
- le tunnel go-ios partagé (`--tunnel-port P` dans les options) n'est lancé par la ferme
  (`ios tunnel start --userspace`, journal `tunnel-go-ios.log`) que si une session Python le demande, et arrêté quand
  plus aucune ne s'en sert. Un tunnel qui répond déjà sur ce port (service `ios-tunnel`) est pris tel quel ;
  `"tunnel_go_ios": false` interdit à la ferme d'en lancer un, `"go_ios": "chemin"` donne go-ios (sinon `bin/ios` à
  côté du script, puis le PATH) ;
- la relance de la prise USB d'un iPhone (app, `/api/relancer_usb`) est faite par la ferme elle-même.

`/api/ferme` dit pour chaque iPhone son `"moteur"`, et pour la machine `"modes_rust"`, `"python"` (V1 installée)
et `"tunnel_go_ios"` (null quand aucune session Python ne s'en sert) : l'app grise les modes vidéo qui demandent
la V1 absente et cache « Relancer le tunnel » quand il ne sert pas.

### Supervision en ligne de commande

Les commandes de supervision de la V1, sans Python ni go-ios (USB et idevice ; ou l'API HTTP d'une session en
cours avec `--session http://hote:port?jeton=…`, ou `--ferme ~/ios-ferme/ferme.json` pour trouver seul le port et
le jeton de la session de l'iPhone dans la ferme de cette machine) :

| V1 (`ios_scrcpy.py`) | V2 (`scx`) | Par une session |
|---|---|---|
| `--infos` | `scx infos -u UDID [--json]` | oui (`/infos`) |
| `--journal [FILTRE]` | `scx journal -u UDID [FILTRE]` | non |
| `--apps` | `scx apps -u UDID [--json]` | oui (`/outil`) |
| `--installer x.ipa`, `--desinstaller BUNDLE` | `scx apps -u UDID installer x.ipa`, `… desinstaller BUNDLE` | non |
| `--fermer BUNDLE` | `scx apps -u UDID fermer BUNDLE` | oui (`/outil`) |
| `--fichiers [DOSSIER]`, `--envoyer F`, `--recuperer C` (`--vers BUNDLE`) | `scx fichiers -u UDID liste [DOSSIER]`, `… envoyer F…`, `… recuperer C [SORTIE]`, `… supprimer C` (`--vers BUNDLE`) | non |
| `--activite` | `scx activite -u UDID` | oui (`/activite`) |
| `--arbre [FILTRE]` | `scx arbre --session … [FILTRE] [--profondeur 8]` | seulement |
| `-r FICHIER.mp4` | `scx enregistrer --session … FICHIER.mp4 [--duree S] [--brut]` | seulement (`/flux`, ffmpeg en copie) |
| `--relancer-usb` | `scx relancer-usb -u UDID [--a-sec]` | non (sudo ; coupe l'USB de l'iPhone) |
| `--distant hote:port` | `--session hote:port` (alias `--distant`) | |

Sans ffmpeg, `scx enregistrer --brut` écrit le flux H.264 tel quel (Annex B, lisible par ffplay ou VLC).

### Connectivité et réglages d'un iPhone

La fiche d'un iPhone a un panneau **Connectivité**, relu toutes les 2 s tant qu'il est ouvert, sans rien ouvrir
sur l'iPhone : réseau utilisé (Wi-Fi ou cellulaire), adresses, VPN, proxy, partage de connexion, radio cellulaire,
batterie, état thermique. C'est WDA qui le lit (route `/wda/scx/etat`, opération `connectivite` de `/outil`).

Pour **agir** (mode Avion, Wi-Fi, données cellulaires, Bluetooth, économie d'énergie, partage de connexion, VPN),
iOS ne laisse aucune app basculer ces réglages ; Raccourcis, si. Le raccourci « ios-scrcpy » (bouton « Installer le
raccourci » du panneau) est lancé par CoreDevice et répond par le presse-papiers, que la session rend tel qu'il
était (opération `raccourci`, 2 à 5 s). Il marche aussi sur un iPhone pas signé ; un iPhone endormi est
déverrouillé puis rendormi.

### WDA d'ios-scrcpy

L'app « ios-scrcpy » installée sur l'iPhone est un WebDriverAgent modifié : sa route de connectivité, et il ne
touche plus à la correction automatique ni à la prédiction du clavier. Les modifications sont dans
`rust/wda/fork.patch`, `rust/wda/construire.sh` le recompile (Xcode) depuis Appium. Le serveur le signe avec le
compte Apple et le remplace sur les iPhones à leur prochain lancement de WDA : un nouveau WDA refusé par iOS laisse
l'ancien en place. Réglage par ferme « Mettre à jour WDA sur les iPhones » ; coupé, clic droit sur l'iPhone ›
« Mettre à jour WDA ».

### Où en est la V2

| Fait | Reste à faire |
|---|---|
| Ferme Rust (un démarrage à la fois, relances, adoption des iPhones au clic) | Mode vidéo `quicktime` en Rust (cassé sur iOS 27 de toute façon) |
| App : mise en route, flotte en direct, fiche, suivi des actions, anglais | Essais complets sous Linux (serveur de test) |
| Session Rust : vidéo `coredevice` (HEVC du service d'affichage), `captures`, son de l'iPhone (AAC-ELD décodé par libfdk-aac) | |
| Compte Apple par identifiant, certificats, signature de WDA | Profil de WDA créé tout seul à la mise en route |
| Session Rust : vidéo H.264 ou MJPEG de WDA, doigt, clavier, boutons, déverrouillage, WDA relancé seul | Windows |
| Session Rust : WDA installé s'il manque (profil vérifié), réglages de ferme, import dans Photos (`--importer`, dépôt sur la page), presse-papiers de l'ordinateur, position simulée, mode maître, jeton d'équipe, mode développeur, redémarrage suivi (premier déverrouillage signalé) | Session Rust : redémarrage et mode développeur à essayer en vrai |
| Supervision en ligne de commande (`scx infos`, `journal`, `apps`, `fichiers`, `activite`, `arbre`, `enregistrer`, `relancer-usb`) | `--tourner`, `-c` capture en ligne de commande |

## Tests

V1 : `python3 -m unittest discover -s tests` (voir [docs/v1.md](docs/v1.md#tests)).

V2, partie Rust (ferme, session, Apple, signature, app) et interface de l'app (Node 22 ou plus) :

```sh
rust/tests.sh                  # cargo test --workspace, puis node --test 'essais/ui/*.test.mjs'
SCX_SANS_APP=1 rust/tests.sh   # Linux sans WebKitGTK : sans l'app Tauri
```

Ni iPhone, ni USB, ni Apple : la session est remplacée par un script et un faux serveur sur 127.0.0.1, les
réponses d'Apple par des fichiers factices (`rust/essais/donnees`). `rust/essais/donnees/api-ferme.json` décrit
le JSON de `/api/ferme` que lit l'app : les essais Rust et ceux de l'interface le vérifient tous les deux.

## Ce que voient les apps de l'iPhone

L'app `detecteur/` affiche en direct ce qu'une app peut constater (écran enregistré, automatisation, toucher HID…).
Relevé détaillé dans [docs/v1.md](docs/v1.md#ce-que-voient-les-apps-de-liphone).

## Licences

- V1 (`ios_scrcpy.py`, `capture/`, `detecteur/`) : GPL-3.0-or-later, voir `LICENSE` ; elle utilise
  [pymobiledevice3](https://github.com/doronz88/pymobiledevice3), sous cette licence.
- V2 (`rust/`) : MIT, voir `rust/LICENSE`. Les bibliothèques de `rust/vendor/` gardent leur licence (MIT).
- L'app téléchargeable contient [WebDriverAgent](https://github.com/appium/WebDriverAgent) (licence BSD-3-Clause),
  modifié (`rust/wda/fork.patch`) et compilé sans signature, que l'app signe avec ton compte Apple.
