# ios-scrcpy V1 (Python) : archive

> **Archivée, plus maintenue.** La version actuelle est l'app Mac et la ferme en Rust : voir le
> [README principal](../../README.md). Ce dossier garde la V1 telle quelle (licence GPL-3.0, voir `LICENSE`) ;
> la ferme ne s'en sert que pour le mode vidéo QuickTime.

L'écran d'un iPhone dans une fenêtre, piloté à la souris et au clavier, comme scrcpy pour Android.
macOS, Linux et Windows.

*An iPhone's screen in a window, driven with mouse and keyboard, like scrcpy does for Android.
Four video sources (up to 60 fps), live touch and typing, audio, files, clipboard, device info and logs.
macOS, Linux and Windows. Documentation and code are in French.*

<!-- Capture d'écran : docs/fenetre.png -->

## Prérequis

- **Python 3.10 ou plus**, avec les dépendances : `python3 -m pip install -r requirements.txt`
- **go-ios 1.3 ou plus** : télécharger la version de son système sur
  [github.com/danielpaulus/go-ios](https://github.com/danielpaulus/go-ios/releases), rendre le fichier
  exécutable et le placer dans `bin/ios` à côté du script (ou ailleurs, avec `--ios /chemin/ios`).
- **iPhone iOS 17 ou plus**, branché en USB, déverrouillé, « Se fier à cet ordinateur » accepté.
- **ffmpeg**, seulement pour enregistrer (`-r`).

Selon le mode vidéo choisi :

| Mode | Ce qu'il faut en plus |
|---|---|
| `quicktime` | macOS : rien sur l'iPhone, le module Swift se construit tout seul au premier lancement (Xcode requis) et demande une fois l'accès Caméra. Linux : [qvh](https://github.com/danielpaulus/quicktime_video_hack). Pas de Windows. |
| `coredevice` | iOS 26 ou plus (avant, le service d'affichage existe mais n'offre aucune fonctionnalité), image développeur montée : `python3 -m pymobiledevice3 mounter auto-mount` |
| `captures` | image développeur montée |
| `wda` | WebDriverAgent signé avec son compte Apple et installé sur l'iPhone |

**macOS** : régler une fois Réglages Système › Confidentialité et sécurité ›
« Autoriser la connexion des accessoires » sur **Toujours**. Sans ça, l'iPhone peut rester bloqué en
attendant une réponse à la question posée par macOS.

## Lancer

```sh
./ios-scrcpy                        # le seul iPhone branché
./ios-scrcpy --video coredevice     # choisir le mode vidéo
./ios-scrcpy --video wda --h264     # WDA en H.264 (WDA du fork : GET /h264 sur le port vidéo), --debit 6 par défaut
./ios-scrcpy --video wda --h264 --echelle-cache 35 --debit-cache 1.5 --ips-cache 12   # vignettes légères tant qu'aucune page ne regarde en grand
./ios-scrcpy --video wda --garder-wda   # à l'arrêt, WDA reste en vie : l'instance suivante s'y rebranche en ~3 s (ferme : avec --tunnel-port)
./ios-scrcpy --modes                # ce que vaut chaque mode, et ce que les apps en voient
./ios-scrcpy -r session.mp4         # afficher et enregistrer
./ios-scrcpy --son                  # écouter le son de l'iPhone (mode quicktime)
./ios-scrcpy --infos                # fiche : iOS, stockage, batterie, Wi-Fi, opérateur
./ios-scrcpy --journal Safari       # journal système en direct, filtré
./ios-scrcpy --apps                 # apps installées (--installer x.ipa, --desinstaller, --fermer BUNDLE)
./ios-scrcpy --envoyer photo.jpg    # déposer un fichier (--vers BUNDLE, --recuperer, --fichiers)
./ios-scrcpy --arbre Réglages       # les éléments affichés, vus par WDA (filtre facultatif)
./ios-scrcpy --arbre --arbre-profondeur 12   # arbre plus complet, mais nettement plus lent
./ios-scrcpy --video coredevice --avec-wda   # vidéo CoreDevice + arbre des éléments (Ctrl+E)
./ios-scrcpy --relancer-usb         # relancer la prise USB de l'iPhone (demande le mot de passe)
./ios-scrcpy --web                  # l'app, et la même page ouverte au réseau (en https par Tailscale)
./ios-scrcpy --activite             # ce qui a été fait sur l'iPhone, par jour et par rôle
./ios-scrcpy --mosaique h:8701,h:8702   # une page pour plusieurs sessions : santé, multi-écrans, mode maître
./ios-scrcpy --ferme ferme.json      # plusieurs iPhones gardés et relancés seuls, un démarrage à la fois
./ios-scrcpy -h                     # toutes les options
```

### Ferme distante

Sur la machine où les iPhones sont branchés, une session par iPhone, ouverte au réseau :

```sh
./ios-scrcpy -u UDID --video wda --sans-fenetre --port 8701 --ecoute 0.0.0.0 --sans-jeton
```

Depuis un autre ordinateur :

```sh
./ios-scrcpy --distant hote:8701             # la fenêtre de cet iPhone
./ios-scrcpy --distant hote:8701 --infos     # les commandes, jouées sur la session distante
```

Plusieurs iPhones d'un coup : `--mosaique` ouvre une page locale avec la santé de chaque session (état, dernière
image, doigt, WDA ; Relancer, Redémarrer, Réglages ferme), la vue multi-écrans, et le **mode maître** : ce qui est
fait sur un iPhone est rejoué sur les autres (positions en fractions d'écran, le volume reste à part). Sans la page :
`--suiveurs hote:8702,hote:8703`. Si les sessions ont un jeton, l'écrire dans l'adresse : `hote:8701?jeton=…`. Depuis
une autre machine, les écrans de la mosaïque demandent des sessions `--sans-jeton` (le cookie de jeton ne suit pas
dans une page d'un autre site).

**Propriétaire et équipe** : `--jeton-equipe JETON` donne un second accès, sans le vrai volume de l'iPhone, le
redémarrage, le mode maître ni les réglages de ferme. La personne garde le bouton Son : elle entend l'iPhone chez elle
sans qu'il sonne dans la pièce.

Le code de l'iPhone, s'il est demandé (XCTest, déverrouillage), se donne par la variable `IPHONE_CODE` :
`IPHONE_CODE=123456 ./ios-scrcpy`. Il n'est écrit nulle part.

## Modes vidéo (`--video`)

| Mode | Images/s | Image | Systèmes |
|---|---|---|---|
| `quicktime` | ~60 | pleine résolution, recopie USB réencodée en H.264 par l'ordinateur | macOS, Linux |
| `coredevice` | ~30-58 | pleine résolution, HEVC encodé par l'iPhone | tous (iOS 26+) |
| `wda` | ~15-33 | jusqu'à la pleine résolution, JPEG | tous |
| `wda --h264` | ~30-33 | pleine résolution, H.264 encodé par l'iPhone (~6 Mbit/s en mouvement au lieu de 40-76) | tous, avec le WDA du fork |
| `captures` | ~1 | PNG sans perte | tous |

Aucun repli : si le mode choisi ne démarre pas, le programme le dit et s'arrête.

## Souris et clavier

- Clic : toucher · glisser : balayer · maintenir : appui long · molette : défiler · clic droit : Accueil.
- Le clavier tape dans le champ actif de l'iPhone (flèches, Échap et Suppr compris) ; ⌘V colle.
- Ctrl+H accueil · Ctrl+L verrouiller · Ctrl+U déverrouiller · Ctrl+↑/↓ volume · Ctrl+T texte ·
  Ctrl+S capture · Ctrl+I fiche de l'iPhone · Ctrl+E arbre des éléments ·
  Ctrl+Maj+C et Ctrl+Maj+V pour le presse-papiers. Barre de boutons au survol du haut de la fenêtre.
- Un fichier glissé sur la fenêtre est envoyé à l'iPhone.
- Accueil déverrouille aussi l'iPhone en mode WDA (avec `IPHONE_CODE` s'il a un code). Ctrl+A : sélecteur d'apps.
- Barre de boutons : **Son** (écouter l'iPhone sur l'ordinateur, même volume à zéro), flèches pour balayer, Capture (dans
  un navigateur : téléchargée chez la personne qui regarde), **Notes** de l'iPhone, **Relancer** (refait le doigt, WDA
  si besoin et la recopie), **Redémarrer** (la session attend l'iPhone et repart à la même adresse),
  **Réglages ferme** (WDA : AirDrop coupé, verrouillage automatique sur Jamais).
- Un bandeau prévient quand quelque chose demande une action (doigt perdu, WDA muet, plus d'image).

Un iPhone branché sans mode développeur est passé en mode développeur au lancement (il redémarre tout seul). Sur un
iPhone à code, iOS refuse de l'activer par USB : ios-scrcpy fait alors apparaître l'option dans Réglages ›
Confidentialité et sécurité › Mode développeur, dit quoi toucher, et attend qu'elle soit activée (10 min au plus)
pour continuer.

## Ferme : plusieurs iPhones

```sh
./ios-scrcpy --ferme ferme.json --port 8700
```

Un seul programme garde tous les iPhones, avec un processus ios-scrcpy par iPhone : une panne ne touche que lui.

- **Un démarrage à la fois**, dans l'ordre d'arrivée, avec 2 s d'écart. La place reste prise jusqu'à ce que la session soit en bonne santé, 45 s au plus. Les iPhones démarrés ensemble se croient près d'un terminal de paiement et ouvrent tous Apple Pay.
- **Surveillance de chaque iPhone toutes les 3 s.** On relance l'iPhone seul s'il n'est pas prêt en 45 s, s'il est en panne depuis 45 s ou si sa session s'arrête. Les essais s'espacent de 0, 15, 30 puis 60 s. Après 6 sorties rapides en 10 min, l'attente s'allonge encore. Une session stable pendant 3 min remet les compteurs à zéro.
- **Branchement :** l'état de l'USB est demandé directement à usbmuxd. Un iPhone absent depuis 10 s passe « débranché », puis la session repart quand il revient.
- **Arrêt poli :** la session ferme WDA et verrouille l'iPhone si demandé, puis tout ce qu'elle a lancé est arrêté.
- **Code :** il est relu dans `fichier_code` à chaque lancement et n'est jamais écrit ailleurs. Il sert à XCTest au démarrage et au déverrouillage.
- **Verrouillé au repos :** une fois WDA lancé, l'iPhone est reverrouillé ; WDA reste ouvert. Une page ouverte sur son écran le déverrouille, et il se reverrouille après 60 s sans personne (`"repos"` dans le fichier, `"verrouiller_au_repos": false` pour ne pas le faire). Depuis un autre programme : `POST /api/deverrouiller {"tel": "Nom", "duree": 300}` et `POST /api/verrouiller {"tel": "Nom"}`. Le code est tapé au pavé numérique, quelle que soit la disposition du clavier.
- **Par iPhone :** `"fichier_code"` dans sa ligne s'il a un autre code ; `"desactive": true` pour qu'il ne soit jamais ouvert tout seul.
- **Journaux :** dans `journaux/`, à côté du fichier, en accès privé. On y trouve un fichier par iPhone, `ferme.log` (les relances : cause, heure, suite) et `jetons.json` (un jeton fixe par iPhone, donc une adresse qui reste la même après une relance).

```json
{
  "options": ["--video", "wda", "--h264", "--garder-wda", "--echelle-cache", "10", "--ips-cache", "1"],
  "fichier_code": "~/.config/ios-remote/code",
  "ecoute": "127.0.0.1",
  "url": "http://{hote}:{port}/?jeton={jeton}",
  "ouvrir_au_demarrage": false,
  "telephones": [
    {"nom": "iPhone01", "udid": "00008101-…", "port": 8750, "options": ["--port-wda", "8100", "--port-video", "9100"]}
  ]
}
```

Page des iPhones sur `http://hote:8700/` : état, lien vers chaque écran, Ouvrir / Fermer, journal. L'API :

| Requête | Effet |
|---|---|
| `GET /api/ferme` | état de chaque iPhone, file d'attente, dernières relances |
| `POST /api/ouvrir {"tel": "iPhone01", "attendre": 90}` | ouvre (nom, UDID ou `*`) ; avec `attendre`, répond une fois prêt, avec l'adresse de l'écran |
| `POST /api/fermer {"tel": "*"}` | ferme |

`--jeton` protège la page et l'API (créé seul si `--ecoute` n'est pas local).

## Dépannage

| Symptôme | Cause et remède |
|---|---|
| « service HID absent » après un redémarrage de l'iPhone | macOS a remonté une image développeur plus ancienne : `python3 -m pymobiledevice3 mounter umount-personalized` puis `mounter auto-mount` |
| L'iPhone disparaît de l'ordinateur | macOS attend une réponse à « Autoriser la connexion de l'accessoire ? » : répondre, puis régler sur Toujours. Sinon `./ios-scrcpy --relancer-usb` |
| Mode `quicktime` : « écran de l'iPhone introuvable » | L'iPhone ne propose plus la recopie : le programme la réactive, avec les droits administrateur |
| Mode `quicktime` : accès Caméra refusé | Réglages Système › Confidentialité et sécurité › Caméra › IosScrcpyCapture |
| Mode `wda` : « WDA ne répond pas » | WDA n'est pas installé ou n'est plus signé ; le journal est indiqué dans le message |
| Ctrl+E met longtemps à répondre | L'arbre coûte cher à l'iPhone : 8 niveaux ≈ 3 s, 12 niveaux ≈ 16 s. Baisser `--arbre-profondeur` |
| Bande noire au bord de l'image | `--rogner LxH` fixe la partie à garder, `--rogner non` affiche tout |

## Tests

```sh
python3 -m unittest discover -s tests
python3 -m pyflakes ios_scrcpy.py tests/
```

Les tests ne demandent aucun iPhone : découpage vidéo, file d'attente, WebSocket, tables de clavier.

## Ce que voient les apps de l'iPhone

L'app `detecteur/` (à construire et installer avec `detecteur/construire.sh`, après avoir mis son équipe
Apple et son identifiant d'app dans `detecteur/local.yml`) affiche en direct ce qu'une app peut constater,
et écrit un rapport JSON lisible depuis l'ordinateur. Relevé sur iOS 27 :

| | `quicktime` | `coredevice` | `wda` | `captures` |
|---|---|---|---|---|
| Écran vu enregistré (`isCaptured`) | oui | oui | non | non |
| Automatisation (XCTest) | non | non | oui | non |
| Toucher HID : rayon 3 900 pt, force 0 | oui | oui | oui (`--controle hid`) | oui |
| Clavier et souris virtuels connectés | oui | oui | oui (`--controle hid`) | oui |

Toujours visibles quand l'iPhone est branché et préparé : l'image développeur (`/Developer`), l'interface USB
vers l'ordinateur (`anpi0`) et des tunnels en adresse `fd…`. Avec `--controle wda`, les touchers ont un rayon
réaliste mais l'automatisation XCTest est visible.

**Le bouton Son ouvre une session de recopie** : pendant l'écoute, et jusqu'à 30 s après, iOS affiche la pastille
violette, comme en mode `coredevice`. Il faut iOS 26 ou plus, et macOS pour décoder le son (AAC-ELD par AudioToolbox).

## Limites relevées sur iOS 27

- Un fichier déposé n'apparaît ni dans Photos ni dans Fichiers : il reste lisible depuis l'ordinateur
  (`--fichiers`), ou dans le dossier d'une app avec `--vers BUNDLE`.
- `--tourner` est accepté par l'iPhone mais ne fait rien : iOS ignore la demande.
- La température et le nom du réseau Wi-Fi ne sont pas donnés par l'iPhone.
- La vidéo CoreDevice arrive complétée de noir et sa taille utile change d'une session à l'autre : le
  programme la mesure sur l'image et n'affiche que cette partie.

## Licence

GPL-3.0-or-later : le programme utilise [pymobiledevice3](https://github.com/doronz88/pymobiledevice3),
sous cette licence. Voir le fichier `LICENSE`.

## Import dans Photos

Tout se fait dans le terminal :

```bash
./ios-scrcpy -u UDID --importer photo.jpg video.mp4
./ios-scrcpy -u UDID --importer ~/medias/lea/
```

Un dossier sert de bibliothèque : tous ses médias partent, triés par nom (pas les sous-dossiers). Le premier fichier
arrive en tête de la pellicule. Formats : jpg, png, heic, mp4, mov, m4v ; 300 Mo au plus par fichier.

L'import passe par `POST /wda/import-media` : il faut le WDA du fork à jour (`wda-fork/construire.sh`). Le nombre
de fichiers de `/DCIM` est vérifié après chaque média. La première fois, iOS demande le droit d'ajouter à Photos : le
bouton est touché tout seul, l'attente dure environ 30 s. WDA n'a jamais accès au contenu de la photothèque.
