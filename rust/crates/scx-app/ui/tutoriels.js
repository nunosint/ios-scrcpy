// Tutoriels : macOS ou serveur Linux, avec ou sans compte développeur Apple.
// Chaque tutoriel est une suite d'étapes : titre, texte, commande à copier, remarque, bouton vers l'app.
"use strict";

const ETAPES_APPLE_AVEC = [
  { titre: "Adhérer au programme développeur", duree: "10 min",
    texte: "L'Apple Developer Program coûte 99 $ par an. Il donne 100 iPhones par an, des profils valables un an, et l'API qui laisse ios-scrcpy tout faire seul.",
    lien: ["Ouvrir developer.apple.com", "https://developer.apple.com/programs/"] },
  { titre: "Créer la clé d'API", duree: "2 min",
    texte: "App Store Connect › Utilisateurs et accès › Intégrations › Clés de l'équipe › « + », accès Admin. Télécharge le fichier AuthKey_….p8 : Apple ne le donne qu'une fois. Note l'identifiant de l'émetteur, en haut de la page.",
    lien: ["Ouvrir App Store Connect", "https://appstoreconnect.apple.com/access/integrations/api"] },
  { titre: "Donner la clé à ios-scrcpy", duree: "1 min",
    texte: "Dépose le fichier .p8 dans la mise en route : la clé est vérifiée chez Apple, puis le certificat de signature se crée en un clic.",
    vue: ["Ouvrir la mise en route", "assistant", 1],
    code: "scx apple configurer --cle AuthKey_ABC123DEFG.p8 --emetteur ISSUER-ID\nscx apple certificat",
    note: "Ou en ligne de commande, sur un serveur sans écran." },
  { titre: "Brancher un iPhone", duree: "2 min, puis l'attente d'Apple",
    texte: "Déverrouille-le, touche « Se fier » et tape son code. Active le mode développeur (Réglages › Confidentialité et sécurité › Mode développeur ; il redémarre). La ferme fait le reste : inscription au compte, attente d'Apple (souvent quelques minutes, parfois jusqu'à 72 h), nouveau profil, WDA signé puis installé.",
    note: "Donne-lui du Wi-Fi : au premier lancement de WDA, iOS vérifie la signature chez Apple.", ton: "warn" },
];

const ETAPES_APPLE_SANS = [
  { titre: "Ce que change un compte gratuit",
    texte: "Avec un identifiant Apple gratuit, la signature ne dure que 7 jours et 3 apps par iPhone. Il n'y a pas d'API : chaque iPhone se signe à la main, et il faut recommencer chaque semaine.",
    note: "Pour plus de 2 ou 3 iPhones, le compte à 99 $ fait gagner des heures chaque semaine.", ton: "warn" },
  { titre: "Signer WDA avec Xcode", duree: "10 min par iPhone", seulement: "mac",
    texte: "Installe Xcode et ouvre WebDriverAgent.xcodeproj. Cible WebDriverAgentRunner › Signing & Capabilities : ton « Personal Team » et un identifiant unique (com.exemple.wda). Branche l'iPhone, choisis-le en haut, puis Product › Test.",
    lien: ["Xcode sur l'App Store", "https://apps.apple.com/app/xcode/id497799835"] },
  { titre: "Signer ailleurs", seulement: "linux",
    texte: "Linux n'a pas d'outil de signature avec un identifiant gratuit. Signe WDA depuis un Mac (Xcode), l'iPhone branché dessus, puis rebranche-le sur le serveur." },
  { titre: "Faire confiance au développeur", duree: "1 min",
    texte: "Sur l'iPhone, avec Wi-Fi : Réglages › Général › VPN et gestion de l'appareil › ton identifiant Apple › « Faire confiance »." },
  { titre: "Ranger l'IPA signée",
    texte: "La ferme la réinstalle seule si WDA disparaît de l'iPhone.",
    code: "ios-scrcpy -u UDID-DE-L-IPHONE --installer WDA-signe.ipa\ncp WDA-signe.ipa ~/.config/ios-scrcpy/wda.ipa" },
  { titre: "Chaque semaine",
    texte: "Avant la fin des 7 jours, refais la signature et l'installation. Sinon WDA ne se lance plus et l'iPhone passe « en panne ».", ton: "warn" },
];

