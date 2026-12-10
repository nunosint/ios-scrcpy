// Tutoriels : une étape à la fois, une phrase, le chemin des Réglages en pastilles, une case « fait ».
// Le détail (pourquoi, cas particuliers) reste dans « En savoir plus », replié.
// Champs : ic, titre, court (une phrase), chemin (Réglages › …), valeur (ce qu'il faut choisir), code, lien,
// vue (bouton vers l'app), plus (le détail), duree.
"use strict";

const ETAPES_APPLE_AVEC = [
  { ic: "cle", titre: "Le compte développeur", duree: "10 min", court: "99 $ par an : ensuite chaque iPhone se signe tout seul.",
    lien: ["S'inscrire chez Apple", "https://developer.apple.com/programs/"],
    plus: "Il donne 100 iPhones par an, des profils valables un an, et l'API qui laisse ios-scrcpy tout faire seul." },
  { ic: "fichier", titre: "Créer la clé d'API", duree: "2 min", court: "Une clé « Admin », téléchargée une seule fois.",
    chemin: ["App Store Connect", "Utilisateurs et accès", "Intégrations", "Clés de l'équipe", "+"], valeur: "Admin",
    lien: ["Ouvrir App Store Connect", "https://appstoreconnect.apple.com/access/integrations/api"],
    plus: "Télécharge le fichier AuthKey_….p8 : Apple ne le donne qu'une fois. Note l'identifiant de l'émetteur, en haut de la page." },
  { ic: "fusee", titre: "La donner à l'app", duree: "1 min", court: "Dépose le fichier .p8 : l'app vérifie et crée le certificat.",
    vue: ["Ouvrir la mise en route", "assistant", 1],
    code: "scx apple configurer --cle AuthKey_ABC123DEFG.p8 --emetteur ISSUER-ID\nscx apple certificat",
    plus: "La commande sert sur un serveur sans écran." },
  { ic: "tel", titre: "Brancher un iPhone", duree: "2 min", court: "« Se fier », son code, puis le mode développeur. La ferme fait le reste.",
    chemin: ["Réglages", "Confidentialité et sécurité", "Mode développeur"], valeur: "Activé",
    plus: "Il redémarre. Ensuite : inscription au compte, attente d'Apple (souvent quelques minutes, parfois jusqu'à 72 h), profil, WDA signé puis installé. Laisse-lui le Wi-Fi : au premier lancement de WDA, iOS vérifie la signature chez Apple." },
];

const ETAPES_APPLE_SANS = [
  { ic: "alerte", titre: "Compte gratuit : 7 jours", court: "Chaque iPhone se signe à la main, et à refaire chaque semaine.",
    plus: "Avec un identifiant Apple gratuit : 7 jours de signature, 3 apps par iPhone, pas d'API. Au-delà de 2 ou 3 iPhones, le compte à 99 $ fait gagner des heures chaque semaine." },
  { ic: "outils", titre: "Signer WDA avec Xcode", duree: "10 min par iPhone", seulement: "mac", court: "Ton « Personal Team », l'iPhone branché, puis Product › Test.",
    chemin: ["WebDriverAgentRunner", "Signing & Capabilities", "Team"], valeur: "Personal Team",
    lien: ["Xcode sur l'App Store", "https://apps.apple.com/app/xcode/id497799835"],
    plus: "Ouvre WebDriverAgent.xcodeproj, mets un identifiant unique (com.exemple.wda), choisis l'iPhone en haut, puis Product › Test." },
  { ic: "outils", titre: "Signer depuis un Mac", seulement: "linux", court: "Linux ne sait pas signer avec un compte gratuit : passe par un Mac.",
    plus: "Signe WDA depuis un Mac (Xcode), l'iPhone branché dessus, puis rebranche-le sur le serveur." },
  { ic: "coche", titre: "Faire confiance", duree: "1 min", court: "Sur l'iPhone, avec le Wi-Fi.",
    chemin: ["Réglages", "Général", "VPN et gestion de l'appareil", "ton identifiant"], valeur: "Faire confiance" },
  { ic: "fichier", titre: "Garder l'IPA signée", court: "La ferme la réinstalle seule si WDA disparaît.",
    code: "cp WDA-signe.ipa ~/.config/ios-scrcpy/wda.ipa" },
  { ic: "horloge", titre: "Chaque semaine", court: "Re-signe avant 7 jours, sinon l'iPhone passe « en panne »." },
];

