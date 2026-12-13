# ios-scrcpy

**L'écran de ton iPhone sur ton Mac, piloté à la souris et au clavier.** Comme scrcpy pour Android.
Un iPhone branché sur ton Mac, ou toute une ferme d'iPhones répartis sur plusieurs serveurs.

*Your iPhone's screen on your Mac, driven with mouse and keyboard, like scrcpy for Android: one iPhone or a whole
farm. The app has an English interface; this documentation is in French.*

**[⬇ Télécharger pour Mac](https://github.com/nunosint/ios-scrcpy/releases/latest/download/ios-scrcpy-mac.zip)**
· [Toutes les versions](https://github.com/nunosint/ios-scrcpy/releases)

---

## Ce que ça fait

### Piloter un iPhone
- **L'écran en direct**, fluide, dans une fenêtre. Clique, glisse, fais défiler : la souris devient ton doigt.
- **Tape au clavier du Mac**, et colle ton presse-papiers sur l'iPhone.
- **Boutons physiques** : accueil, verrouillage, volume. Captures d'écran enregistrées sur le Bureau.
- **Déverrouillage en un clic** : l'app tape le code pour toi, même écran éteint.
- **Le son de l'iPhone** sur le Mac.
- **Outils** : ouvrir une app, simuler une position GPS (Paris, New York…), tourner l'écran, glisser des photos
  dans la page pour les importer.

### Toute une ferme d'iPhones
- **La flotte en direct** : chaque iPhone, son état et sa batterie sur une seule page. Plusieurs serveurs dans la
  même app.
- **Ajouter un iPhone** : branche-le, clique sur « Ajouter à la ferme ». La suite est automatique.
- **Ajouter un serveur Linux** : un vieux PC suffit. L'app y installe tout par SSH : la ferme, l'allumage à
  distance et Tailscale.
- **Elle se répare seule** : sessions relancées, redémarrages suivis, un seul iPhone démarré à la fois.
- **Accessible partout** : le site de la ferme marche aussi sur téléphone, et de n'importe où avec Tailscale.

### Réseau des iPhones
- **Connectivité en direct** : Wi-Fi ou cellulaire, adresses, VPN, proxy, batterie, température.
- **Interrupteurs** : mode Avion, Wi-Fi, données cellulaires, Bluetooth, économie d'énergie, partage de connexion,
  VPN.
- **Wi-Fi et proxy de toute la flotte** : tu saisis le réseau une fois, chaque iPhone le reçoit, un à la fois.

### Sans prise de tête
- **Signature automatique** : avec un compte développeur Apple, l'app signe et installe son app sur l'iPhone, puis
  la tient à jour.
- **Rien d'autre à installer** : ni Xcode, ni Python, ni outil en ligne de commande.
- **L'app se met à jour toute seule.**

---

## Installer sur Mac

**Il te faut :** un Mac à puce Apple (M1 ou plus récent, macOS 11 ou plus), un iPhone sous iOS 17 ou plus, et son
câble USB.

1. **Télécharge** [ios-scrcpy-mac.zip](https://github.com/nunosint/ios-scrcpy/releases/latest/download/ios-scrcpy-mac.zip),
   ouvre-le, et glisse **ios-scrcpy** dans le dossier **Applications**.
2. **Ouvre l'app.** La première fois, macOS la bloque, car elle ne vient pas de l'App Store. Pour la débloquer, va
   dans **Réglages Système › Confidentialité et sécurité** et clique tout en bas sur **Ouvrir quand même**. Ou
   colle ceci dans le Terminal :
   ```bash
   xattr -dr com.apple.quarantine /Applications/ios-scrcpy.app
   ```
3. **Suis la Mise en route** de l'app. À l'étape « Tes machines », active **iPhones branchés sur ce Mac**.
4. **Branche ton iPhone.** Sur l'iPhone, touche **Se fier** et tape ton code. Dans l'app, clique sur **Ajouter à la
   ferme**.
5. **Active le mode développeur** si l'app te le demande : sur l'iPhone, **Réglages › Confidentialité et sécurité ›
   Mode développeur**. L'iPhone redémarre une fois.

C'est prêt : l'écran s'affiche. Clique et tape comme sur l'iPhone.

> **Le compte Apple est facultatif.** Sans lui, l'iPhone se pilote déjà : en vidéo sous iOS 27, sinon environ une
> image par seconde. Avec un compte développeur Apple (étape 2 de la Mise en route), l'app installe sa propre app
> sur l'iPhone. L'image devient plus rapide, et les apps qui cachent leur écran (banques, vidéos) restent visibles.

---

## Ajouter un serveur Linux

Pour brancher beaucoup d'iPhones sur un PC qui reste allumé :

1. Installe **Debian 13** sur le PC, en cochant « serveur SSH ».
2. Dans l'app, clique sur **Ajouter un serveur** et saisis l'adresse du PC, l'utilisateur et son mot de passe.
3. Clique sur **Tout installer**. Le mot de passe ne sert qu'une fois et n'est jamais gardé.

Les iPhones branchés sur ce serveur apparaissent dans l'app comme les autres.

<details>
<summary>À la main, sans l'app</summary>

Sur Debian 13 ou Ubuntu 24.04 (ou plus récent), avec un utilisateur qui a sudo :

```bash
git clone https://github.com/nunosint/ios-scrcpy.git ~/ios-scrcpy && bash ~/ios-scrcpy/installer/linux.sh
```

Le script installe usbmuxd, les règles udev et Rust, compile `scx` et lance le service `scx-ferme`. La
configuration est dans `~/ios-ferme/ferme.json`. Le programme seul est aussi dans les versions publiées
(`scx-linux-x86_64`).
</details>

---

## Pour les développeurs

Tout est en Rust, dans [`rust/`](rust). Il te faut [Rust](https://rustup.rs) (stable).

```bash
cd rust
cargo build --profile essai -p scx -p scx-app   # le programme et l'app
crates/scx-app/paquet-mac.sh                    # fabrique target/essai/ios-scrcpy.app
./tests.sh                                      # tous les essais, sans iPhone
```

| Dossier (`rust/`) | Rôle |
|---|---|
| `crates/scx-app` | l'app Mac (Tauri) et son interface |
| `crates/scx` | le programme en ligne de commande `scx` |
| `crates/scx-ferme` | la ferme : garde chaque iPhone en service, sert l'API et le site |
| `crates/scx-session` | la session d'un iPhone : vidéo, doigt, clavier, déverrouillage |
| `crates/scx-device` | l'iPhone par USB : jumelage, mode développeur, tunnel |
| `crates/scx-apple`, `crates/scx-signature` | le compte Apple et la signature de l'app de l'iPhone |
| `wda/` | l'app de l'iPhone : un [WebDriverAgent](https://github.com/appium/WebDriverAgent) modifié |
| `vendor/` | [idevice](https://github.com/jkcoxson/idevice) et isideload, avec nos ajouts |

### En ligne de commande

`scx` fait aussi tout sans l'app (`scx --help`) :

```bash
scx liste                            # les iPhones branchés
scx session -u UDID --port 8703      # un iPhone dans le navigateur, sur http://127.0.0.1:8703
scx ferme ~/ios-ferme/ferme.json     # une ferme
scx diag                             # l'état de chaque iPhone, sans rien changer
scx infos -u UDID                    # iOS, stockage, batterie, Wi-Fi, opérateur
scx apps -u UDID installer app.ipa   # installer, désinstaller, fermer une app
scx fichiers -u UDID liste           # les fichiers de l'iPhone
scx enregistrer --session … film.mp4 # filmer l'écran d'une session
```

---

## La partie Python (V1)

La première version d'ios-scrcpy était un script Python, `ios_scrcpy.py`. **Tu n'en as pas besoin** : l'app et la
ferme font tout en Rust.

Elle ne sert plus qu'à un cas : le mode vidéo **QuickTime** (recopie USB façon QuickTime), pas encore porté en
Rust. Sans Python, ce mode est simplement grisé dans l'app. Pour l'avoir sur un serveur Linux :

```bash
bash ~/ios-scrcpy/installer/linux.sh --python
```

Fichiers concernés : `ios_scrcpy.py`, `requirements.txt` et `capture/` (outils QuickTime pour macOS). La ferme
lance une session Python seulement pour un iPhone en mode QuickTime, ou réglé sur `"moteur": "python"` dans
`ferme.json`.

La V1 complète, en ligne de commande, reste disponible au tag [`v1`](https://github.com/nunosint/ios-scrcpy/tree/v1),
avec sa [documentation](docs/v1.md).

## Licences

- `rust/` : MIT. Les bibliothèques de `rust/vendor/` gardent leur licence (MIT).
- `ios_scrcpy.py`, `capture/`, `detecteur/` : GPL-3.0-or-later, car ils utilisent
  [pymobiledevice3](https://github.com/doronz88/pymobiledevice3).
- L'app téléchargeable contient WebDriverAgent (BSD-3-Clause), modifié (`rust/wda/fork.patch`).