// Réglages à faire une fois sur chaque iPhone de la ferme
const ETAPES_IPHONE = [
  { titre: "Laisser l'USB actif iPhone verrouillé", duree: "1 min",
    texte: "Réglages › Confidentialité et sécurité › Accessoires (selon la version : Face ID et code › Accessoires USB) : choisis « Toujours autoriser ». Sans ça, l'iPhone coupe l'USB une heure après le verrouillage et la ferme ne le voit plus.",
    ton: "warn" },
  { titre: "Bloquer les mises à jour d'iOS", duree: "1 min",
    texte: "Réglages › Général › Mise à jour logicielle › Mises à jour automatiques : coupe « Installer les mises à jour d'iOS » et « Télécharger les mises à jour d'iOS ». Une mise à jour en pleine nuit redémarre l'iPhone : il reste alors bloqué avant le premier code, sans image ni pilotage.",
    note: "Les réponses de sécurité rapides peuvent rester actives : elles ne changent pas la version d'iOS." },
  { titre: "Couper Apple Pay sur le bouton latéral", duree: "30 s",
    texte: "Réglages › Wallet et Apple Pay › « Double-cliquer sur le bouton latéral » : désactivé. Sinon un double appui du bouton (ou un iPhone qui se croit près d'un terminal de paiement) ouvre Apple Pay." },
  { titre: "Garder l'écran sage", duree: "1 min",
    texte: "Réglages › Écran et luminosité : Verrouillage automatique « Jamais » (la ferme verrouille elle-même au repos), luminosité basse. Réglages › Siri : coupe « Appuyer sur le bouton latéral pour Siri »." },
  { titre: "Laisser le Wi-Fi et la charge",
    texte: "Wi-Fi connecté (iOS vérifie la signature de WDA chez Apple au premier lancement) et iPhone toujours en charge. Coupe la recharge optimisée si la batterie doit rester haute : Réglages › Batterie › Charge." },
];

const BASE = {
  mac: [
    { titre: "Installer ios-scrcpy", duree: "5 min",
      texte: "Rien à ajouter pour l'USB : macOS sait déjà parler aux iPhones. En attendant l'app signée, on l'installe depuis le dépôt.",
      code: "git clone <repo-url> ~/ios-scrcpy\ncd ~/ios-scrcpy && python3 -m venv .venv && .venv/bin/pip install -r requirements.txt\ncd rust && cargo build --release" },
  ],
  linux: [
    { titre: "Préparer le serveur", duree: "10 min",
      texte: "Debian ou Ubuntu. Le script installe usbmuxd et ses règles USB (ports jamais mis en veille), les outils iOS, Python et Rust.",
      code: "git clone <repo-url> ~/ios-scrcpy\nsudo bash ~/ios-scrcpy/installer/linux.sh" },
    { titre: "Lancer la ferme en service", duree: "2 min",
      texte: "En service systemd, elle redémarre seule. Elle démarre les iPhones un par un, les verrouille au repos et accueille ceux qu'on branche.",
      code: "cd ~/ios-scrcpy/rust && cargo build --release\n./target/release/scx ferme ~/ios-ferme/ferme.json --ecoute 0.0.0.0" },
    { titre: "L'ajouter dans l'app", duree: "1 min",
      texte: "Depuis ton ordinateur, avec l'hôte SSH du serveur (utilisateur@adresse). Ta clé SSH doit déjà y être autorisée.",
      vue: ["Ajouter un serveur", "serveurs"] },
  ],
};

function tutoriel(os, compte) {
  const apple = (compte === "avec" ? ETAPES_APPLE_AVEC : ETAPES_APPLE_SANS).filter((e) => !e.seulement || e.seulement === os);
  return {
    titre: `${os === "mac" ? "Mac" : "Serveur Linux"} · ${compte === "avec" ? "compte développeur" : "compte gratuit"}`,
    resume: compte === "avec"
      ? "Tout est automatique : chaque nouvel iPhone est inscrit, signé et installé sans toi."
      : "Possible, mais chaque iPhone se signe à la main et se re-signe chaque semaine.",
    etapes: [...BASE[os], ...apple, ...ETAPES_IPHONE],
  };
}