// Réglages à faire une fois sur chaque iPhone de la ferme
const ETAPES_IPHONE = [
  { ic: "prise", titre: "USB toujours actif", duree: "1 min", court: "Sinon l'iPhone coupe l'USB une heure après le verrouillage.",
    chemin: ["Réglages", "Confidentialité et sécurité", "Accessoires"], valeur: "Toujours autoriser",
    plus: "Selon la version d'iOS : Face ID et code › Accessoires USB." },
  { ic: "relance", titre: "Pas de mise à jour d'iOS", duree: "1 min", court: "Une mise à jour la nuit le bloque avant le premier code.",
    chemin: ["Réglages", "Général", "Mise à jour logicielle", "Mises à jour automatiques"], valeur: "Tout désactivé",
    plus: "Coupe « Installer » et « Télécharger » les mises à jour d'iOS. Les réponses de sécurité rapides peuvent rester actives." },
  { ic: "cle", titre: "Apple Pay sur le bouton", duree: "30 s", court: "Un double appui ouvrirait Apple Pay.",
    chemin: ["Réglages", "Wallet et Apple Pay", "Double-cliquer sur le bouton latéral"], valeur: "Désactivé" },
  { ic: "cadenas", titre: "Écran jamais verrouillé seul", duree: "1 min", court: "La ferme verrouille elle-même au repos.",
    chemin: ["Réglages", "Écran et luminosité", "Verrouillage automatique"], valeur: "Jamais",
    plus: "Luminosité basse. Dans Réglages › Siri, coupe « Appuyer sur le bouton latéral pour Siri »." },
  { ic: "globe", titre: "Wi-Fi et charge", court: "Toujours connecté et toujours en charge.",
    chemin: ["Réglages", "Batterie", "Charge"], valeur: "Recharge optimisée coupée",
    plus: "iOS vérifie la signature de WDA chez Apple au premier lancement : il lui faut le Wi-Fi." },
];

const BASE = {
  mac: [
    { ic: "fusee", titre: "Installer l'app", duree: "5 min", court: "macOS parle déjà aux iPhones : rien d'autre à installer.",
      code: "git clone https://github.com/nunosint/ios-scrcpy ~/ios-scrcpy\ncd ~/ios-scrcpy/rust && cargo build --release",
      plus: "En attendant l'app signée, on la construit depuis le dépôt." },
  ],
  linux: [
    { ic: "serveur", titre: "L'app installe tout", duree: "15 min", court: "Adresse, utilisateur, mot de passe : l'app fait le reste, en direct.",
      vue: ["Ajouter un serveur", "assistant", 2],
      plus: "Ferme, outils iOS, allumage à distance et Tailscale. Il faut un PC sous Debian avec « serveur SSH » coché ; la mise en route explique comment en préparer un." },
  ],
};

function tutoriel(os, compte) {
  const apple = (compte === "avec" ? ETAPES_APPLE_AVEC : ETAPES_APPLE_SANS).filter((e) => !e.seulement || e.seulement === os);
  const groupe = (nom, etapes) => etapes.map((e) => ({ ...e, groupe: nom }));
  return {
    titre: `${os === "mac" ? "Mac" : "Serveur Linux"} · ${compte === "avec" ? "compte développeur" : "compte gratuit"}`,
    resume: compte === "avec"
      ? "Tout est automatique : chaque nouvel iPhone est inscrit, signé et installé sans toi."
      : "Possible, mais chaque iPhone se signe à la main et se re-signe chaque semaine.",
    etapes: [...groupe("Installer", BASE[os]), ...groupe("Compte Apple", apple), ...groupe("Chaque iPhone", ETAPES_IPHONE)],
  };
}
